//! Idle baskets: when a basket left alone is emptied, and which node does
//! it.

// ANCHOR: rules
/// How long a basket may be left alone before its products go back on the
/// shelf: half an hour.
pub const IDLE_MS: u64 = 30 * 60 * 1000;

/// How much longer the other nodes wait before emptying a basket that its
/// own node hasn't: ten minutes.
pub const GRACE_MS: u64 = 10 * 60 * 1000;

/// Whether a basket last changed at `changed_ms` is idle at `now_ms`.
pub fn is_idle(changed_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(changed_ms) >= IDLE_MS
}

/// The node that empties a basket when it's idle: chosen from its id, so
/// every node agrees without asking.
pub fn owner(id: &str, nodes: u16) -> u16 {
    // FNV-1a, a small, stable hash.
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    (hash % u64::from(nodes.max(1))) as u16
}

/// Whether node `me` should empty a basket now: its owner once it's idle,
/// any other node once the owner has had its grace.
pub fn is_due(
    id: &str,
    changed_ms: u64,
    now_ms: u64,
    me: u16,
    nodes: u16,
) -> bool {
    let waited = now_ms.saturating_sub(changed_ms);
    if owner(id, nodes) == me {
        waited >= IDLE_MS
    } else {
        waited >= IDLE_MS + GRACE_MS
    }
}
// ANCHOR_END: rules

// ANCHOR: tests
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_goes_first_and_the_others_after_a_grace() {
        let id = "b1";
        let owner = owner(id, 3);
        let other = (owner + 1) % 3;
        assert!(!is_due(id, 0, IDLE_MS - 1, owner, 3));
        assert!(is_due(id, 0, IDLE_MS, owner, 3));
        assert!(!is_due(id, 0, IDLE_MS, other, 3));
        assert!(is_due(id, 0, IDLE_MS + GRACE_MS, other, 3));
    }

    #[test]
    fn owners_spread_over_the_nodes() {
        let mut seen = [0; 3];
        for i in 0..300 {
            seen[owner(&format!("basket-{i}"), 3) as usize] += 1;
        }
        assert!(seen.iter().all(|&n| n > 50), "{seen:?}");
    }
}
// ANCHOR_END: tests
