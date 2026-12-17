//! Hooks in, subscriptions out, cursors and files.

use serde::{Deserialize, Serialize};

use super::Redacted;
use crate::{ChannelPath, Cursor, EventKind, Id, Labels, Principal, Timestamp};

/// What an inbound hook's delivery becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookMakes {
    Post,
    Task,
}

/// How a sender signs its deliveries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookScheme {
    /// Standard Webhooks: `webhook-id`, `webhook-timestamp`, `webhook-signature`.
    Standard,
    /// `X-Hub-Signature-256`.
    Github,
    /// `X-PagerDuty-Signature`, v1.
    Pagerduty,
    /// The secret itself in `X-Hook-Token` or `Authorization: Bearer`, for
    /// senders that cannot sign.
    Token,
}

/// `PUT /hooks/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutHook {
    pub channel: ChannelPath,
    pub makes: HookMakes,
    #[serde(default, rename = "for")]
    pub assignee: Option<Principal>,
    #[serde(default)]
    pub labels: Labels,
    pub scheme: HookScheme,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hook {
    pub name: Principal,
    pub channel: ChannelPath,
    pub makes: HookMakes,
    #[serde(default, rename = "for")]
    pub assignee: Option<Principal>,
    #[serde(default)]
    pub labels: Labels,
    pub scheme: HookScheme,
    pub updated_at: Timestamp,
}

/// The hook, with its URL key and signing secret. Shown once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookCreated {
    pub hook: Hook,
    pub key: String,
    pub secret: Redacted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hooks {
    pub hooks: Vec<Hook>,
}

/// What a delivery made. `duplicate` when the sender's delivery ID was seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivered {
    pub message: Id,
    pub duplicate: bool,
}

/// `PUT /subscriptions/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutSubscription {
    pub url: String,
    pub kinds: Vec<EventKind>,
    #[serde(default)]
    pub under: Option<ChannelPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub name: String,
    pub url: String,
    pub kinds: Vec<EventKind>,
    pub under: Option<ChannelPath>,
    pub updated_at: Timestamp,
    /// Where in the log it begins: the end of the log when it was made.
    /// The sender starts here, so events between its making and the
    /// sender's first look are not lost. None for one made before this
    /// was kept; the sender then starts where the log ends.
    #[serde(default)]
    pub start: Option<Cursor>,
}

/// The subscription, and its signing secret (`whsec_…`) when it was just
/// made. Shown once; a receiver checks deliveries with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionCreated {
    pub subscription: Subscription,
    #[serde(default)]
    pub secret: Option<Redacted>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscriptions {
    pub subscriptions: Vec<Subscription>,
}

/// `GET /subscriptions/{name}/key`, for `agent:sender`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionKey {
    pub key: Redacted,
}

/// `GET /cursors/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCursor {
    pub cursor: Cursor,
    pub updated_at: Option<Timestamp>,
}

/// `PUT /cursors/{name}`: compare and set. `expect` is what it must be now;
/// `None` for a cursor not saved yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutCursor {
    pub cursor: Cursor,
    #[serde(default)]
    pub expect: Option<Cursor>,
}

/// Most bytes in a file.
pub const MAX_FILE: u64 = 25 * 1024 * 1024;

/// Most bytes in a hook delivery.
pub const MAX_DELIVERY: u64 = 1024 * 1024;

/// `POST /files?channel=&name=`, the body the file itself. The caller must
/// be able to post in `channel`; the file can only be attached there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileUpload {
    pub channel: ChannelPath,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub id: Id,
    pub name: Option<String>,
    pub size: u64,
    pub content_type: Option<String>,
    pub sha256: String,
    pub created_at: Timestamp,
}
