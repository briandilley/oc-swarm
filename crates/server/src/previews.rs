//! Which ports of sandboxes each browser shows as previews, and at which of the server's own ports.
//!
//! All previews of a browser share their cookies, because browsers don't tell ports apart there. So
//! a browser only shows previews of one sandbox at a time.

use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::time::Instant;
use url::{Host, Url};
use uuid::Uuid;

use crate::{
    identity::SignedIn,
    opened::{Connection, NoConnection, OpenedPorts},
    sandboxes::Denied,
    site,
    token::Token,
};

/// How long a link to a preview works. It works once.
const LINK_LASTS: Duration = Duration::from_secs(10 * 60);

/// Where browsers find previews.
#[derive(Clone, Default)]
pub struct Addresses {
    /// The server's own ports for them, or none if it has no previews.
    pub ports: Vec<u16>,
    pub secure: bool,
    /// For people who open the server by a name.
    pub network: Option<Ipv4Addr>,
    /// Instead of all addresses, if the server has a domain.
    pub second: Option<Second>,
}

/// A name that only previews have.
#[derive(Clone)]
pub struct Second {
    pub name: String,
    /// Where the swarm is, which browsers take for another site.
    pub swarm: Url,
    /// Whether a proxy has the ports, and everything arrives at the swarm's own one.
    pub behind_proxy: bool,
}

impl Addresses {
    /// The first address of these that others in the network can use.
    pub fn network(names: &[String]) -> Option<Ipv4Addr> {
        let mut addresses = names.iter().filter_map(|name| name.trim().parse().ok());
        addresses.find(|address: &Ipv4Addr| !address.is_loopback())
    }

    /// A preview needs another host than the swarm, or it would get the swarm's cookies. The same
    /// IPv4 address written as IPv6 is another host for browsers, and leads to the same place.
    fn beside(&self, swarm: &str, port: u16) -> Option<Url> {
        if let Some(Second { name, .. }) = &self.second {
            return Url::parse(&format!("https://{name}:{port}/")).ok();
        }
        let swarm = Url::parse(&format!("http://{swarm}")).ok()?;
        let address = match swarm.host()? {
            Host::Ipv4(address) => address,
            Host::Domain("localhost") => Ipv4Addr::LOCALHOST,
            Host::Domain(_) => self.network?,
            Host::Ipv6(_) => return None,
        };
        let scheme = if self.secure { "https" } else { "http" };
        let host = if address.is_loopback() {
            // Browsers trust this one without HTTPS too. The swarm is at `localhost` then.
            Ipv4Addr::LOCALHOST.to_string()
        } else {
            format!("[{}]", address.to_ipv6_mapped())
        };
        Url::parse(&format!("{scheme}://{host}:{port}/")).ok()
    }

    /// Where the swarm is instead, if this host is one that only previews may have. With a name for
    /// them, that is every name of the same site.
    pub fn swarm_instead_of(&self, host: &str) -> Option<Url> {
        if self.ports.is_empty() {
            return None;
        }
        let scheme = if self.secure { "https" } else { "http" };
        let mut url = Url::parse(&format!("{scheme}://{host}/")).ok()?;
        if let Some(Second { name, swarm, .. }) = &self.second {
            let is_theirs = site::is_same(&url.host()?, &Host::Domain(name));
            return is_theirs.then(|| swarm.clone());
        }
        let address = address_of_preview(&url)?;
        let swarm = if address.is_loopback() {
            "localhost".into()
        } else {
            address.to_string()
        };
        url.set_host(Some(&swarm)).ok()?;
        Some(url)
    }
}

/// The IPv4 address behind a host that only previews have.
pub fn address_of_preview(url: &Url) -> Option<Ipv4Addr> {
    match url.host()? {
        Host::Ipv4(address) if address.is_loopback() => Some(address),
        Host::Ipv6(address) => address.to_ipv4_mapped(),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Previews {
    pub addresses: Addresses,
    opened: OpenedPorts,
    /// By the sign-in of the browser that opened them.
    all: Arc<Mutex<HashMap<Uuid, Shown>>>,
}

/// What one browser shows.
struct Shown {
    sandbox: Uuid,
    /// What the browser keeps in a cookie, for all of its previews.
    token: Token,
    /// One for each of the server's ports.
    places: Vec<Option<Place>>,
    /// Where the next one goes. Another port each time leaves old pages and their data behind.
    next: usize,
}

struct Place {
    opened: Uuid,
    port: u16,
    link: Option<(Vec<u8>, Instant)>,
    /// Whether the browser forgot what an earlier sandbox had there.
    clean: bool,
    /// Whether the browser came here with the last link.
    arrived: bool,
}

/// What a page needs to know about previews.
#[derive(serde::Serialize)]
pub struct Now {
    /// Whether this server can show any.
    available: bool,
    /// If previews have a name of their own. Whether it leads here is up to people then.
    #[serde(skip_serializing_if = "Option::is_none")]
    named: Option<Named>,
    open: Vec<Open>,
}

#[derive(serde::Serialize)]
struct Named {
    name: String,
    ports: Vec<u16>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Open {
    id: Uuid,
    sandbox_id: Uuid,
    port: u16,
    arrived: bool,
}

/// A new preview.
pub struct Preview {
    pub id: Uuid,
    pub url: Url,
}

/// What a request to a preview leads to.
#[derive(Clone, Copy)]
pub struct Target {
    opened: Uuid,
    /// Of the program in the sandbox.
    pub port: u16,
}

impl Previews {
    pub fn new(opened: OpenedPorts, addresses: Addresses) -> Self {
        Self {
            addresses,
            opened,
            all: Arc::default(),
        }
    }

    fn all(&self) -> MutexGuard<'_, HashMap<Uuid, Shown>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the browser that asks shows.
    pub fn now(&self, by: &SignedIn) -> Now {
        let all = self.all();
        let shown = all.get(&by.id).into_iter();
        let open = shown.flat_map(|shown| {
            let open = |place: &Place| Open {
                id: place.opened,
                sandbox_id: shown.sandbox,
                port: place.port,
                arrived: place.arrived,
            };
            let places = shown.places.iter().flatten();
            places
                .filter(|place| self.opened.is_open(place.opened))
                .map(open)
        });
        Now {
            available: !self.addresses.ports.is_empty(),
            named: self.addresses.second.as_ref().map(|second| Named {
                name: second.name.clone(),
                ports: self.addresses.ports.clone(),
            }),
            open: open.collect(),
        }
    }

    /// Shows a port to the browser that asks, which knows the swarm as `host`. Ends its previews of
    /// other sandboxes.
    pub async fn open(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        port: u16,
        host: &str,
    ) -> sqlx::Result<Result<Preview, Denied>> {
        if self.addresses.ports.is_empty() {
            return Ok(Denied::unavailable("This server can't show previews."));
        }
        if self.addresses.beside(host, 0).is_none() {
            return Ok(Denied::unavailable(
                "Previews need the server's address. Open the server by its IPv4 address first.",
            ));
        }
        let opened = match self.opened.open(by, sandbox, port).await? {
            Ok(opened) => opened,
            Err(denied) => return Ok(Err(denied)),
        };
        let link = Token::new();
        let place = Place {
            opened,
            port,
            link: Some((link.hash(), Instant::now() + LINK_LASTS)),
            clean: false,
            arrived: false,
        };
        let Some((id, n)) = self.place(by.id, sandbox, place) else {
            self.opened.close(opened);
            let most = self.addresses.ports.len();
            return Ok(Err(Denied::Unavailable(format!(
                "This browser has {most} previews open already. Close one first."
            ))));
        };
        let url = self.addresses.beside(host, self.addresses.ports[n]);
        let url = url.and_then(|url| url.join(&format!("{OPEN}{}", link.reveal())).ok());
        Ok(match url {
            Some(url) => Ok(Preview { id, url }),
            None => Denied::unavailable("This server can't show previews."),
        })
    }

    /// Finds a place for a port. Returns what is open there, and which place it is.
    fn place(&self, browser: Uuid, sandbox: Uuid, mut new: Place) -> Option<(Uuid, usize)> {
        let is_open = |place: &Option<Place>| {
            let place = place.as_ref();
            place.is_some_and(|place| self.opened.is_open(place.opened))
        };
        let mut all = self.all();
        all.retain(|id, shown| *id == browser || shown.places.iter().any(is_open));
        let most = self.addresses.ports.len();
        let shown = all.entry(browser).or_insert_with(|| Shown {
            sandbox,
            token: Token::new(),
            places: (0..most).map(|_| None).collect(),
            next: usize::from(Uuid::new_v4().as_bytes()[0]) % most,
        });
        if shown.sandbox != sandbox {
            for place in shown.places.iter_mut().filter_map(Option::take) {
                self.opened.close(place.opened);
            }
            // Pages that are still open can't use what the next sandbox gets.
            shown.token = Token::new();
            shown.sandbox = sandbox;
        }
        let same = shown.places.iter_mut().enumerate().find_map(|(n, place)| {
            let is_open = is_open(place);
            let place = place.as_mut()?;
            (is_open && place.port == new.port).then_some((n, place))
        });
        if let Some((n, place)) = same {
            self.opened.close(new.opened);
            place.link = new.link;
            place.arrived = false;
            return Some((place.opened, n));
        }
        let n = (0..most)
            .map(|n| (shown.next + n) % most)
            .find(|n| !is_open(&shown.places[*n]))?;
        shown.next = (n + 1) % most;
        // This sandbox may have had it before.
        new.clean = shown.places[n].as_ref().is_some_and(|place| place.clean);
        let id = new.opened;
        shown.places[n] = Some(new);
        Some((id, n))
    }

    /// Returns false if this browser has no such preview.
    pub fn close(&self, by: &SignedIn, id: Uuid) -> bool {
        let all = self.all();
        let places = all.get(&by.id).into_iter().flat_map(|shown| &shown.places);
        let found = places.flatten().any(|place| place.opened == id);
        if found {
            self.opened.close(id);
        }
        found
    }

    /// Whether the browser has to forget something before it follows a link, or nothing if the
    /// link doesn't work. The cookie says whether it shows this sandbox already.
    pub fn look_at_link(&self, n: usize, link: &str, cookie: Option<&str>) -> Option<Forget> {
        let mut all = self.all();
        let shown = with_link(&mut all, n, link)?;
        let place = shown.places[n].as_ref()?;
        Some(Forget {
            cookies: cookie.is_none_or(|cookie| !fits(shown, cookie)),
            data: !place.clean,
        })
    }

    /// Notes that a browser came here with a link, whatever happens to it after that.
    pub fn arrived(&self, n: usize, link: &str) {
        let mut all = self.all();
        if let Some(place) = with_link(&mut all, n, link).and_then(|shown| shown.places[n].as_mut())
        {
            place.arrived = true;
        }
    }

    /// Uses up a link. Returns what the browser has to keep.
    pub fn follow_link(&self, n: usize, link: &str) -> Option<String> {
        let mut all = self.all();
        let shown = with_link(&mut all, n, link)?;
        let place = shown.places[n].as_mut()?;
        place.link = None;
        place.clean = true;
        Some(shown.token.reveal().to_owned())
    }

    /// What a browser with this cookie sees at one of the server's ports.
    pub fn find(&self, n: usize, cookie: &str) -> Option<Target> {
        let all = self.all();
        let shown = all.values().find(|shown| fits(shown, cookie))?;
        let place = shown.places[n].as_ref()?;
        Some(Target {
            opened: place.opened,
            port: place.port,
        })
    }

    pub async fn connect(&self, target: Target) -> Result<Connection, NoConnection> {
        self.opened.connect(target.opened).await
    }
}

/// Where a link leads.
pub const OPEN: &str = "/.swarm-preview/open/";

pub struct Forget {
    pub cookies: bool,
    pub data: bool,
}

fn fits(shown: &Shown, cookie: &str) -> bool {
    shown.token.hash() == Token::received(cookie).hash()
}

fn with_link<'a>(all: &'a mut HashMap<Uuid, Shown>, n: usize, link: &str) -> Option<&'a mut Shown> {
    let hash = Token::received(link).hash();
    let now = Instant::now();
    all.values_mut().find(|shown| {
        let place = shown.places[n].as_ref();
        let link = place.and_then(|place| place.link.as_ref());
        link.is_some_and(|(known, until)| *known == hash && now < *until)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(secure: bool) -> Addresses {
        let names = ["localhost", "home.local", "127.0.0.1", "192.168.1.20"].map(String::from);
        Addresses {
            ports: vec![28080],
            secure,
            network: Addresses::network(&names),
            second: None,
        }
    }

    #[test]
    fn a_preview_never_shares_the_swarms_host() {
        for (secure, swarm, preview) in [
            (
                true,
                "192.168.1.20:8080",
                "https://[::ffff:c0a8:114]:28080/",
            ),
            (true, "home.local:8080", "https://[::ffff:c0a8:114]:28080/"),
            (true, "10.0.0.5", "https://[::ffff:a00:5]:28080/"),
            (true, "localhost:8080", "https://127.0.0.1:28080/"),
            (false, "localhost:8080", "http://127.0.0.1:28080/"),
        ] {
            let all = addresses(secure);
            let url = all.beside(swarm, 28080).unwrap();
            assert_eq!(url.as_str(), preview);
            // Nor does the swarm ever answer there, on whatever port.
            let host = url.host_str().unwrap();
            assert!(all.swarm_instead_of(host).is_some(), "{host}");
            assert!(all.swarm_instead_of(swarm).is_none(), "{swarm}");
        }
        assert!(addresses(true).beside("[fd00::1]:8080", 28080).is_none());
    }

    #[test]
    fn a_name_for_previews_is_never_the_swarms() {
        let all = Addresses {
            second: Some(Second {
                name: "previews.example.net".into(),
                swarm: "https://swarm.example.com/".parse().unwrap(),
                behind_proxy: false,
            }),
            ..addresses(true)
        };
        // However people opened the swarm.
        for swarm in ["swarm.example.com", "192.168.1.20:8080"] {
            let url = all.beside(swarm, 28080).unwrap();
            assert_eq!(url.as_str(), "https://previews.example.net:28080/");
            assert!(all.swarm_instead_of(swarm).is_none(), "{swarm}");
        }
        for host in [
            "previews.example.net:28080",
            "PREVIEWS.example.net.",
            "example.net:8080",
            "swarm.example.net",
        ] {
            let swarm = all.swarm_instead_of(host).unwrap();
            assert_eq!(swarm.as_str(), "https://swarm.example.com/", "{host}");
        }
    }

    #[test]
    fn leads_from_a_previews_host_to_the_swarm() {
        let to = |secure, host| {
            addresses(secure)
                .swarm_instead_of(host)
                .unwrap()
                .to_string()
        };
        assert_eq!(to(false, "127.0.0.1:8080"), "http://localhost:8080/");
        assert_eq!(
            to(true, "[::ffff:c0a8:114]:8080"),
            "https://192.168.1.20:8080/"
        );
        assert_eq!(to(true, "[::ffff:7f00:1]:8080"), "https://localhost:8080/");
        let none = Addresses::default();
        assert!(none.swarm_instead_of("127.0.0.1:8080").is_none());
    }
}
