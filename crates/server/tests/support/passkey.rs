//! A device with a passkey, and the browser that talks to it. It does by hand what the standard
//! says (https://www.w3.org/TR/webauthn-3/), so that tests can also do each part wrong.

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use reqwest::Response;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::browser::{Browser, done};

/// Where the tests' servers think that people open them.
pub const ADDRESS: &str = "http://localhost:8080";

const PRESENT: u8 = 0x01;
const UNLOCKED: u8 = 0x04;
const HAS_KEY: u8 = 0x40;

#[derive(Clone)]
pub struct Passkey {
    key: SigningKey,
    id: [u8; 32],
    /// Whose it is, as the server said.
    owner: Value,
    /// How often it was used.
    pub counter: u32,
    /// Where the browser says that it is.
    pub address: String,
    /// The name that the device signs for.
    pub name: String,
    /// Whether the person proved to the device that it's them.
    pub unlocked: bool,
}

impl Passkey {
    pub fn new() -> Self {
        let random = || {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).unwrap();
            bytes
        };
        Self {
            key: SigningKey::from_slice(&random()).unwrap(),
            id: random(),
            owner: Value::Null,
            counter: 0,
            address: ADDRESS.into(),
            name: "localhost".into(),
            unlocked: true,
        }
    }

    pub fn with_another_key(&self) -> Self {
        Self {
            key: Self::new().key,
            ..self.clone()
        }
    }

    /// Answers the server's question for a new passkey.
    pub fn create(&mut self, options: &Value) -> Value {
        self.owner = options["user"]["id"].clone();
        let mut signed = self.signed_part(HAS_KEY);
        // Which kind of device it is, which nobody asked for.
        signed.extend([0; 16]);
        signed.extend(u16::try_from(self.id.len()).unwrap().to_be_bytes());
        signed.extend(self.id);
        let point = self.key.verifying_key().to_sec1_point(false);
        signed.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        signed.extend(point.x().unwrap());
        signed.extend([0x22, 0x58, 0x20]);
        signed.extend(point.y().unwrap());
        let mut object = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
        object.push(u8::try_from(signed.len()).unwrap());
        object.extend(signed);
        json!({
            "id": BASE64.encode(self.id),
            "rawId": BASE64.encode(self.id),
            "type": "public-key",
            "response": {
                "attestationObject": BASE64.encode(object),
                "clientDataJSON": BASE64.encode(self.browser_part("webauthn.create", options)),
            },
        })
    }

    /// Answers the server's question who this is.
    pub fn sign(&mut self, options: &Value) -> Value {
        self.counter += 1;
        let signed = self.signed_part(0);
        let browser = self.browser_part("webauthn.get", options);
        let all = [signed.as_slice(), Sha256::digest(&browser).as_slice()].concat();
        let signature: Signature = self.key.sign(&all);
        json!({
            "id": BASE64.encode(self.id),
            "rawId": BASE64.encode(self.id),
            "type": "public-key",
            "response": {
                "authenticatorData": BASE64.encode(signed),
                "clientDataJSON": BASE64.encode(browser),
                "signature": BASE64.encode(signature.to_der()),
                "userHandle": self.owner,
            },
        })
    }

    fn signed_part(&self, more: u8) -> Vec<u8> {
        let unlocked = if self.unlocked { UNLOCKED } else { 0 };
        let mut part = Sha256::digest(&self.name).to_vec();
        part.push(PRESENT | unlocked | more);
        part.extend(self.counter.to_be_bytes());
        part
    }

    fn browser_part(&self, kind: &str, options: &Value) -> Vec<u8> {
        let part = json!({
            "type": kind,
            "challenge": options["challenge"],
            "origin": self.address,
            "crossOrigin": false,
        });
        part.to_string().into_bytes()
    }
}

impl Browser {
    /// Asks the server for a new question.
    pub async fn ask(&self, path: &str) -> Value {
        done(self.post(path, Value::Null).await).await
    }

    pub async fn try_adding(&self, passkey: &mut Passkey, name: &str) -> Response {
        let options = self.ask("/passkeys/start").await;
        let new = json!({ "name": name, "credential": passkey.create(&options) });
        self.post("/passkeys", new).await
    }

    pub async fn add_passkey(&self, name: &str) -> Passkey {
        let mut passkey = Passkey::new();
        done(self.try_adding(&mut passkey, name).await).await;
        passkey
    }

    pub async fn try_signing_in_with(&self, passkey: &mut Passkey) -> Response {
        let options = self.ask("/sign-in/passkey/start").await;
        self.post("/sign-in/passkey", passkey.sign(&options)).await
    }

    /// Opens a sign-in link and chooses a passkey there.
    pub async fn try_setting_up_with(
        &self,
        link: &str,
        username: &str,
        passkey: &mut Passkey,
    ) -> Response {
        let start = format!("{link}/passkey/start");
        let options = done(self.post(&start, json!({ "username": username })).await).await;
        let new = json!({ "name": "Laptop", "credential": passkey.create(&options) });
        self.post(&format!("{link}/passkey"), new).await
    }
}
