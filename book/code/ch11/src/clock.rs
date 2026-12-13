//! This node's clock: the one place the shop reads it, so everything else
//! is given the time as data.

// ANCHOR: now
/// The time now, in ms since 1970, by this node's clock.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
// ANCHOR_END: now
