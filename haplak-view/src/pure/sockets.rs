//! How much the pages' sockets may ask of a node.

/// The limits on the sockets of an app's pages ([`crate::Live::socket_limits`]). One that goes
/// past a limit is closed (or, for the last, refused), and its page connects again, waiting
/// longer each time if that keeps happening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketLimits {
    /// The largest message a page may send, in bytes. A form sends all its text at each
    /// `phx-change`, URL-encoded, so this limits that too. Uploads are sent in pieces, whatever
    /// their size.
    pub message_bytes: usize,
    /// How many live views may be joined on one socket. Another is refused.
    pub views: usize,
    /// How many messages may wait for a client that reads them slowly, or not at all.
    pub waiting: usize,
    /// How many sockets one network (an IPv4 address, or an IPv6 /64) may have open on this
    /// node. An office behind one address shares them. Sockets from this machine itself aren't
    /// limited.
    pub per_network: usize,
}

impl Default for SocketLimits {
    fn default() -> SocketLimits {
        SocketLimits { message_bytes: 1 << 20, views: 100, waiting: 256, per_network: 200 }
    }
}
