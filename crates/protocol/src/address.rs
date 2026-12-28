use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// Reads a server address. Everything between computers must use HTTPS.
pub fn parse(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|error| error.to_string())?;
    match url.scheme() {
        "https" => {}
        "http" if is_this_computer(&url) => {}
        "http" => return Err("use https:// unless the server is on this computer".into()),
        _ => return Err("use an https:// address".into()),
    }
    let bare = url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if !bare {
        return Err("leave out everything after the host and port".into());
    }
    Ok(url)
}

pub fn is_this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Whether it is on the internet. Private and special addresses may belong to a home
/// network, a cloud provider or the computer itself.
pub fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

/// Whether a self-hosted model server may be there: on the internet or in a private network. Never
/// where cloud providers keep the credentials of their machines, or where many hear a request.
/// Whoever connects also has to refuse its own addresses.
pub fn may_have_model_server(address: IpAddr) -> bool {
    let address = address.to_canonical();
    is_public(address)
        || match address {
            IpAddr::V4(address) => {
                let [a, b, ..] = address.octets();
                address.is_private()
                    // Tailscale, except for what Alibaba has there.
                    || (a == 100
                        && (64..128).contains(&b)
                        && address != Ipv4Addr::new(100, 100, 100, 200))
            }
            IpAddr::V6(address) => {
                let [a, b, ..] = address.segments();
                // Amazon's is among the private ones.
                address.is_unique_local() && (a, b) != (0xfd00, 0x0ec2)
            }
        }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_documentation()
        || a == 0
        // Shared by providers, and used by Tailscale.
        || (a == 100 && (64..128).contains(&b))
        || (a, b, c) == (192, 0, 0)
        || (a, b, c) == (192, 88, 99)
        || (a == 198 && (b == 18 || b == 19))
        // Multicast, reserved and broadcast.
        || a >= 224
        // Looks public, but belongs to the host that an Azure machine runs on.
        || address == Ipv4Addr::new(168, 63, 129, 16))
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let [a, b, ..] = address.segments();
    // Only this part is in use on the internet.
    (0x2000..0x4000).contains(&a)
        // Special purposes, including Teredo.
        && !(a == 0x2001 && b < 0x0200)
        && !(a == 0x2001 && b == 0x0db8)
        && !(a == 0x3fff && b < 0x1000)
        // Contains an IPv4 address.
        && a != 0x2002
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_internet_addresses_are_public() {
        for address in [
            "1.1.1.1",
            "140.82.112.3",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(address.parse().unwrap()), "{address}");
        }
        for address in [
            "0.0.0.0",
            "10.1.2.3",
            "100.100.100.200",
            "127.0.0.1",
            "168.63.129.16",
            "169.254.169.254",
            "172.17.0.1",
            "192.0.0.192",
            "192.168.86.159",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}");
        }
    }
    #[test]
    fn model_servers_are_never_at_special_addresses() {
        for address in [
            "1.1.1.1",
            "10.1.2.3",
            "100.101.102.103",
            "172.17.0.1",
            "192.168.86.159",
            "::ffff:192.168.86.159",
            "2606:4700::1111",
            "fd12:3456::1",
        ] {
            assert!(may_have_model_server(address.parse().unwrap()), "{address}");
        }
        for address in [
            "0.0.0.0",
            "100.100.100.200",
            "127.0.0.1",
            "168.63.129.16",
            "169.254.169.254",
            "169.254.170.2",
            "192.0.0.192",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::10.1.2.3",
            "64:ff9b::a9fe:a9fe",
            "2002:a9fe:a9fe::",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(
                !may_have_model_server(address.parse().unwrap()),
                "{address}"
            );
        }
    }
}
