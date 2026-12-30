//! Keeps the cookies of our own pages from programs in sandboxes, when a person's computer forwards
//! a port to one.
//!
//! Browsers send cookies to every port of a host. So a browser that opens a forwarded port may also
//! send what signs it in to the swarm, or what shows a preview. We only see the bytes, which may be
//! anything, so this doesn't read them as HTTP. It looks at each line that could be a header with
//! cookies, however late it comes and in however many pieces.

use rustls::server::Acceptor;

/// The longest name of ours, and one more to tell longer ones apart.
const LONGEST: usize = "__host-preview-inside".len() + 1;
const HEADER: &[u8] = b"cookie";

pub struct OwnCookies {
    at: At,
    /// Of the cookie that it reads now, in small letters.
    name: [u8; LONGEST],
    length: usize,
}

enum At {
    /// So many letters of the header's name were at the start of this line.
    Start(usize),
    OtherLine,
    Name,
    Value {
        ours: bool,
    },
    /// The next line goes on with the cookies if it starts with a space. Browsers never do that.
    NextLine {
        ours: bool,
    },
}

/// These bytes have a browser's sign-in to the swarm, so they may not go to a program.
#[derive(Debug, PartialEq)]
pub struct SignIn;

impl OwnCookies {
    pub fn new() -> Self {
        Self {
            at: At::Start(0),
            name: [0; LONGEST],
            length: 0,
        }
    }

    /// Looks at the next bytes that go to a program. A browser that shows a preview can use other
    /// ports too, so the preview's cookie only becomes useless. One that is signed in to the swarm at
    /// the same host has to stay away.
    pub fn remove(&mut self, bytes: &mut [u8]) -> Result<(), SignIn> {
        for byte in bytes {
            if let At::NextLine { ours } = self.at {
                self.at = match byte {
                    b' ' | b'\t' if ours => At::Value { ours },
                    b' ' | b'\t' => self.next_cookie(),
                    _ => At::Start(0),
                };
            }
            match (&self.at, *byte) {
                (At::Start(_) | At::OtherLine, b'\r' | b'\n') => self.at = At::Start(0),
                (At::Start(0 | 6), b' ' | b'\t') | (At::OtherLine, _) => {}
                (At::Start(6), b':') => self.at = self.next_cookie(),
                (At::Start(so_far), byte) => {
                    let fits = HEADER.get(*so_far) == Some(&byte.to_ascii_lowercase());
                    self.at = if fits {
                        At::Start(so_far + 1)
                    } else {
                        At::OtherLine
                    };
                }
                (At::Value { ours: true }, b'\n') => self.at = At::NextLine { ours: true },
                (At::Name | At::Value { .. }, b'\n') => self.at = At::NextLine { ours: false },
                (At::Name | At::Value { .. }, b';') => self.at = self.next_cookie(),
                (At::Name | At::Value { .. }, b'\r') | (At::Name, b' ' | b'\t') => {}
                (At::Name, b'=') => match &self.name[..self.length] {
                    b"sign-in" | b"__host-sign-in" => return Err(SignIn),
                    name => {
                        let ours = matches!(
                            name,
                            b"preview"
                                | b"__host-preview"
                                | b"preview-inside"
                                | b"__host-preview-inside"
                        );
                        self.at = At::Value { ours };
                    }
                },
                (At::Name, byte) => {
                    if let Some(next) = self.name.get_mut(self.length) {
                        *next = byte.to_ascii_lowercase();
                        self.length += 1;
                    }
                }
                (At::Value { ours: true }, _) => *byte = b'x',
                (At::Value { ours: false } | At::NextLine { .. }, _) => {}
            }
        }
        Ok(())
    }

    fn next_cookie(&mut self) -> At {
        self.length = 0;
        At::Name
    }
}

/// What the first bytes of a connection say about who wants to encrypt it.
#[derive(Debug, PartialEq)]
pub enum Encrypts {
    /// Can't tell yet.
    Unknown,
    /// Not from its start. Browsers only encrypt from there.
    No,
    /// Could be a browser, whose cookies nobody would see then.
    ForTheWeb,
    ForOthers,
}

/// Browsers always say that they want to speak HTTP. Databases and others don't.
pub fn encrypts(first: &[u8]) -> Encrypts {
    match first {
        [] | [0x16] => return Encrypts::Unknown,
        [0x16, 0x03, ..] => {}
        _ => return Encrypts::No,
    }
    let mut acceptor = Acceptor::default();
    let mut rest = first;
    while !rest.is_empty() {
        if !matches!(acceptor.read_tls(&mut rest), Ok(1..)) {
            return Encrypts::ForTheWeb;
        }
        let accepted = match acceptor.accept() {
            Ok(Some(accepted)) => accepted,
            Ok(None) => continue,
            // Nobody knows what this is.
            Err(_) => return Encrypts::ForTheWeb,
        };
        let hello = accepted.client_hello();
        let mut protocols = hello.alpn().into_iter().flatten();
        let web = protocols.any(|name| name.starts_with(b"h") || name.starts_with(b"H"));
        return if web {
            Encrypts::ForTheWeb
        } else {
            Encrypts::ForOthers
        };
    }
    Encrypts::Unknown
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls::{ClientConfig, ClientConnection, RootCertStore, crypto::aws_lc_rs};

    use super::*;

    /// What a program gets, and whether that ended at a sign-in.
    fn pass_on(sent: &str, pieces: usize) -> (String, bool) {
        let mut cookies = OwnCookies::new();
        let mut got = Vec::new();
        for piece in sent.as_bytes().chunks(pieces) {
            let mut piece = piece.to_vec();
            let ended = cookies.remove(&mut piece);
            assert_eq!(piece.len(), sent.len().min(got.len() + pieces) - got.len());
            if ended.is_err() {
                return (String::from_utf8(got).unwrap(), true);
            }
            got.extend(piece);
        }
        (String::from_utf8(got).unwrap(), false)
    }

    #[test]
    fn the_sign_in_never_arrives_however_it_is_sent() {
        for sent in [
            "GET / HTTP/1.1\r\nHost: localhost\r\nCookie: sign-in=7777\r\n\r\n",
            "GET / HTTP/1.1\r\nCookie: a=1; __Host-sign-in=7777; b=2\r\n\r\n",
            // A later request on the same connection, right after what the one before sent.
            "GET /1 HTTP/1.1\r\nCookie: a=1\r\n\r\nPOST /2 HTTP/1.1\r\nContent-Length: 2\r\n\r\n\
             hiGET /3 HTTP/1.1\r\ncookie: sign-in=7777\r\n\r\n",
            // Several headers, and forms that no browser uses but a program may understand.
            "GET / HTTP/1.1\r\nCookie: a=1\r\nCOOKIE:sign-in=7777\r\n\r\n",
            "GET / HTTP/1.1\nCookie:\tb=\"x;sign-in=7777\n\n",
            "GET / HTTP/1.1\r\n Cookie : a=1;;  SIGN-IN =7777\r\n\r\n",
            "GET / HTTP/1.1\r\nCookie: a=1;\r\n sign-in=7777\r\n\r\n",
            "GET / HTTP/1.1\r\nCookie: a=\r; sign-in=7777\r\n\r\n",
            "GET / HTTP/1.1\rCookie: sign-in=7777\r\r",
        ] {
            for pieces in 1..=sent.len() {
                let (got, ended) = pass_on(sent, pieces);
                assert!(ended && !got.contains('7'), "{sent:?} by {pieces}: {got:?}");
            }
        }
    }

    #[test]
    fn a_previews_cookie_arrives_without_its_value() {
        let sent = "GET / HTTP/1.1\r\nCookie: a=1; preview=SECRET; __Host-preview=SECRET\r\n\
                    Accept: */*\r\n\r\nGET / HTTP/1.1\r\nCookie: preview=SECRET; b=2\r\n\r\n";
        for pieces in 1..=sent.len() {
            let (got, ended) = pass_on(sent, pieces);
            assert_eq!(got, sent.replace("SECRET", "xxxxxx"));
            assert!(!ended);
        }
        let sent = "Cookie: preview-inside=SECRET; __Host-Preview-Inside=SECRET; \
                    __Host-preview-insides=1\r\n";
        let expected = sent.replace("SECRET", "xxxxxx");
        for size in [1, 7, sent.len()] {
            assert_eq!(pass_on(sent, size).0, expected);
        }
        let (got, _) = pass_on("Cookie: preview=SECRET\r\n\tSECRET; a=1\r\nb: 2\r\n", 5);
        assert_eq!(got, "Cookie: preview=xxxxxx\r\nxxxxxxx; a=1\r\nb: 2\r\n");
    }

    #[test]
    fn everything_else_arrives_unchanged() {
        for sent in [
            "GET /?sign-in=1&preview=2 HTTP/1.1\r\nCookie: my-sign-in=1; sign-in-2=2; previews=3\r\n\
             Set-Cookie: sign-in=1\r\nX-Cookie: preview=2\r\n\r\nsign-in=3; preview=4",
            "INSERT INTO cookies VALUES ('cookie: sign-in=1');\n",
            "cookies: sign-in=1\ncooki: sign-in=1\nCookie; sign-in=1\n",
        ] {
            for pieces in 1..=sent.len() {
                assert_eq!(pass_on(sent, pieces), (sent.to_owned(), false));
            }
        }
    }

    fn hello(protocols: &[&[u8]]) -> Vec<u8> {
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()));
        let config = config.with_safe_default_protocol_versions().unwrap();
        let mut config = config
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth();
        config.alpn_protocols = protocols.iter().map(|name| name.to_vec()).collect();
        let name = "localhost".try_into().unwrap();
        let mut client = ClientConnection::new(Arc::new(config), name).unwrap();
        let mut sent = Vec::new();
        client.write_tls(&mut sent).unwrap();
        sent
    }

    #[test]
    fn only_what_could_be_a_browser_is_refused_when_it_encrypts() {
        for (protocols, found) in [
            (&[&b"h2"[..], b"http/1.1"][..], Encrypts::ForTheWeb),
            (&[b"http/1.1"], Encrypts::ForTheWeb),
            (&[b"postgresql"], Encrypts::ForOthers),
            (&[], Encrypts::ForOthers),
        ] {
            let hello = hello(protocols);
            for some in 0..hello.len() {
                assert_eq!(encrypts(&hello[..some]), Encrypts::Unknown);
            }
            assert_eq!(encrypts(&hello), found);
        }
        assert_eq!(encrypts(b"GET / HTTP/1.1"), Encrypts::No);
        assert_eq!(encrypts(b"\x16\x01"), Encrypts::No);
        assert_eq!(encrypts(b"\x16\x03\x01\x00\x05hello"), Encrypts::ForTheWeb);
    }
}
