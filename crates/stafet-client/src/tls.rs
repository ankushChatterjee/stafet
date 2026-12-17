//! TLS for talking to a Stafet server: `stafet_crypto`'s strict hybrid
//! settings, over the system's CAs and any the caller adds.

use reqwest::Url;
use rustls::{RootCertStore, pki_types::CertificateDer};

use crate::error::{Error, Result};

pub(crate) fn strict_config(native: bool, extra: &[Vec<u8>]) -> Result<rustls::ClientConfig> {
    let mut roots = RootCertStore::empty();
    if native {
        // A system store with some unreadable entries is still useful.
        let found = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(found.certs);
    }
    for der in extra {
        roots
            .add(CertificateDer::from(der.clone()))
            .map_err(|e| Error::config(format!("a root certificate: {e}")))?;
    }
    stafet_crypto::tls::client_config(roots).map_err(|e| Error::config(format!("TLS: {e}")))
}

/// `localhost`, or an address in 127.0.0.0/8 or `::1`.
pub(crate) fn is_loopback(u: &Url) -> bool {
    let Some(h) = u.host_str() else { return false };
    let bare = h.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}
