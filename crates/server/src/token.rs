use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// A random secret given to a person's browser or device. The database keeps only its hash.
pub struct Token(String);

impl Token {
    pub fn new() -> Self {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).expect("the system can't supply random numbers");
        Self(BASE64_URL_SAFE_NO_PAD.encode(bytes))
    }

    /// OpenCode Mobile only takes one for its own that starts like this. In those of OpenCode, the
    /// number says when they end. Ours end when the server says so.
    pub fn for_phone() -> Self {
        Self(format!("9999999999.{}", Self::new().0))
    }

    pub fn received(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// The secret itself. Only send it to the person it belongs to.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    /// What proves later that whoever has this token asked, as PKCE does it (RFC 7636).
    pub fn challenge(&self) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(self.hash())
    }

    /// A fast hash is enough, because the token is too random to guess.
    pub fn hash(&self) -> Vec<u8> {
        self.digest().to_vec()
    }

    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.0).into()
    }
}
