//! Which `Host` the server answers to, against DNS rebinding: a web page whose name comes to
//! resolve to this computer reaches the server as its own origin, so CORS doesn't stop it, but
//! its requests still name it in `Host`. teta-wot refuses them with `421 Misdirected Request`,
//! before CORS, the token or the routes.
//!
//! - **Managed,** on 127.0.0.1: loopback's names, `localhost`, `127.0.0.1` and `[::1]`, on any
//!   port ([`Hosts::loopback`]).
//! - **With `--listen`:** loopback's names too, since every address includes loopback's or none
//!   is reached through them; the address itself, when it names one interface; and each name
//!   given with `--allow-host`, such as `lab-pc.local`: the names clients use for this computer.

use std::net::IpAddr;

use teta_wot::server::Hosts;

/// The names a server listening on `ip` answers to: loopback's, `ip` itself if it names one
/// interface, and `allowed`.
pub fn for_address(ip: IpAddr, allowed: &[String]) -> Hosts {
    let mut names: Vec<String> = Hosts::LOOPBACK.map(String::from).to_vec();
    if !ip.is_loopback() && !ip.is_unspecified() {
        names.push(match ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        });
    }
    names.extend(allowed.iter().cloned());
    Hosts::only(names)
}

/// Reads a name for `--allow-host`: `host` or `host:port`, as a client writes it in `Host`. A
/// host is a name or an IPv4 address of letters, digits, `-` and `.`, or an IPv6 address in
/// brackets.
pub fn name(text: &str) -> Result<String, String> {
    let wrong = || {
        format!(
            "`{text}` isn't a host name, such as lab-pc.local or lab-pc.local:5000, without a \
             scheme or a path"
        )
    };
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (address, port) = rest.split_once(']').ok_or_else(wrong)?;
            let address_ok = !address.is_empty()
                && address
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
            (address_ok.then_some(address).ok_or_else(wrong)?, port)
        }
        None => text.split_at(text.find(':').unwrap_or(text.len())),
    };
    let host_ok = text.starts_with('[')
        || (!host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.')));
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|digits| digits.parse::<u16>().is_ok());
    if host_ok && port_ok {
        Ok(text.to_owned())
    } else {
        Err(wrong())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(hosts: &Hosts) -> Vec<&str> {
        hosts
            .accepted()
            .expect("a list")
            .iter()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn on_loopback_its_names_alone() {
        for ip in ["127.0.0.1", "::1", "127.0.0.2"] {
            let hosts = for_address(ip.parse().unwrap(), &[]);
            assert_eq!(hosts, Hosts::loopback(), "{ip}");
        }
    }

    #[test]
    fn on_one_interface_its_address_too() {
        let hosts = for_address("192.168.1.20".parse().unwrap(), &[]);
        assert_eq!(
            accepted(&hosts),
            ["localhost", "127.0.0.1", "[::1]", "192.168.1.20"]
        );
        let hosts = for_address("fe80::1".parse().unwrap(), &[]);
        assert_eq!(accepted(&hosts)[3], "[fe80::1]");
    }

    #[test]
    fn on_every_interface_the_names_allowed() {
        let hosts = for_address("0.0.0.0".parse().unwrap(), &[]);
        assert_eq!(hosts, Hosts::loopback());
        let hosts = for_address(
            "0.0.0.0".parse().unwrap(),
            &["lab-pc.local".to_owned(), "lab-pc:5000".to_owned()],
        );
        assert_eq!(
            accepted(&hosts),
            [
                "localhost",
                "127.0.0.1",
                "[::1]",
                "lab-pc.local",
                "lab-pc:5000"
            ]
        );
    }

    #[test]
    fn names_are_hosts_and_ports_only() {
        for good in [
            "lab-pc.local",
            "lab-pc.local:5000",
            "LAB-PC",
            "192.168.1.20",
            "192.168.1.20:8000",
            "[::1]",
            "[fe80::1]:5000",
        ] {
            assert_eq!(name(good).as_deref(), Ok(good));
        }
        for bad in [
            "",
            "http://lab-pc.local",
            "lab-pc.local/",
            "lab-pc.local:",
            "lab-pc.local:port",
            "lab-pc.local:70000",
            "lab pc",
            "*",
            "[]",
            "[::1",
            "[zz::1]",
            "[::1]x",
            ":5000",
        ] {
            assert!(name(bad).is_err(), "{bad:?}");
        }
    }
}
