//! Which names browsers take for one site. Whatever is there can set cookies for all of it, and
//! delete them. Being another host isn't enough for something hostile.
//!
//! Browsers know from the Public Suffix List where people can get names of their own. This program
//! has the list from when it was built.

use url::Host;

/// The part of a name that belongs to one person, such as `example.com` or `alex.duckdns.org`.
/// Nothing if nobody owns it, such as `com`, `duckdns.org` or a name without dots.
pub fn of(name: &str) -> Option<&str> {
    psl::domain_str(name.trim_end_matches('.'))
}

/// If in doubt, they are the same.
pub fn is_same<S: AsRef<str>, T: AsRef<str>>(one: &Host<S>, other: &Host<T>) -> bool {
    match (one, other) {
        (Host::Domain(one), Host::Domain(other)) => {
            let [one, other] =
                [one.as_ref(), other.as_ref()].map(|name| name.trim_end_matches('.'));
            let is_below = |one: &str, other: &str| {
                let above = one.strip_suffix(other);
                above.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
            };
            is_below(one, other)
                || is_below(other, one)
                || of(one).is_some_and(|site| of(other) == Some(site))
        }
        (Host::Ipv4(one), Host::Ipv4(other)) => one == other,
        (Host::Ipv6(one), Host::Ipv6(other)) => one == other,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(one: &str, other: &str) -> bool {
        let [one, other] = [one, other].map(|host| Host::parse(host).unwrap());
        assert_eq!(is_same(&one, &other), is_same(&other, &one));
        is_same(&one, &other)
    }

    /// Chromium 161 and Firefox 162 say the same about all of these that they can open.
    #[test]
    fn knows_which_names_browsers_keep_apart() {
        for (one, other) in [
            ("swarm.example.com", "swarm.example.com"),
            ("swarm.example.com", "preview.example.com"),
            ("swarm.example.com", "preview.swarm.example.com"),
            ("swarm.example.com", "example.com"),
            ("SWARM.Example.com.", "preview.example.com"),
            ("10-0-0-5.nip.io", "preview-10-0-0-5.nip.io"),
            ("swarm.fritz.box", "preview.fritz.box"),
            // Devices of one network with Tailscale, and of one router.
            ("swarm.tail1234.ts.net", "preview.tail1234.ts.net"),
            ("swarm.abc123.myfritz.net", "preview.abc123.myfritz.net"),
            // Where people get names. Nobody has that one, but better safe.
            ("alex.duckdns.org", "duckdns.org"),
            ("swarm.公司.cn", "preview.swarm.xn--55qx5d.cn"),
            ("swarm", "swarm."),
            ("swarm", "preview.swarm"),
            ("192.168.1.20", "192.168.1.20"),
        ] {
            assert!(same(one, other), "{one} {other}");
        }
        for (one, other) in [
            ("swarm.example.com", "preview.example.net"),
            ("swarm-example.com", "example.com"),
            ("alex-swarm.co.uk", "alex-previews.co.uk"),
            ("alex-swarm.duckdns.org", "alex-previews.duckdns.org"),
            ("alex.duckdns.org", "alex.dynv6.net"),
            ("swarm.公司.cn", "preview.公司.cn"),
            ("swarm.lan", "preview.lan"),
            ("swarm.home.arpa", "preview.home.arpa"),
            ("swarm", "preview"),
            ("swarm.example.com", "192.168.1.20"),
            ("192.168.1.20", "192.168.1.21"),
            ("192.168.1.20", "[::ffff:c0a8:114]"),
        ] {
            assert!(!same(one, other), "{one} {other}");
        }
    }

    /// A service that came after the list is safe: its names look like those of one person.
    #[test]
    fn takes_names_of_an_unknown_service_for_one_site() {
        assert!(same("alex.new-names.example", "riley.new-names.example"));
    }
}
