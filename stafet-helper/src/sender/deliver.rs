//! One webhook delivery: the Standard Webhooks body and headers, signed in
//! `stafet-crypto`, to an address the SSRF guard passed, without following
//! redirects. The response body is read up to a cap and ignored.

use std::{sync::Arc, time::Duration};

use futures::StreamExt;
use reqwest::{Url, redirect::Policy};
use serde_json::json;
use stafet_crypto::webhook::{WebhookSecret, sign_standard};
use stafet_proto::Event;

use super::ssrf::{self, Guard};

/// Bytes of a receiver's answer read before the connection is dropped.
const MAX_RESPONSE: usize = 64 * 1024;

pub struct Http {
    client: reqwest::Client,
    allow_private: bool,
}

impl Http {
    pub fn new(
        allow_private: bool,
        timeout: Duration,
        guard: Option<Guard>,
    ) -> Result<Self, String> {
        let guard = guard.unwrap_or(Guard {
            allow_private,
            fixed: None,
        });
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls()?)
            .dns_resolver(Arc::new(guard))
            .redirect(Policy::none())
            .no_proxy()
            .timeout(timeout)
            .user_agent(concat!("stafet-sender/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("the webhook client: {e}"))?;
        Ok(Self {
            client,
            allow_private,
        })
    }

    /// Delivers `ev`; `Err` says why it did not land.
    pub async fn deliver(
        &self,
        url: &str,
        secret: &WebhookSecret,
        ev: &Event,
    ) -> Result<(), String> {
        let u = Url::parse(url).map_err(|e| format!("the URL: {e}"))?;
        ssrf::check_url(&u, self.allow_private)?;
        let body = serde_json::to_vec(&json!({
            "type": ev.kind,
            "timestamp": ev.at,
            "data": ev,
        }))
        .map_err(|e| e.to_string())?;
        let id = ev.id.to_string();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let signature = sign_standard(secret, &id, now, &body);
        let r = self
            .client
            .post(u)
            .header("content-type", "application/json")
            .header("webhook-id", &id)
            .header("webhook-timestamp", now.to_string())
            .header("webhook-signature", signature)
            .body(body)
            .send()
            .await
            .map_err(|e| describe(&e))?;
        let status = r.status();
        // Read a little so the connection can be reused, then stop.
        let mut stream = r.bytes_stream();
        let mut read = 0;
        while let Some(Ok(chunk)) = stream.next().await {
            read += chunk.len();
            if read >= MAX_RESPONSE {
                break;
            }
        }
        if status.is_success() {
            Ok(())
        } else if status.is_redirection() {
            Err(format!(
                "the receiver answered {status}; redirects are not followed"
            ))
        } else {
            Err(format!("the receiver answered {status}"))
        }
    }
}

/// The error and its causes, which say what the guard refused.
fn describe(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cause = c.source();
    }
    s
}

fn tls() -> Result<rustls::ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    stafet_crypto::tls::webhook_client_config(roots).map_err(|e| format!("TLS: {e}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn builds() {
        super::Http::new(false, std::time::Duration::from_secs(1), None).unwrap();
    }
}
