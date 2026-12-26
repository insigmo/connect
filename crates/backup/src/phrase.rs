//! The recovery phrase and the secret that follows from it.

use std::fmt;

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::Error;

/// Words in a phrase. They carry 128 random bits and a checksum of 4 bits.
pub const PHRASE_WORDS: usize = 12;

const ENTROPY_LEN: usize = 16;

/// Twelve English words that open the backup, as defined by BIP-39.
///
/// Whoever knows them can read the backup and act as its owner. They are wiped
/// from memory when dropped and do not appear in `Debug` output.
pub struct Phrase(Zeroizing<[u8; ENTROPY_LEN]>);

/// Why a text is not a phrase. No variant quotes the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PhraseError {
    /// The text has another number of words.
    #[error("a phrase has {PHRASE_WORDS} words, not {found}")]
    WordCount {
        /// Words in the text.
        found: usize,
    },
    /// A word is not in the list, so it is misspelt.
    #[error("word {number} is not in the list of words")]
    UnknownWord {
        /// Which word, counted from 1.
        number: usize,
    },
    /// All words are in the list, but not together in this order.
    #[error("the words do not belong together")]
    Checksum,
}

impl Phrase {
    /// Makes a new phrase from the system's secure random source.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Random`] if the system cannot supply random bytes.
    pub fn generate() -> Result<Self, Error> {
        let mut entropy = Zeroizing::new([0; ENTROPY_LEN]);
        getrandom::fill(entropy.as_mut_slice()).map_err(Error::Random)?;
        Ok(Self(entropy))
    }

    /// Reads a phrase that a person has typed. Letter case, numbering,
    /// punctuation and line breaks do not matter.
    ///
    /// The checksum finds 15 of 16 mistakes that lead to other words of the
    /// list. The rest is noticed when the backup is opened.
    ///
    /// # Errors
    ///
    /// Returns [`PhraseError`] if this cannot be a phrase.
    pub fn parse(text: &str) -> Result<Self, PhraseError> {
        // Large enough from the start, so that growing leaves no copies behind.
        let mut words = Zeroizing::new(String::with_capacity(text.len() * 3 + 1));
        let mut found = 0;
        for word in text.split(|c: char| !c.is_alphabetic()) {
            if !word.is_empty() {
                found += 1;
                words.extend(word.chars().flat_map(char::to_lowercase));
                words.push(' ');
            }
        }
        if found != PHRASE_WORDS {
            return Err(PhraseError::WordCount { found });
        }
        let parsed = Mnemonic::parse_in_normalized(Language::English, &words);
        let mnemonic = parsed.map_err(|error| match error {
            bip39::Error::UnknownWord(index) => PhraseError::UnknownWord { number: index + 1 },
            _ => PhraseError::Checksum,
        })?;
        let bytes = Zeroizing::new(mnemonic.to_entropy_array().0);
        let mut entropy = Zeroizing::new([0; ENTROPY_LEN]);
        entropy.copy_from_slice(&bytes[..ENTROPY_LEN]);
        Ok(Self(entropy))
    }

    /// The words in their order, to be shown to the owner and to nobody else.
    #[must_use]
    pub fn words(&self) -> Vec<&'static str> {
        self.mnemonic().words().collect()
    }

    /// What the backups of this phrase are encrypted with.
    #[must_use]
    pub fn secret(&self) -> BackupSecret {
        let seed = Zeroizing::new(self.mnemonic().to_seed_normalized(""));
        let secret = blake3::derive_key("connect-backup secret of a phrase v1", seed.as_slice());
        BackupSecret(Zeroizing::new(secret))
    }

    fn mnemonic(&self) -> Mnemonic {
        Mnemonic::from_entropy_in(Language::English, self.0.as_slice())
            .expect("16 bytes are a valid length")
    }
}

impl fmt::Debug for Phrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Phrase(..)")
    }
}

/// The key of all backups made with one [`Phrase`]. The phrase does not follow
/// from it.
///
/// A device keeps it in the system's key storage, so that it can go on with the
/// backup without asking for the phrase. It is wiped from memory when dropped and
/// does not appear in `Debug` output.
#[derive(Clone)]
pub struct BackupSecret(Zeroizing<[u8; 32]>);

impl BackupSecret {
    /// Wraps a secret from the system's key storage. The caller's copy is not
    /// wiped.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(Zeroizing::new(*bytes))
    }

    /// The secret itself, for the system's key storage.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for BackupSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BackupSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From the test vectors of BIP-39.
    const KNOWN: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";

    #[test]
    fn a_new_phrase_can_be_typed_in_again() {
        let phrase = Phrase::generate().unwrap();
        let words = phrase.words();
        assert_eq!(words.len(), PHRASE_WORDS);
        let typed = Phrase::parse(&words.join(" ")).unwrap();
        assert_eq!(typed.secret().as_bytes(), phrase.secret().as_bytes());
        let other = Phrase::generate().unwrap();
        assert_ne!(other.secret().as_bytes(), phrase.secret().as_bytes());
    }

    #[test]
    fn a_standard_phrase_is_read_in_any_layout() {
        let phrase = Phrase::parse(KNOWN).unwrap();
        assert_eq!(*phrase.0, [0x7F; ENTROPY_LEN]);
        let mut numbered = String::new();
        for (index, word) in KNOWN.split(' ').enumerate() {
            numbered += &format!("{}. {},\r\n", index + 1, word.to_uppercase());
        }
        let again = Phrase::parse(&numbered).unwrap();
        assert_eq!(again.secret().as_bytes(), phrase.secret().as_bytes());
    }

    /// If this fails, existing backups can no longer be opened.
    #[test]
    fn the_secret_of_a_phrase_never_changes() {
        let secret = Phrase::parse(KNOWN).unwrap().secret();
        let hash = blake3::Hash::from(*secret.as_bytes());
        assert_eq!(
            hash.to_hex().as_str(),
            "74d0d0693f83d0af1955801f5d288c622eb0019879eceae48e8f675c2e30fc43"
        );
    }

    #[test]
    fn mistakes_are_named_without_the_words() {
        for (text, found) in [("legal winner", 2), ("", 0)] {
            let error = Phrase::parse(text).unwrap_err();
            assert_eq!(error, PhraseError::WordCount { found });
        }
        let misspelt = Phrase::parse(&KNOWN.replace("sausage", "sausgae")).unwrap_err();
        assert_eq!(misspelt, PhraseError::UnknownWord { number: 6 });
        assert!(!misspelt.to_string().contains("sausgae"));
        let swapped = KNOWN.replace("legal winner thank year", "winner legal thank year");
        assert_eq!(Phrase::parse(&swapped).unwrap_err(), PhraseError::Checksum);
    }

    #[test]
    fn debug_output_shows_nothing_secret() {
        let phrase = Phrase::parse(KNOWN).unwrap();
        assert_eq!(format!("{phrase:?}"), "Phrase(..)");
        assert_eq!(format!("{:?}", phrase.secret()), "BackupSecret(..)");
    }
}
