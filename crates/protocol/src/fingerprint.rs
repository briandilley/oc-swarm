//! Recognizes a server that made its own certificate, by the certificate's key. The key
//! stays the same when the server renews the certificate or has another address.

use sha2::{Digest, Sha256};

/// Where a server says its fingerprint when it leads from plain HTTP to HTTPS. Only for those
/// that connect from the same computer. Anyone in between could change it otherwise.
pub const HEADER: &str = "swarm-fingerprint";

/// From a certificate's public key, with the information about its kind.
pub fn of(public_key_info: &[u8]) -> String {
    let hash = Sha256::digest(public_key_info);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Accepts it in the ways that programs show it.
pub fn parse(text: &str) -> Result<String, String> {
    let digits = text.chars().filter(|c| !c.is_whitespace() && *c != ':');
    let digits = digits.collect::<String>().to_ascii_lowercase();
    if digits.len() == 64 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(digits)
    } else {
        Err("copy the whole fingerprint, which has 64 hexadecimal digits".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_whole_fingerprints() {
        // From: printf 'abc' | sha256sum
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(of(b"abc"), ABC);
        let shown = "BA:78:16:BF:8F:01:CF:EA:41:41:40:DE:5D:AE:22:23 \
                     b003 61a3 9617 7a9c b410 ff61 f200 15ad";
        assert_eq!(parse(shown).unwrap(), ABC);
        for wrong in ["", &ABC[1..], &format!("{ABC}0"), &ABC.replace('b', "g")] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }
}
