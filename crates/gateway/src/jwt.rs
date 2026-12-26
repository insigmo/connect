//! Signed tokens with which the gateway proves itself to Google and Apple.

use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

pub(crate) enum SigningKey {
    /// `RS256`, for Google.
    Rsa(RsaKeyPair),
    /// `ES256`, for Apple.
    P256(EcdsaKeyPair),
}

impl SigningKey {
    /// Reads the PEM file of a private key in PKCS#8.
    pub(crate) fn rsa(pem: &str) -> Option<Self> {
        RsaKeyPair::from_pkcs8(&pkcs8(pem)?).ok().map(Self::Rsa)
    }

    /// Reads the PEM file of a private key in PKCS#8, as Apple gives it out.
    pub(crate) fn p256(pem: &str) -> Option<Self> {
        let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
        EcdsaKeyPair::from_pkcs8(algorithm, &pkcs8(pem)?, &SystemRandom::new())
            .ok()
            .map(Self::P256)
    }

    /// Makes a token. Returns `None` if the system cannot supply random bytes.
    pub(crate) fn token(&self, key_id: &str, claims: &Value) -> Option<String> {
        let algorithm = match self {
            Self::Rsa(_) => "RS256",
            Self::P256(_) => "ES256",
        };
        let header = json!({ "alg": algorithm, "kid": key_id, "typ": "JWT" });
        let encode = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
        let signed = format!(
            "{}.{}",
            encode(header.to_string().as_bytes()),
            encode(claims.to_string().as_bytes())
        );
        let random = SystemRandom::new();
        let signature = match self {
            Self::Rsa(key) => {
                let mut signature = vec![0; key.public().modulus_len()];
                key.sign(
                    &RSA_PKCS1_SHA256,
                    &random,
                    signed.as_bytes(),
                    &mut signature,
                )
                .ok()?;
                signature
            }
            Self::P256(key) => key.sign(&random, signed.as_bytes()).ok()?.as_ref().to_vec(),
        };
        Some(format!("{signed}.{}", encode(&signature)))
    }
}

fn pkcs8(pem: &str) -> Option<Zeroizing<Vec<u8>>> {
    let (_, rest) = pem.split_once("-----BEGIN PRIVATE KEY-----")?;
    let (body, _) = rest.split_once("-----END PRIVATE KEY-----")?;
    let body = Zeroizing::new(body.split_ascii_whitespace().collect::<String>());
    BASE64_STANDARD.decode(&*body).ok().map(Zeroizing::new)
}

#[cfg(test)]
mod tests {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};

    use super::*;

    /// The files of Apple repeat the name of the curve inside the key, which
    /// `generate_pkcs8` of ring does not.
    fn like_from_apple(document: &[u8]) -> Vec<u8> {
        const CURVE: [u8; 12] = [
            0xa0, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
        ];
        let added = u8::try_from(CURVE.len()).unwrap();
        let mut bytes = document.to_vec();
        // 30 81 len, 02 01 00, 30 13 algorithm, 04 6d, 30 6b, 02 01 01, 04 20 key,
        // a1 44 public key.
        assert_eq!(bytes[..2], [0x30, 0x81]);
        assert_eq!(bytes[27..31], [0x04, 0x6d, 0x30, 0x6b]);
        assert_eq!(bytes[68], 0xa1);
        for length in [2, 28, 30] {
            bytes[length] += added;
        }
        bytes.splice(68..68, CURVE);
        bytes
    }

    #[test]
    fn a_key_as_apple_gives_it_out_signs() {
        let document =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .unwrap();
        let body = BASE64_STANDARD.encode(like_from_apple(document.as_ref()));
        // 200 digits, as in the files of Apple.
        assert_eq!(body.len(), 200);
        let lines: Vec<_> = body
            .as_bytes()
            .chunks(64)
            .map(|line| str::from_utf8(line).unwrap())
            .collect();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
            lines.join("\n")
        );
        let key = SigningKey::p256(&pem).unwrap();
        let token = key.token("KEY", &json!({ "iss": "TEAM" })).unwrap();

        let (signed, signature) = token.rsplit_once('.').unwrap();
        let SigningKey::P256(pair) = &key else {
            unreachable!()
        };
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, pair.public_key().as_ref())
            .verify(
                signed.as_bytes(),
                &BASE64_URL_SAFE_NO_PAD.decode(signature).unwrap(),
            )
            .unwrap();
    }

    #[test]
    fn other_files_are_not_keys() {
        assert!(SigningKey::p256("").is_none());
        assert!(SigningKey::rsa("-----BEGIN PRIVATE KEY-----\nAAAA\n").is_none());
        let pem = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        assert!(SigningKey::rsa(pem).is_none());
    }
}
