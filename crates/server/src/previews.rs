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

use tokio::time::{Instant, sleep_until};
use url::{Host, Url};
use uuid::Uuid;

use crate::{
    identity::SignedIn,
    opened::{Connection, NoConnection, OpenedPorts},
    sandboxes::Denied,
    shared_previews::{Let, SharedPreviews},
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

    /// What the swarm's own page may show inside it, for its content security policy. Nothing if there
    /// are no previews.
    ///
    /// Those policies have no way to write an IPv6 address, which previews without a name have. So
    /// they only say the port then.
    pub fn frame_sources(&self) -> Option<String> {
        let scheme = if self.secure { "https" } else { "http" };
        let host = self.second.as_ref().map_or("*", |second| &second.name);
        let all = self.ports.iter();
        let all: Vec<_> = all
            .map(|port| format!("{scheme}://{host}:{port}"))
            .collect();
        (!all.is_empty()).then(|| all.join(" "))
    }
}

/// Where a browser shows a preview. It keeps other cookies for each, and most keep other data too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Within {
    Tab,
    /// Inside the swarm's page, next to a session.
    Swarm,
}

/// Who asks for a preview, and how.
pub struct Asked<'a> {
    /// What their browser calls the swarm, with the port.
    pub host: &'a str,
    /// Where the page is that asks. Only that one may show the preview inside it.
    pub origin: Option<Arc<str>>,
    pub within: Within,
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
    pub shared: SharedPreviews,
    opened: OpenedPorts,
    /// By the sign-in of the browser that opened them.
    all: Arc<Mutex<HashMap<Uuid, Shown>>>,
}

/// What one browser shows.
struct Shown {
    sandbox: Uuid,
    /// The swarm's page that may show them inside it.
    swarm: Option<Arc<str>>,
    /// What the browser keeps in a cookie for all of its previews, or in one for each of [`Within`].
    token: Token,
    /// One for each of the server's ports.
    places: Vec<Option<Place>>,
    /// Where the next one goes. Another port each time leaves old pages and their data behind.
    next: usize,
}

struct Place {
    opened: Uuid,
    port: u16,
    tab: Seen,
    embedded: Seen,
}

/// How far a browser is with a preview, in a tab or inside the swarm's page.
#[derive(Default)]
struct Seen {
    /// The hash of the last link, if nobody followed it, and until when that works.
    link: Option<(Vec<u8>, Instant)>,
    /// Whether the browser forgot what an earlier sandbox had there.
    clean: bool,
    /// Whether it got there with the last link. In a tab, the server doesn't know more than that it
    /// came. Inside the page, it has also kept the cookie.
    arrived: bool,
    /// Whether it ever got there. A tab from an earlier link may still be open.
    was_there: bool,
}

impl Place {
    fn seen(&mut self, within: Within) -> &mut Seen {
        match within {
            Within::Tab => &mut self.tab,
            Within::Swarm => &mut self.embedded,
        }
    }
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
    embedded: bool,
}

/// What someone wants to see.
pub enum Wanted<'a> {
    /// A port of one of their own sandboxes.
    Own { sandbox: Uuid, port: u16 },
    /// What a link from someone else leads to.
    Shared(&'a Token),
}

/// A new preview.
pub struct Preview {
    pub id: Uuid,
    pub url: Url,
}

/// What a request to a preview leads to.
pub struct Target {
    opened: Uuid,
    /// Of the program in the sandbox.
    pub port: u16,
    pub within: Within,
    /// The swarm's page that may show it inside.
    pub swarm: Option<Arc<str>>,
}

impl Previews {
    pub fn new(opened: OpenedPorts, shared: SharedPreviews, addresses: Addresses) -> Self {
        Self {
            addresses,
            shared,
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
                arrived: place.tab.arrived,
                embedded: place.embedded.arrived,
            };
            let places = shown.places.iter().flatten();
            places
                .filter(|place| self.opened.is_open(place.opened))
                .map(open)
        });
        Now {
            available: self.are_available(),
            named: self.addresses.second.as_ref().map(|second| Named {
                name: second.name.clone(),
                ports: self.addresses.ports.clone(),
            }),
            open: open.collect(),
        }
    }

    /// Without another name, a server with a domain shows none.
    pub fn are_available(&self) -> bool {
        !self.addresses.ports.is_empty()
    }

    /// Shows a port to the browser that asks. Ends its previews of other sandboxes.
    pub async fn open(
        &self,
        by: &SignedIn,
        wanted: Wanted<'_>,
        Asked {
            host,
            origin,
            within,
        }: Asked<'_>,
    ) -> sqlx::Result<Result<Preview, Denied>> {
        if !self.are_available() {
            return Ok(Denied::unavailable("This server can't show previews."));
        }
        if self.addresses.beside(host, 0).is_none() {
            return Ok(Denied::unavailable(
                "Previews need the server's address. Open the server by its IPv4 address first.",
            ));
        }
        let found = match wanted {
            Wanted::Own { sandbox, port } => {
                let opened = self.opened.open(by, sandbox, port).await?;
                opened.map(|opened| Let {
                    sandbox,
                    port,
                    opened,
                })
            }
            Wanted::Shared(link) => self.shared.open(by, link).await?,
        };
        let Let {
            sandbox,
            port,
            opened,
        } = match found {
            Ok(found) => found,
            Err(denied) => return Ok(Err(denied)),
        };
        let link = Token::new();
        let place = Place {
            opened,
            port,
            tab: Seen::default(),
            embedded: Seen::default(),
        };
        let until = Instant::now() + LINK_LASTS;
        let new = (within, (link.hash(), until));
        let Some((id, n)) = self.place(by.id, sandbox, origin, place, new) else {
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
    fn place(
        &self,
        browser: Uuid,
        sandbox: Uuid,
        swarm: Option<Arc<str>>,
        mut new: Place,
        (within, link): (Within, (Vec<u8>, Instant)),
    ) -> Option<(Uuid, usize)> {
        let is_open = |place: &Option<Place>| {
            let place = place.as_ref();
            place.is_some_and(|place| self.opened.is_open(place.opened))
        };
        let mut all = self.all();
        all.retain(|id, shown| *id == browser || shown.places.iter().any(is_open));
        let most = self.addresses.ports.len();
        let shown = all.entry(browser).or_insert_with(|| Shown {
            sandbox,
            swarm: None,
            token: Token::new(),
            places: (0..most).map(|_| None).collect(),
            next: usize::from(Uuid::new_v4().as_bytes()[0]) % most,
        });
        shown.swarm = swarm;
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
            let seen = place.seen(within);
            seen.link = Some(link);
            seen.arrived = false;
            return Some((place.opened, n));
        }
        let n = (0..most)
            .map(|n| (shown.next + n) % most)
            .find(|n| !is_open(&shown.places[*n]))?;
        shown.next = (n + 1) % most;
        // This sandbox may have had it before.
        if let Some(before) = &shown.places[n] {
            new.tab.clean = before.tab.clean;
            new.embedded.clean = before.embedded.clean;
        }
        new.seen(within).link = Some(link);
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

    /// Closes one that the swarm's page showed inside it, unless this browser also had it in a tab. If a tab
    /// may still be on its way, that decides. Returns false if this browser has no such preview.
    pub fn close_inside(&self, by: &SignedIn, id: Uuid) -> bool {
        let mut all = self.all();
        let shown = all.get_mut(&by.id).into_iter();
        let mut places = shown.flat_map(|shown| shown.places.iter_mut().flatten());
        let Some(place) = places.find(|place| place.opened == id) else {
            return false;
        };
        place.embedded.link = None;
        place.embedded.arrived = false;
        if place.tab.was_there {
            return true;
        }
        let link = place.tab.link.as_ref().map(|(_, until)| *until);
        let Some(until) = link.filter(|until| Instant::now() < *until) else {
            self.opened.close(id);
            return true;
        };
        let (previews, browser) = (self.clone(), by.id);
        tokio::spawn(async move {
            sleep_until(until).await;
            previews.close_unseen(browser, id);
        });
        true
    }

    /// Closes one that nobody has ever seen in a tab, nor sees inside the swarm's page now.
    fn close_unseen(&self, browser: Uuid, id: Uuid) {
        let all = self.all();
        let shown = all.get(&browser).into_iter();
        let mut places = shown.flat_map(|shown| shown.places.iter().flatten());
        let Some(place) = places.find(|place| place.opened == id) else {
            return;
        };
        // A later link keeps it open, like any that somebody asks for.
        let waits = |seen: &Seen| {
            let link = seen.link.as_ref();
            link.is_some_and(|(_, until)| Instant::now() < *until)
        };
        let is_seen = place.tab.was_there || place.embedded.arrived;
        if !is_seen && !waits(&place.tab) && !waits(&place.embedded) {
            self.opened.close(id);
        }
    }

    /// Notes that a browser came here with a link, whatever happens to it after that. Returns nothing
    /// if the link doesn't work. The cookie says whether the browser shows this sandbox already.
    pub fn look_at_link<'a>(
        &self,
        n: usize,
        link: &str,
        cookie: impl FnOnce(Within) -> Option<&'a str>,
    ) -> Option<Looked> {
        let mut all = self.all();
        let (shown, within) = with_link(&mut all, n, link)?;
        let forget_cookies = cookie(within).is_none_or(|cookie| !fits(shown, cookie));
        let swarm = shown.swarm.clone();
        let seen = shown.places[n].as_mut()?.seen(within);
        seen.arrived |= within == Within::Tab;
        seen.was_there |= within == Within::Tab;
        Some(Looked {
            within,
            swarm,
            forget_cookies,
            forget_data: !seen.clean,
        })
    }

    /// Uses up a link for this. Returns what the browser has to keep.
    pub fn follow_link(&self, n: usize, link: &str, within: Within) -> Option<String> {
        let mut all = self.all();
        let (shown, _) = with_link(&mut all, n, link).filter(|(_, is_for)| *is_for == within)?;
        let seen = shown.places[n].as_mut()?.seen(within);
        seen.link = None;
        seen.clean = true;
        Some(shown.token.reveal().to_owned())
    }

    /// What a browser with this cookie sees at one of the server's ports.
    pub fn find(&self, n: usize, cookie: &str, within: Within) -> Option<Target> {
        let all = self.all();
        let shown = all.values().find(|shown| fits(shown, cookie))?;
        let place = shown.places[n].as_ref()?;
        Some(Target {
            opened: place.opened,
            port: place.port,
            within,
            swarm: shown.swarm.clone(),
        })
    }

    /// Notes that the swarm's page shows this inside it. Only a browser that keeps the cookie there gets
    /// this far.
    pub fn is_embedded(&self, target: &Target) {
        let mut all = self.all();
        let places = all.values_mut().flat_map(|shown| &mut shown.places);
        let place = places.flatten().find(|place| place.opened == target.opened);
        if let Some(place) = place {
            place.embedded.arrived = true;
        }
    }

    pub async fn connect(&self, target: &Target) -> Result<Connection, NoConnection> {
        self.opened.connect(target.opened).await
    }
}

/// Where a link leads.
pub const OPEN: &str = "/.swarm-preview/open/";

/// What a link is for.
pub struct Looked {
    pub within: Within,
    /// The swarm's page that may show it inside.
    pub swarm: Option<Arc<str>>,
    /// What the browser has to forget before it follows the link.
    pub forget_cookies: bool,
    pub forget_data: bool,
}

fn fits(shown: &Shown, cookie: &str) -> bool {
    shown.token.hash() == Token::received(cookie).hash()
}

fn with_link<'a>(
    all: &'a mut HashMap<Uuid, Shown>,
    n: usize,
    link: &str,
) -> Option<(&'a mut Shown, Within)> {
    let hash = Token::received(link).hash();
    let now = Instant::now();
    let fits = |seen: &Seen| {
        let link = seen.link.as_ref();
        link.is_some_and(|(known, until)| *known == hash && now < *until)
    };
    all.values_mut().find_map(|shown| {
        let place = shown.places[n].as_ref()?;
        let within = if fits(&place.tab) {
            Within::Tab
        } else if fits(&place.embedded) {
            Within::Swarm
        } else {
            return None;
        };
        Some((shown, within))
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
    fn the_swarms_page_only_shows_previews_inside_it() {
        let mut all = addresses(true);
        all.ports = vec![28080, 28081];
        // No policy can say `[::ffff:c0a8:114]`.
        let sources = all.frame_sources().unwrap();
        assert_eq!(sources, "https://*:28080 https://*:28081");
        all.second = Some(Second {
            name: "previews.example.net".into(),
            swarm: "https://swarm.example.com/".parse().unwrap(),
            behind_proxy: true,
        });
        let sources = all.frame_sources().unwrap();
        assert_eq!(
            sources,
            "https://previews.example.net:28080 https://previews.example.net:28081"
        );
        assert!(Addresses::default().frame_sources().is_none());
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
