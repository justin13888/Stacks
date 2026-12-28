//! The single-use secrets of the pairing flow: Beam's pairing code and
//! Stacks' confirmation.

use std::fmt;
use std::str::FromStr;

use aws_lc_rs::rand;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use zeroize::Zeroizing;

use crate::key::{KeyError, sha256};

const TOKEN_LEN: usize = 32;
/// 32 bytes in base64url without padding.
const TEXT_LEN: usize = 43;

/// 256 random bits, written as 43 characters of base64url.
///
/// A server stores only [`hash`](Self::hash), and looks a token up by it.
/// `Debug` hides the value.
#[derive(Clone)]
pub struct Token(Zeroizing<[u8; TOKEN_LEN]>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a pairing token: expected {TEXT_LEN} characters of base64url")]
pub struct InvalidToken;

impl Token {
    pub fn generate() -> Result<Self, KeyError> {
        let mut bytes = Zeroizing::new([0; TOKEN_LEN]);
        rand::fill(&mut *bytes).map_err(|_| KeyError::Crypto)?;
        Ok(Self(bytes))
    }

    /// The SHA-256 to store instead of the token. No salt or slow hash is
    /// needed: the token is random, not chosen.
    pub fn hash(&self) -> [u8; 32] {
        sha256(&*self.0)
    }

    /// The token as text, to send to the peer or put in a URL's fragment.
    pub fn expose(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0.as_slice())
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

impl FromStr for Token {
    type Err = InvalidToken;

    fn from_str(text: &str) -> Result<Self, InvalidToken> {
        let mut bytes = Zeroizing::new([0; TOKEN_LEN]);
        match URL_SAFE_NO_PAD.decode_slice(text, &mut *bytes) {
            Ok(TOKEN_LEN) => Ok(Self(bytes)),
            _ => Err(InvalidToken),
        }
    }
}

impl Serialize for Token {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.expose())
    }
}

impl<'de> Deserialize<'de> for Token {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `InvalidToken` does not quote the text, as serde's own errors would.
        let text = Zeroizing::new(String::deserialize(deserializer)?);
        text.parse().map_err(de::Error::custom)
    }
}

#[cfg(feature = "schema")]
impl kynos::schema::Schema for Token {
    fn schema(registry: &mut kynos::schema::registry::Registry) -> kynos::openapi::Schema {
        String::schema(registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_reads_back_and_hides_itself() {
        let token = Token::generate().unwrap();
        let text = token.expose();
        assert_eq!(text.len(), TEXT_LEN);
        assert_eq!(text.parse::<Token>().unwrap().hash(), token.hash());
        assert_ne!(Token::generate().unwrap().hash(), token.hash());
        assert_eq!(format!("{token:?}"), "Token(..)");
        assert_ne!(token.hash(), *token.0);

        let json = serde_json::to_string(&token).unwrap();
        assert_eq!(json, format!("\"{text}\""));
        assert_eq!(
            serde_json::from_str::<Token>(&json).unwrap().hash(),
            token.hash()
        );
    }

    #[test]
    fn only_a_whole_token_is_read() {
        let text = Token::generate().unwrap().expose();
        for wrong in [
            "",
            &text[1..],
            &format!("{text}A"),
            &format!("{text}="),
            "é",
        ] {
            assert_eq!(wrong.parse::<Token>().unwrap_err(), InvalidToken);
        }
        let error = serde_json::from_str::<Token>("\"hunter2\"").unwrap_err();
        assert!(!error.to_string().contains("hunter2"));
    }
}
