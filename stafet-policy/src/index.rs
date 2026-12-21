//! Policies are stored and found by the channel path in their scope.

use stafet_proto::ChannelPath;

/// The key a policy is stored under: its path, or `""` for "everywhere".
pub fn index_key(path: Option<&ChannelPath>) -> String {
    path.map(|p| p.as_str().to_owned()).unwrap_or_default()
}

/// The keys whose policies are in scope for a task in `channel`:
/// everywhere, then each ancestor down to the channel itself. Whole
/// segments, so `payments` is a key for `payments/eu` and not for
/// `payments-eu`.
pub fn keys_in_scope(channel: &ChannelPath) -> Vec<String> {
    std::iter::once(String::new())
        .chain(channel.ancestors_and_self().map(|p| p.as_str().to_owned()))
        .collect()
}
