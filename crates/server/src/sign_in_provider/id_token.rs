//! Checks what the sign-in provider signed about who someone is.

use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    errors::{Error, ErrorKind},
    jwk::Jwk,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

use crate::zip::is_invisible;

/// How much the clocks of both computers may differ.
const LEEWAY: Duration = Duration::minutes(2);
/// As the standard says.
const LONGEST_SUBJECT: usize = 255;
const LONGEST_NAME: usize = 60;

/// How a provider may sign who someone is, with the kind of key for it. Only it has that key. With
/// others, such as HS256, whoever knows the client secret could sign too.
pub const SIGNATURES: [(&str, Algorithm, &str, Option<&str>); 9] = [
    ("RS256", Algorithm::RS256, "RSA", None),
    ("RS384", Algorithm::RS384, "RSA", None),
    ("RS512", Algorithm::RS512, "RSA", None),
    ("PS256", Algorithm::PS256, "RSA", None),
    ("PS384", Algorithm::PS384, "RSA", None),
    ("PS512", Algorithm::PS512, "RSA", None),
    ("ES256", Algorithm::ES256, "EC", Some("P-256")),
    ("ES384", Algorithm::ES384, "EC", Some("P-384")),
    ("EdDSA", Algorithm::EdDSA, "OKP", Some("Ed25519")),
];

/// What an ID token has to be about.
pub struct Expected<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    /// Of what this browser's question had.
    pub nonce_hash: &'a [u8],
}

/// Whose account it is.
#[derive(Debug, PartialEq)]
pub struct Account {
    pub subject: String,
    /// What the provider calls it. Someone chose that, so it proves nothing.
    pub name: Option<String>,
    pub proved: Proved,
}

/// When they last proved to the provider who they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Proved {
    At(OffsetDateTime),
    /// The provider doesn't say.
    Unsaid,
    /// It says something that can't be right.
    Wrong,
}

impl Proved {
    pub fn at(self) -> Option<OffsetDateTime> {
        match self {
            Self::At(time) => Some(time),
            Self::Unsaid | Self::Wrong => None,
        }
    }

    /// Only takes a time in seconds until now. One in the future, such as in milliseconds, would
    /// always look recent.
    fn read(time: &Value, now: OffsetDateTime) -> Self {
        if time.is_null() {
            return Self::Unsaid;
        }
        let time = time
            .as_f64()
            .and_then(|time| OffsetDateTime::from_unix_timestamp(time as i64).ok());
        match time {
            Some(time) if time <= now + LEEWAY => Self::At(time),
            _ => Self::Wrong,
        }
    }
}

/// Why an ID token doesn't count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wrong {
    Unreadable,
    /// Signed in a way that others than the provider could too, or not at all.
    Signature,
    /// By none of the keys that the provider lists.
    Key,
    Issuer,
    Audience,
    Nonce,
    Ended,
    /// Made in the future.
    TooEarly,
    Subject,
}

impl Wrong {
    /// For administrators. Never has anything from the token.
    pub fn text(self) -> &'static str {
        match self {
            Self::Unreadable => "What the provider signed isn't as OpenID Connect says.",
            Self::Signature => super::requests::NO_KEYS,
            Self::Key => {
                "The provider signed with a key that it doesn't list, or someone else signed."
            }
            Self::Issuer => "The provider signed as another one. Check its own address there.",
            Self::Audience => {
                "The provider signed for another application. Check the client ID on both sides."
            }
            Self::Nonce => "The provider's answer was for another question.",
            Self::Ended => {
                "The provider's answer had already ended. Check the clocks of both computers."
            }
            Self::TooEarly => {
                "The provider's answer is from the future. Check the clocks of both computers."
            }
            Self::Subject => "The provider didn't say which account it is.",
        }
    }
}

/// Read again with exact types, because the library takes some claims that it can't read for
/// missing ones, and accepts a list of issuers.
#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: f64,
    iat: f64,
    nbf: Option<f64>,
    nonce: String,
    // These don't matter for who it is, whatever they are.
    #[serde(default)]
    preferred_username: Value,
    #[serde(default)]
    name: Value,
    /// Not every provider says this.
    #[serde(default)]
    auth_time: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Several(Vec<String>),
}

pub fn check(token: &str, keys: &[Value], expected: &Expected<'_>) -> Result<Account, Wrong> {
    let header = decode_header(token).map_err(|error| why(&error))?;
    // Something that a reader has to know, and this one knows none.
    if header.crit.is_some() {
        return Err(Wrong::Unreadable);
    }
    let key = find(keys, header.kid.as_deref(), header.alg)?;
    let mut rules = Validation::new(header.alg);
    rules.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    rules.set_issuer(&[expected.issuer]);
    rules.set_audience(&[expected.client_id]);
    rules.leeway = LEEWAY.whole_seconds().unsigned_abs();
    rules.validate_nbf = true;
    let decoded = decode::<Claims>(token, &key, &rules).map_err(|error| why(&error))?;
    let claims = decoded.claims;

    if claims.iss != expected.issuer {
        return Err(Wrong::Issuer);
    }
    let for_us = |one: &String| one == expected.client_id;
    let right = match (&claims.aud, &claims.azp) {
        (Audience::One(one), None) => for_us(one),
        (Audience::One(one), Some(by)) => for_us(one) && for_us(by),
        // Then it has to say who asked for it.
        (Audience::Several(all), Some(by)) => all.iter().any(for_us) && for_us(by),
        (Audience::Several(all), None) => all.len() == 1 && all.iter().all(for_us),
    };
    if !right {
        return Err(Wrong::Audience);
    }
    if Sha256::digest(&claims.nonce).as_slice() != expected.nonce_hash {
        return Err(Wrong::Nonce);
    }
    let now = OffsetDateTime::now_utc();
    let at = |time: OffsetDateTime| time.unix_timestamp() as f64;
    if claims.exp < at(now - LEEWAY) {
        return Err(Wrong::Ended);
    }
    if claims.iat > at(now + LEEWAY) || claims.nbf.is_some_and(|from| from > at(now + LEEWAY)) {
        return Err(Wrong::TooEarly);
    }
    let subject = claims.sub;
    if subject.is_empty() || subject.len() > LONGEST_SUBJECT || subject.contains('\0') {
        return Err(Wrong::Subject);
    }
    Ok(Account {
        subject,
        name: shown(&claims.preferred_username).or_else(|| shown(&claims.name)),
        proved: Proved::read(&claims.auth_time, now),
    })
}

/// The one key in the provider's list that this can be signed with. A key inside the token never
/// counts, because anyone can put one there.
fn find(keys: &[Value], id: Option<&str>, signed: Algorithm) -> Result<DecodingKey, Wrong> {
    let known = SIGNATURES.iter().find(|(_, one, ..)| *one == signed);
    let (name, _, kind, curve) = known.ok_or(Wrong::Signature)?;
    let fits = |key: &&Value| {
        key["kty"] == *kind
            && curve.is_none_or(|curve| key["crv"] == *curve)
            && id.is_none_or(|id| key["kid"] == id)
            && (key["alg"].is_null() || key["alg"] == *name)
            && (key["use"].is_null() || key["use"] == "sig")
    };
    let mut fitting = keys.iter().filter(fits);
    let (Some(key), None) = (fitting.next(), fitting.next()) else {
        return Err(Wrong::Key);
    };
    let key = Jwk::deserialize(key).map_err(|_| Wrong::Key)?;
    DecodingKey::from_jwk(&key).map_err(|_| Wrong::Key)
}

fn why(error: &Error) -> Wrong {
    match error.kind() {
        ErrorKind::InvalidSignature => Wrong::Key,
        ErrorKind::InvalidAlgorithm | ErrorKind::UnsupportedAlgorithm => Wrong::Signature,
        ErrorKind::InvalidIssuer => Wrong::Issuer,
        ErrorKind::InvalidAudience => Wrong::Audience,
        ErrorKind::ExpiredSignature => Wrong::Ended,
        ErrorKind::ImmatureSignature => Wrong::TooEarly,
        _ => Wrong::Unreadable,
    }
}

/// A name that can't change how the text around it reads. Nothing if none is left.
fn shown(name: &Value) -> Option<String> {
    let kept = |one: char| if one.is_control() { ' ' } else { one };
    let name = name.as_str()?.chars().filter(|one| !is_invisible(*one));
    // Enough, however much space there is between the words.
    let name: String = name.map(kept).take(10 * LONGEST_NAME).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(LONGEST_NAME).collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_time_in_seconds_until_now_is_a_proof() {
        let now = OffsetDateTime::now_utc();
        let seconds = now.unix_timestamp();
        for (time, counts) in [
            (json!(seconds), true),
            (json!(seconds - 3600), true),
            (json!(seconds as f64 + 0.5), true),
            (json!(seconds + 60), true),
            (json!(seconds + 180), false),
            (json!(seconds * 1000), false),
            (json!(1e300), false),
            (json!(seconds.to_string()), false),
            (Value::Null, false),
        ] {
            let proved = Proved::read(&time, now);
            assert_eq!(proved.at().is_some(), counts, "{time}");
            assert_eq!(proved == Proved::Unsaid, time.is_null(), "{time}");
        }
    }

    #[test]
    fn names_of_accounts_can_not_change_the_text_around_them() {
        for (name, clean) in [
            (json!(" riley "), Some("riley")),
            (json!("Ri\u{202e}ley\u{200b}\n Doe\0"), Some("Riley Doe")),
            (json!("\u{202e}\u{feff} \t"), None),
            (json!("Žofie 莉"), Some("Žofie 莉")),
            (json!(["riley"]), None),
            (Value::Null, None),
        ] {
            assert_eq!(shown(&name).as_deref(), clean, "{name}");
        }
        let long = shown(&json!("é".repeat(5000))).unwrap();
        assert_eq!(long.chars().count(), LONGEST_NAME);
    }
}
