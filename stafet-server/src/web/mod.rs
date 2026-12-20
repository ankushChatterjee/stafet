//! The web view: one static page, served from the binary. It uses the public
//! API like any other client, so nothing here reads the database.

use axum::{
    Router,
    extract::State,
    http::{HeaderName, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use stafet_kernel::{Ctx, Feature, Migration};

const HTML: &str = include_str!("../../../stafet-web/index.html");
const JS: &str = include_str!("../../../stafet-web/app.js");
const CSS: &str = include_str!("../../../stafet-web/app.css");

pub(crate) struct Web;

impl Feature for Web {
    fn name(&self) -> &'static str {
        "web"
    }

    fn migrations(&self) -> &'static [Migration] {
        &[]
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
    }

    fn root_routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/", get(page))
            .route(
                "/web/app.js",
                get(|| async { asset(JS, "text/javascript") }),
            )
            .route("/web/app.css", get(|| async { asset(CSS, "text/css") }))
    }
}

async fn page(State(ctx): State<Ctx>) -> Response {
    let mut r = asset(HTML, "text/html");
    let issuer = ctx.config().oidc_issuer.as_deref();
    // The page trades its code at the discovered token endpoint, which
    // can be on another origin than the issuer (Google's is).
    let token = match issuer {
        Some(i) => crate::identity::oidc::provider(ctx.config(), i)
            .await
            .ok()
            .and_then(|p| p.token_endpoint),
        None => None,
    };
    let csp = policy(issuer, token.as_deref());
    if let Ok(v) = HeaderValue::from_str(&csp) {
        r.headers_mut()
            .insert(HeaderName::from_static("content-security-policy"), v);
    }
    r
}

/// No inline script or style, nothing from another origin. The one hole is
/// the identity provider, which the page asks for its endpoints when people
/// sign in with it.
fn policy(issuer: Option<&str>, token_endpoint: Option<&str>) -> String {
    let mut connect = "'self'".to_owned();
    let mut origins: Vec<String> = [issuer, token_endpoint]
        .into_iter()
        .flatten()
        .filter_map(origin)
        .collect();
    origins.dedup();
    for o in origins {
        connect.push(' ');
        connect.push_str(&o);
    }
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
         connect-src {connect}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
}

/// `https://host[:port]` of a URL, and nothing that could add a directive.
fn origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'));
    ok.then(|| format!("https://{host}"))
}

fn asset(body: &'static str, content_type: &'static str) -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                format!("{content_type}; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, "no-cache".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (header::REFERRER_POLICY, "no-referrer".to_owned()),
            (header::X_FRAME_OPTIONS, "DENY".to_owned()),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_has_no_inline_and_names_only_the_issuer() {
        let p = policy(Some("https://idp.example.com/realms/x"), None);
        assert!(p.contains("script-src 'self';"));
        assert!(!p.contains("unsafe"));
        assert!(p.contains("connect-src 'self' https://idp.example.com;"));
        assert_eq!(policy(None, None).matches("https:").count(), 0);
        // The token endpoint's origin, and nothing wider.
        let p = policy(
            Some("https://accounts.example.com"),
            Some("https://oauth2.example.net/token?x=1"),
        );
        assert!(
            p.contains(
                "connect-src 'self' https://accounts.example.com https://oauth2.example.net;"
            ),
            "{p}"
        );
        // A hostile setting cannot add a directive.
        assert_eq!(origin("https://a.example;script-src *"), None);
        assert_eq!(origin("http://a.example"), None);
    }
}
