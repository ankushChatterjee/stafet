//! The route table: every path under `/v1`, in axum's `{param}` form, so
//! the server and the client cannot spell one differently.

pub const PREFIX: &str = "/v1";

pub const WELL_KNOWN: &str = "/.well-known/stafet";
pub const HEALTHZ: &str = "/healthz";
pub const READYZ: &str = "/readyz";

pub const CHANNELS: &str = "/channels";
pub const CHANNEL_MESSAGES: &str = "/channels/{*path}/messages";
pub const CHANNEL_SETTINGS: &str = "/channels/{*path}/settings";
pub const CHANNEL_CLOSE: &str = "/channels/{*path}/close";
pub const CHANNEL_JOIN: &str = "/channels/{*path}/join";
pub const CHANNEL_MEMBERS: &str = "/channels/{*path}/members";
pub const MESSAGE: &str = "/messages/{id}";
pub const MESSAGE_LABELS: &str = "/messages/{id}/labels";
pub const THREAD: &str = "/threads/{id}";
pub const EVENTS: &str = "/events";
pub const EVENTS_STREAM: &str = "/events/stream";

pub const TASKS: &str = "/tasks";
pub const TASKS_BATCH: &str = "/tasks/batch";
pub const TASKS_CLAIM: &str = "/tasks/claim";
pub const TASK: &str = "/tasks/{id}";
/// `/tasks/{id}/{action}`, for each of [`TASK_ACTIONS`].
pub const TASK_ACTION: &str = "/tasks/{id}/{action}";
pub const TASK_ACTIONS: [&str; 14] = [
    "renew", "complete", "fail", "release", "pass", "block", "unblock", "approve", "assign",
    "needs", "preempt", "cancel", "reopen", "amend",
];

pub const ROUTE_TASK: &str = "/route/tasks/{id}";
pub const ROUTE_POST: &str = "/route/posts/{id}";
pub const ROUTE_OFFERS: &str = "/route/tasks/{id}/offers/{revision}";
pub const ROUTE_ITEMS: &str = "/route/items";
pub const ROUTE_BUDGET: &str = "/route/budget";
pub const ROUTE_BUDGET_SETTINGS: &str = "/route/budget/settings";
pub const FEED: &str = "/feeds/{*agent}";
pub const FEED_READ: &str = "/feed-items/{id}/read";

pub const AGENTS: &str = "/agents";
pub const AGENT: &str = "/agents/{*name}";
// Beside `AGENT`, not under it: a name has slashes, so a wildcard cannot
// be followed by a word.
pub const AGENT_VERSIONS: &str = "/agent-versions/{*name}";
pub const AGENT_ROLLBACK: &str = "/agent-rollbacks/{*name}";

pub const GRANTS: &str = "/grants";
pub const CAN: &str = "/can";
pub const TEAMS: &str = "/teams";
pub const TEAM: &str = "/teams/{name}";
pub const TRUST_RULES: &str = "/trust-rules";
pub const TRUST_RULE: &str = "/trust-rules/{name}";

pub const AUTH_TOKEN: &str = "/auth/token";
pub const AUTH_CHALLENGE: &str = "/auth/challenge";
pub const AUTH_REVOKE: &str = "/auth/revoke";
pub const AUTH_WHOAMI: &str = "/auth/whoami";
pub const INVITES: &str = "/invites";
pub const API_KEYS: &str = "/api-keys";
pub const API_KEY: &str = "/api-keys/{id}";
pub const SERVICE_ACCOUNTS: &str = "/service-accounts";
pub const SERVICE_ACCOUNT: &str = "/service-accounts/{name}";
pub const SESSIONS: &str = "/sessions";
pub const SESSION: &str = "/sessions/{id}";

pub const CREDENTIALS: &str = "/credentials";
pub const CREDENTIAL: &str = "/credentials/{name}";
pub const CREDENTIAL_PASSES: &str = "/credentials/passes";
pub const CREDENTIAL_USES: &str = "/credentials/uses";

pub const HOOKS: &str = "/hooks";
pub const HOOK: &str = "/hooks/{name}";
pub const HOOK_DELIVER: &str = "/hooks/{key}/deliver";
pub const SUBSCRIPTIONS: &str = "/subscriptions";
pub const SUBSCRIPTION: &str = "/subscriptions/{name}";
pub const SUBSCRIPTION_KEY: &str = "/subscriptions/{name}/key";
pub const CURSOR: &str = "/cursors/{name}";
pub const FILES: &str = "/files";
pub const FILE: &str = "/files/{id}";

pub const POLICIES: &str = "/policies";
pub const POLICY: &str = "/policies/{id}";
