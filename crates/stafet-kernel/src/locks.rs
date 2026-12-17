//! Advisory lock keys. A lock is `(namespace, key)`; sorting by that pair
//! puts every agent before every channel, which is the lock order.

/// The kernel's own locks, such as the migration lock.
pub const KERNEL: i32 = 1;
pub const AGENTS: i32 = 2;
pub const CHANNELS: i32 = 3;

pub const MIGRATIONS: i32 = 1;
pub const BOOTSTRAP: i32 = 2;
/// Every change to the tasks' needs graph, so a cycle cannot close
/// through two writes that lock different channels.
pub const TASK_NEEDS: i32 = 3;

/// A stable 32-bit key for a name (FNV-1a). Two names that collide only
/// share a lock, which costs some waiting and never correctness.
pub fn key(name: &str) -> i32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h as i32
}

/// The locks for these agents and channels, in the order they are taken:
/// agents first, then channels, each sorted by key, without repeats.
pub fn ordered<'a>(
    agents: impl IntoIterator<Item = &'a str>,
    channels: impl IntoIterator<Item = &'a str>,
) -> Vec<(i32, i32)> {
    let mut v: Vec<(i32, i32)> = agents
        .into_iter()
        .map(|a| (AGENTS, key(a)))
        .chain(channels.into_iter().map(|c| (CHANNELS, key(c))))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_come_before_channels_and_repeats_go() {
        let v = ordered(["agent:b", "agent:a"], ["web", "ops", "web"]);
        assert_eq!(v.len(), 4);
        assert!(v[..2].iter().all(|l| l.0 == AGENTS));
        assert!(v[2..].iter().all(|l| l.0 == CHANNELS));
        assert!(v.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn key_is_stable() {
        // Copies of different builds must agree on keys.
        assert_eq!(key(""), 0x811c_9dc5_u32 as i32);
        assert_eq!(key("a"), 0xe40c_292c_u32 as i32);
    }
}
