//! `GET /.well-known/stafet`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WellKnown {
    pub url: String,
    /// The server's version.
    pub version: String,
    /// The protocol's version, [`crate::PROTOCOL_VERSION`].
    pub protocol: String,
    #[serde(default)]
    pub login: Vec<LoginMethod>,
}

/// One way to sign in, for `stafet login` to choose from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginMethod {
    /// `oidc`, or another `grant` of `POST /auth/token`.
    pub kind: String,
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    /// The scopes to ask for.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Whether the provider offers the device flow, for machines with no
    /// browser.
    #[serde(default)]
    pub device: bool,
}
