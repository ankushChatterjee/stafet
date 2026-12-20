//! Signing a person in with the server's identity provider: the code flow
//! with PKCE and a loopback redirect, or the device flow. The ID token
//! carries a nonce from the server, which it checks, and is then exchanged
//! at `/auth/token`.

use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::Deserialize;
use stafet_client::Client;
use stafet_crypto::token::{Token, TokenKind};
use stafet_proto::api::{
    Redacted,
    identity::{TokenRequest, TokenResponse},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::fail::{Doing, Fail, Result};

#[derive(Deserialize)]
struct Discovery {
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    device_authorization_endpoint: Option<String>,
}

#[derive(Deserialize)]
struct Tokens {
    #[serde(default)]
    id_token: Option<Redacted>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct DeviceStart {
    device_code: Redacted,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    #[serde(default = "five")]
    interval: u64,
    expires_in: u64,
}

fn five() -> u64 {
    5
}

/// The provider the server names, then the flow, then the exchange.
pub async fn sign_in(anon: &Client, device: bool, no_browser: bool) -> Result<TokenResponse> {
    let wk = anon
        .meta()
        .well_known()
        .await
        .doing("read the server's login methods")?;
    let Some(m) = wk.login.iter().find(|m| m.kind == "oidc") else {
        return Err(Fail::misuse("this server has no identity provider set up")
            .way("ask an admin for an invite, then stafet login --invite FILE"));
    };
    let (Some(issuer), Some(client_id)) = (&m.issuer, &m.client_id) else {
        return Err(Fail::error(
            "config",
            "the server names no issuer or client",
        ));
    };
    let http = stafet_runner::upstream_client(&[], &[])?;
    let disc_url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let disc: Discovery = get_json(&http, &disc_url).await?;
    let nonce = anon
        .auth()
        .challenge(None)
        .await
        .doing("get a login nonce")?
        .nonce;
    let scopes = if m.scopes.is_empty() {
        "openid email profile".to_owned()
    } else {
        m.scopes.join(" ")
    };
    let id_token = if device {
        let Some(ep) = &disc.device_authorization_endpoint else {
            return Err(Fail::misuse("the identity provider has no device flow")
                .way("stafet login, in a place with a browser"));
        };
        device_flow(&http, ep, &disc.token_endpoint, client_id, &scopes, &nonce).await?
    } else {
        code_flow(&http, &disc, client_id, &scopes, &nonce, no_browser).await?
    };
    anon.auth()
        .token(&TokenRequest::IdToken { id_token })
        .await
        .doing("sign in with the ID token")
}

fn random() -> Result<String> {
    let t = Token::generate(TokenKind::Nonce).map_err(|e| Fail::error("random", e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(stafet_crypto::sha256(t.expose().as_bytes())))
}

/// The S256 challenge for a PKCE verifier.
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(stafet_crypto::sha256(verifier.as_bytes()))
}

async fn code_flow(
    http: &reqwest::Client,
    d: &Discovery,
    client_id: &str,
    scopes: &str,
    nonce: &str,
    no_browser: bool,
) -> Result<Redacted> {
    let verifier = random()?;
    let state = random()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );
    let mut url = Url::parse(&d.authorization_endpoint)
        .map_err(|e| Fail::error("config", format!("authorization endpoint: {e}")))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("scope", scopes)
        .append_pair("state", &state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", &challenge(&verifier))
        .append_pair("code_challenge_method", "S256");
    eprintln!("open this address to sign in:\n\n  {url}\n");
    if !no_browser {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener)
            .arg(url.as_str())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    let code = tokio::select! {
        r = callback(&listener, &state) => r?,
        _ = tokio::time::sleep(Duration::from_secs(300)) => {
            return Err(Fail::error("timed_out", "no answer from the browser in 5 minutes"));
        }
        _ = tokio::signal::ctrl_c() => return Err(Fail::interrupted()),
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.expose()),
        ("redirect_uri", &redirect),
        ("client_id", client_id),
        ("code_verifier", &verifier),
    ];
    let t: Tokens = post_form(http, &d.token_endpoint, &form).await?;
    t.id_token.ok_or_else(|| {
        Fail::error(
            "oidc",
            format!("no ID token: {}", t.error.unwrap_or_default()),
        )
    })
}

/// Waits for the browser to come back with a code and the state sent.
async fn callback(listener: &TcpListener, state: &str) -> Result<Redacted> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await?;
        let head = String::from_utf8_lossy(&buf[..n]);
        let target = head.split_whitespace().nth(1).unwrap_or("/");
        let Some((code, got_state, error)) = parse_callback(target) else {
            let _ = sock
                .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
                .await;
            continue;
        };
        let ok = got_state.as_deref() == Some(state) && code.is_some();
        let page: &[u8] = if ok {
            b"signed in to stafet; you can close this tab\n"
        } else {
            b"sign-in failed; see the terminal\n"
        };
        let _ = sock
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    page.len()
                )
                .as_bytes(),
            )
            .await;
        let _ = sock.write_all(page).await;
        if let Some(e) = error {
            return Err(Fail::error(
                "oidc",
                format!("the identity provider said {e}"),
            ));
        }
        if got_state.as_deref() != Some(state) {
            return Err(Fail::error(
                "oidc",
                "the answer's state is not the one sent",
            ));
        }
        return code.ok_or_else(|| Fail::error("oidc", "the answer has no code"));
    }
}

/// `code`, `state` and `error` from `/callback?…`; `None` for other paths.
pub fn parse_callback(target: &str) -> Option<(Option<Redacted>, Option<String>, Option<String>)> {
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/callback" {
        return None;
    }
    let (mut code, mut state, mut error) = (None, None, None);
    for (k, v) in url.query_pairs() {
        match &*k {
            "code" => code = Some(Redacted::new(v.into_owned())),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }
    Some((code, state, error))
}

async fn device_flow(
    http: &reqwest::Client,
    device_ep: &str,
    token_ep: &str,
    client_id: &str,
    scopes: &str,
    nonce: &str,
) -> Result<Redacted> {
    let form = [
        ("client_id", client_id),
        ("scope", scopes),
        ("nonce", nonce),
    ];
    let s: DeviceStart = post_form(http, device_ep, &form).await?;
    match &s.verification_uri_complete {
        Some(u) => eprintln!("open this address to sign in:\n\n  {u}\n"),
        None => eprintln!(
            "open this address and enter the code:\n\n  {}\n  {}\n",
            s.verification_uri, s.user_code
        ),
    }
    let end = Instant::now() + Duration::from_secs(s.expires_in);
    let mut every = Duration::from_secs(s.interval.max(1));
    loop {
        tokio::select! {
            _ = tokio::time::sleep(every) => {}
            _ = tokio::signal::ctrl_c() => return Err(Fail::interrupted()),
        }
        if Instant::now() > end {
            return Err(Fail::error(
                "timed_out",
                "the code ran out before it was entered",
            ));
        }
        let form = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", s.device_code.expose()),
            ("client_id", client_id),
        ];
        let t: Tokens = post_form(http, token_ep, &form).await?;
        match (t.id_token, t.error.as_deref()) {
            (Some(id), _) => return Ok(id),
            (None, Some("authorization_pending")) => {}
            (None, Some("slow_down")) => every += Duration::from_secs(5),
            (None, e) => {
                return Err(Fail::error(
                    "oidc",
                    format!("the identity provider said {}", e.unwrap_or("nothing")),
                ));
            }
        }
    }
}

async fn get_json<T: serde::de::DeserializeOwned>(http: &reqwest::Client, url: &str) -> Result<T> {
    let r = http
        .get(url)
        .send()
        .await
        .map_err(|e| Fail::error("unreachable", format!("cannot reach {url}: {e}")))?;
    r.json()
        .await
        .map_err(|e| Fail::error("oidc", format!("{url}: {e}")))
}

/// A form post whose answer is JSON, error or not: OAuth answers errors
/// with 400 and a body.
async fn post_form<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    url: &str,
    form: &[(&str, &str)],
) -> Result<T> {
    let body = form_body(form);
    let r = http
        .post(url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| Fail::error("unreachable", format!("cannot reach {url}: {e}")))?;
    r.json()
        .await
        .map_err(|e| Fail::error("oidc", format!("{url}: {e}")))
}

fn form_body(form: &[(&str, &str)]) -> String {
    let mut u = Url::parse("http://x/").expect("a fixed URL");
    u.query_pairs_mut().extend_pairs(form);
    u.query().unwrap_or("").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_the_rfc_example() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn the_callback_is_read() {
        let (code, state, err) = parse_callback("/callback?code=abc&state=s1").unwrap();
        assert_eq!(code.unwrap().expose(), "abc");
        assert_eq!(state.as_deref(), Some("s1"));
        assert!(err.is_none());
        assert!(parse_callback("/favicon.ico").is_none());
        let (_, _, err) = parse_callback("/callback?error=access_denied").unwrap();
        assert_eq!(err.as_deref(), Some("access_denied"));
    }

    #[test]
    fn forms_are_encoded() {
        assert_eq!(form_body(&[("a", "b c"), ("d", "&")]), "a=b+c&d=%26");
    }
}
