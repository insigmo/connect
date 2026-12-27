//! The secret in the code with which a profile moves to a new device.
//!
//! The new device makes it, shows it and forgets it soon. The old device presents
//! it over an encrypted connection, which proves that its owner has just looked at
//! the new device.

use std::fmt;

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::RandomError;

const LEN: usize = 16;

/// A random 128-bit secret.
///
/// `==` takes the same time wherever the values differ, and `Debug` does not show
/// the value. It is wiped from memory when dropped.
#[derive(Clone, Zeroize, ZeroizeOnDrop, Serialize, Deserialize)]
pub struct MoveSecret([u8; LEN]);

impl MoveSecret {
    /// Picks a new secret.
    ///
    /// # Errors
    ///
    /// Returns [`RandomError`] if the system cannot supply random bytes.
    pub fn generate() -> Result<Self, RandomError> {
        Ok(Self(*crate::random_bytes()?))
    }

    /// The secret as 32 lowercase hexadecimal digits, for the code that the user
    /// sees. The text is wiped when dropped; copies made from it are not.
    #[must_use]
    pub fn to_text(&self) -> Zeroizing<String> {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        // The full size from the start, so that growing leaves no copies behind.
        let mut text = Zeroizing::new(String::with_capacity(2 * LEN));
        for byte in self.0 {
            text.push(char::from(DIGITS[usize::from(byte >> 4)]));
            text.push(char::from(DIGITS[usize::from(byte & 15)]));
        }
        text
    }

    /// Reads what [`to_text`](Self::to_text) wrote, or nothing if it is something
    /// else.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        let digits = text.as_bytes();
        if digits.len() != 2 * LEN {
            return None;
        }
        let digit = |digit: u8| match digit {
            b'0'..=b'9' => Some(digit - b'0'),
            b'a'..=b'f' => Some(digit - b'a' + 10),
            _ => None,
        };
        let mut secret = Self([0; LEN]);
        for (byte, pair) in secret.0.iter_mut().zip(digits.chunks_exact(2)) {
            *byte = (digit(pair[0])? << 4) | digit(pair[1])?;
        }
        Some(secret)
    }
}

impl PartialEq for MoveSecret {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl Eq for MoveSecret {}

impl fmt::Debug for MoveSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MoveSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_survives_as_text_and_is_not_shown() {
        let secret = MoveSecret::generate().unwrap();
        let text = secret.to_text();
        assert_eq!(MoveSecret::from_text(&text), Some(secret.clone()));
        assert_ne!(MoveSecret::generate().unwrap(), secret);
        assert_eq!(format!("{secret:?}"), "MoveSecret(..)");
        let longer = format!("{}0", *text);
        for bad in [
            "",
            &text[1..],
            &longer,
            &"g".repeat(32),
            &"A".repeat(32),
            &"é".repeat(16),
        ] {
            assert_eq!(MoveSecret::from_text(bad), None, "{bad}");
        }
    }
}
