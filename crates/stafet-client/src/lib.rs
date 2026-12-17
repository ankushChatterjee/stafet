//! Stafet's typed HTTP client.
//!
//! One [`Client`] per server, over `reqwest` with `stafet_crypto`'s strict
//! hybrid TLS. Each route of `docs/02_protocol.md` is one method, grouped by
//! area: `client.tasks().claim(..)`. Reads and writes are retried on
//! connection errors, 429 and 5xx; every write carries an
//! `Idempotency-Key` so repeating it is safe. A [`Credential`] supplies the
//! token; [`Profiles`] keeps stored logins.

pub mod api;
mod client;
pub mod credential;
pub mod env;
mod error;
pub mod follow;
pub mod profile;
mod retry;
mod tls;

#[cfg(feature = "fake")]
pub mod fake;

pub use client::{Client, ClientBuilder};
pub use credential::{
    Credential, KeyCredential, RefreshLogin, StaticToken, WorkloadSource, WorkloadToken,
};
pub use error::{Error, Result};
pub use profile::{Profile, Profiles};
pub use retry::Retry;
pub use stafet_proto as proto;
