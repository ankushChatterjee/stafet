//! Which credential a name means to an agent (`docs/07_secrets.md`). Names
//! belong to accounts, so an agent may be offered several of one name.

/// The one `offered` that a name gives an agent, each with whether the
/// agent's own account owns it. Its own always wins. Of those others
/// share with it, only a single one counts: with two, picking would let
/// whoever shares next decide which account an agent acts as.
pub fn choose<T>(offered: impl IntoIterator<Item = (bool, T)>) -> Option<T> {
    let mut shared = None;
    let mut several = false;
    for (own, c) in offered {
        if own {
            return Some(c);
        }
        several |= shared.is_some();
        shared = Some(c);
    }
    if several { None } else { shared }
}

#[cfg(test)]
mod tests {
    use super::choose;

    #[test]
    fn its_own_wins_and_two_shared_ones_are_none() {
        assert_eq!(choose::<u8>([]), None);
        assert_eq!(choose([(false, 1)]), Some(1));
        assert_eq!(choose([(false, 1), (false, 2)]), None);
        assert_eq!(choose([(false, 1), (false, 2), (true, 3)]), Some(3));
        assert_eq!(choose([(true, 3), (false, 1)]), Some(3));
    }
}
