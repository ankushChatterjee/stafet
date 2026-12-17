//! Where a webhook may go. A subscription's URL is written by whoever may
//! create one, so without a guard it reaches inside the network: the
//! cloud's metadata service, a database on loopback, a router's admin page.
//!
//! The check runs on the addresses DNS returned, inside the HTTP client's
//! resolver, so the connection goes to an address that was checked: a name
//! that answers differently a second time cannot slip past. An IP literal
//! skips the resolver, so it is checked on its own. Redirects are never
//! followed.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs},
    sync::Arc,
};

use reqwest::{
    Url,
    dns::{Addrs, Name, Resolve, Resolving},
};

/// Whether `ip` is on the public internet as far as we can tell.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_v4(v4);
            }
            let s = v6.segments();
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] & 0xffc0) == 0xfec0 // site local, deprecated
                || (s[0] == 0x64 && s[1] == 0xff9b) // NAT64 can reach IPv4 private
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x2002) // 6to4 embeds an IPv4 address
                || s[..6] == [0, 0, 0, 0, 0, 0]) // IPv4-compatible, deprecated
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // carrier-grade NAT
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 198 && (18..20).contains(&b)) // benchmarking
        || a >= 240)
}

/// Checks what can be checked before connecting: the scheme, and an IP
/// literal (which the resolver never sees). The `url` crate has already
/// turned `2130706433` or `0x7f.1` into `127.0.0.1`.
pub fn check_url(u: &Url, allow_private: bool) -> Result<(), String> {
    if !matches!(u.scheme(), "https" | "http") {
        return Err(format!("{} is not http or https", u.scheme()));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("a webhook URL may not carry credentials".into());
    }
    let host = u.host_str().ok_or("the URL has no host")?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let Ok(ip) = bare.parse::<IpAddr>() else {
        // A name: the resolver checks what it resolves to.
        return Ok(());
    };
    if !allow_private && !is_public(ip) {
        return Err(format!("{ip} is not public"));
    }
    Ok(())
}

/// Answers for names, in place of DNS: `None` asks DNS.
pub type Fixed = Arc<dyn Fn(&str) -> Option<Vec<IpAddr>> + Send + Sync>;

/// A resolver that answers only public addresses, unless private ones are
/// allowed.
#[derive(Clone)]
pub struct Guard {
    pub allow_private: bool,
    /// Answers names itself: tests point names at addresses this way.
    pub fixed: Option<Fixed>,
}

impl Resolve for Guard {
    fn resolve(&self, name: Name) -> Resolving {
        let g = self.clone();
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let ips: Vec<IpAddr> = match g.fixed.as_ref().and_then(|f| f(&host)) {
                Some(ips) => ips,
                None => tokio::task::spawn_blocking(move || {
                    (host.as_str(), 0)
                        .to_socket_addrs()
                        .map(|a| a.map(|s| s.ip()).collect::<Vec<_>>())
                })
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)??,
            };
            // Every answer must pass: one bad address in the set is enough
            // for a resolver under someone's control to choose it.
            if !g.allow_private
                && let Some(bad) = ips.iter().find(|ip| !is_public(**ip))
            {
                return Err(
                    format!("{} resolves to {bad}, which is not public", name.as_str()).into(),
                );
            }
            if ips.is_empty() {
                return Err(format!("{} resolves to nothing", name.as_str()).into());
            }
            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table: each must be refused by default.
    const PRIVATE: &[&str] = &[
        "http://127.0.0.1/",
        "http://127.8.9.10/",
        "http://[::1]/",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/",
        "http://10.255.255.255/",
        "http://172.16.0.1/",
        "http://192.168.1.1/",
        "http://100.64.0.1/",
        "http://0.0.0.0/",
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:169.254.169.254]/",
        "http://[::ffff:10.0.0.1]/",
        "http://[::127.0.0.1]/",
        "http://[fe80::1]/",
        "http://[fd00::1]/",
        "http://[64:ff9b::7f00:1]/",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://0177.0.0.1/",
        "http://127.1/",
        "http://017700000001/",
    ];

    #[test]
    fn private_literals_are_refused() {
        for u in PRIVATE {
            let url = Url::parse(u).unwrap();
            assert!(check_url(&url, false).is_err(), "{u} ({url}) passed");
            assert!(
                check_url(&url, true).is_ok(),
                "{u} refused with allow_private"
            );
        }
    }

    #[test]
    fn public_ones_pass() {
        for u in [
            "https://hooks.example.com/x",
            "https://93.184.215.14/",
            "https://[2606:4700::1111]/",
        ] {
            assert!(check_url(&Url::parse(u).unwrap(), false).is_ok(), "{u}");
        }
        for u in [
            "file:///etc/passwd",
            "ftp://example.com/",
            "https://u:p@example.com/",
        ] {
            assert!(check_url(&Url::parse(u).unwrap(), false).is_err(), "{u}");
        }
    }

    #[tokio::test]
    async fn names_are_checked_after_resolving() {
        let fixed: Fixed = Arc::new(|h| {
            Some(match h {
                "loop.test" => vec!["127.0.0.1".parse().unwrap()],
                "mixed.test" => vec![
                    "93.184.215.14".parse().unwrap(),
                    "10.0.0.5".parse().unwrap(),
                ],
                "meta.test" => vec!["::ffff:169.254.169.254".parse().unwrap()],
                _ => vec!["93.184.215.14".parse().unwrap()],
            })
        });
        let g = Guard {
            allow_private: false,
            fixed: Some(fixed),
        };
        for bad in ["loop.test", "mixed.test", "meta.test"] {
            assert!(g.resolve(bad.parse().unwrap()).await.is_err(), "{bad}");
        }
        assert!(g.resolve("ok.test".parse().unwrap()).await.is_ok());
        // `localhost` really resolves to loopback here.
        let real = Guard {
            allow_private: false,
            fixed: None,
        };
        assert!(real.resolve("localhost".parse().unwrap()).await.is_err());
    }
}
