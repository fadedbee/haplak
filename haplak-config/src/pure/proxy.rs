//! The PROXY protocol, version 2 (HAProxy's): a binary header a proxy sends before a
//! connection's own bytes, saying whose connection it is. haplak-mux sends it to each app's
//! loopback ports, and the app reads it, so both use this one codec.
//!
//! The header is 16 bytes (a 12-byte signature, the version and command, the address
//! family, and the length of what follows), then the addresses, then optional TLVs, which
//! are skipped.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Every version 2 header starts with these 12 bytes.
pub const SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";

/// The fixed part: the signature, version and command, family, and length.
pub const FIXED: usize = 16;

/// The longest header read: generous for addresses and a few TLVs, and small enough that
/// a client can't make the reader hold much.
pub const MAX: usize = 1024;

/// A decoded header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The client's address (the connection's source), or `None` for a `LOCAL` header (the
    /// proxy's own connection, a health check say) or an address family without one.
    pub client: Option<SocketAddr>,
    /// The address the client connected to, likewise.
    pub server: Option<SocketAddr>,
    /// The header's whole length, in bytes: the connection's own bytes start after it.
    pub len: usize,
}

/// What [`decode`] found at the start of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoded {
    /// A whole header.
    Header(Header),
    /// Not enough bytes yet: read until there are this many in all, then decode again.
    Incomplete(usize),
}

/// Why bytes aren't a version 2 header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The signature is wrong: the connection didn't come through a proxy.
    NotProxy,
    /// The signature is right, but the version, command or lengths aren't.
    Malformed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotProxy => write!(f, "no PROXY protocol v2 header"),
            Error::Malformed(why) => write!(f, "a malformed PROXY protocol v2 header: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// The header for a TCP connection from `client` to `server`. Two addresses of different
/// families are both sent as IPv6 (an IPv4 one mapped).
pub fn encode(client: SocketAddr, server: SocketAddr) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    out.push(0x21); // version 2, PROXY
    match (client.ip(), server.ip()) {
        (IpAddr::V4(c), IpAddr::V4(s)) => {
            out.push(0x11); // TCP over IPv4
            out.extend_from_slice(&12u16.to_be_bytes());
            out.extend_from_slice(&c.octets());
            out.extend_from_slice(&s.octets());
        }
        (c, s) => {
            out.push(0x21); // TCP over IPv6
            out.extend_from_slice(&36u16.to_be_bytes());
            out.extend_from_slice(&v6(c).octets());
            out.extend_from_slice(&v6(s).octets());
        }
    }
    out.extend_from_slice(&client.port().to_be_bytes());
    out.extend_from_slice(&server.port().to_be_bytes());
    out
}

/// A `LOCAL` header: a connection the proxy made itself, with no client behind it.
pub fn encode_local() -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    out.extend_from_slice(&[0x20, 0x00, 0, 0]);
    out
}

fn v6(ip: IpAddr) -> Ipv6Addr {
    match ip {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    }
}

/// Decodes the header at the start of `bytes`, which may hold more (the connection's own
/// first bytes) or, so far, less. An address that is an IPv4 one mapped into IPv6 is
/// given as IPv4.
pub fn decode(bytes: &[u8]) -> Result<Decoded, Error> {
    let have = bytes.len().min(SIGNATURE.len());
    if bytes[..have] != SIGNATURE[..have] {
        return Err(Error::NotProxy);
    }
    if bytes.len() < FIXED {
        return Ok(Decoded::Incomplete(FIXED));
    }
    let (version, command) = (bytes[12] >> 4, bytes[12] & 0x0f);
    if version != 2 {
        return Err(Error::Malformed(format!("version {version}")));
    }
    let len = FIXED + u16::from_be_bytes([bytes[14], bytes[15]]) as usize;
    if len > MAX {
        return Err(Error::Malformed(format!("{len} bytes long, more than {MAX}")));
    }
    if bytes.len() < len {
        return Ok(Decoded::Incomplete(len));
    }
    let body = &bytes[FIXED..len];
    let none = Decoded::Header(Header { client: None, server: None, len });
    match command {
        0x0 => return Ok(none), // LOCAL: the addresses, if any, are ignored
        0x1 => {}
        other => return Err(Error::Malformed(format!("command {other}"))),
    }
    let port = |b: &[u8]| u16::from_be_bytes([b[0], b[1]]);
    let unmapped = |ip: Ipv6Addr| ip.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(ip));
    // The family's high nibble; the low one (stream or datagram) doesn't change the layout.
    match bytes[13] >> 4 {
        0x1 => {
            let b = body.get(..12).ok_or_else(|| Error::Malformed("short IPv4 addresses".into()))?;
            let ip = |b: &[u8]| IpAddr::V4(Ipv4Addr::new(b[0], b[1], b[2], b[3]));
            Ok(Decoded::Header(Header { client: Some(SocketAddr::new(ip(&b[0..4]), port(&b[8..10]))), server: Some(SocketAddr::new(ip(&b[4..8]), port(&b[10..12]))), len }))
        }
        0x2 => {
            let b = body.get(..36).ok_or_else(|| Error::Malformed("short IPv6 addresses".into()))?;
            let ip = |b: &[u8]| unmapped(Ipv6Addr::from(<[u8; 16]>::try_from(b).expect("16 bytes")));
            Ok(Decoded::Header(Header { client: Some(SocketAddr::new(ip(&b[0..16]), port(&b[32..34]))), server: Some(SocketAddr::new(ip(&b[16..32]), port(&b[34..36]))), len }))
        }
        // Unspecified, or Unix sockets: no IP addresses to give.
        _ => Ok(none),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn round_trips() {
        for (c, s) in [("192.0.2.7:51000", "127.0.0.1:21472"), ("[2001:db8::7]:51000", "[::1]:21472"), ("192.0.2.7:1", "[::1]:2")] {
            let bytes = encode(addr(c), addr(s));
            let Ok(Decoded::Header(h)) = decode(&bytes) else { panic!("{c} {s}") };
            assert_eq!((h.client, h.server, h.len), (Some(addr(c)), Some(addr(s)), bytes.len()), "{c} {s}");
        }
    }

    #[test]
    fn the_connections_bytes_follow() {
        let mut bytes = encode(addr("192.0.2.7:51000"), addr("127.0.0.1:21472"));
        let len = bytes.len();
        bytes.extend_from_slice(b"GET / HTTP/1.1\r\n");
        let Ok(Decoded::Header(h)) = decode(&bytes) else { panic!() };
        assert_eq!(h.len, len);
        assert_eq!(&bytes[h.len..h.len + 3], b"GET");
    }

    #[test]
    fn says_how_much_more_to_read() {
        let bytes = encode(addr("[2001:db8::7]:51000"), addr("[::1]:21472"));
        assert_eq!(decode(&bytes[..5]), Ok(Decoded::Incomplete(FIXED)));
        assert_eq!(decode(&bytes[..FIXED]), Ok(Decoded::Incomplete(FIXED + 36)));
        assert_eq!(decode(&bytes[..FIXED + 35]), Ok(Decoded::Incomplete(FIXED + 36)));
        assert_eq!(decode(&[]), Ok(Decoded::Incomplete(FIXED)));
    }

    #[test]
    fn refuses_what_isnt_one() {
        assert_eq!(decode(b"GET / HTTP/1.1\r\n"), Err(Error::NotProxy));
        assert_eq!(decode(&[0x16, 0x03, 0x01]), Err(Error::NotProxy), "a TLS ClientHello");
        let mut v1 = encode(addr("192.0.2.7:1"), addr("127.0.0.1:2"));
        v1[12] = 0x11;
        assert!(matches!(decode(&v1), Err(Error::Malformed(_))));
        let mut long = encode(addr("192.0.2.7:1"), addr("127.0.0.1:2"));
        long[14..16].copy_from_slice(&2000u16.to_be_bytes());
        assert!(matches!(decode(&long), Err(Error::Malformed(_))));
        let mut short = encode(addr("192.0.2.7:1"), addr("127.0.0.1:2"));
        short[14..16].copy_from_slice(&4u16.to_be_bytes());
        assert!(matches!(decode(&short), Err(Error::Malformed(_))));
    }

    #[test]
    fn local_and_tlvs() {
        let local = encode_local();
        assert_eq!(decode(&local), Ok(Decoded::Header(Header { client: None, server: None, len: FIXED })));
        // A TLV after the addresses (type, length, value): skipped.
        let mut tlv = encode(addr("192.0.2.7:1"), addr("127.0.0.1:2"));
        tlv.extend_from_slice(&[0x04, 0x00, 0x02, b'h', b'i']);
        tlv[14..16].copy_from_slice(&17u16.to_be_bytes());
        let Ok(Decoded::Header(h)) = decode(&tlv) else { panic!() };
        assert_eq!((h.client, h.len), (Some(addr("192.0.2.7:1")), tlv.len()));
    }

    /// Random bytes, and random damage to real headers, never panic.
    #[test]
    fn never_panics() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20_000 {
            let mut bytes = if next() % 2 == 0 { encode(addr("192.0.2.7:1"), addr("[::1]:2")) } else { SIGNATURE.to_vec() };
            let extra = (next() % 64) as usize;
            bytes.extend((0..extra).map(|_| next() as u8));
            for _ in 0..next() % 4 {
                let i = (next() as usize) % bytes.len();
                bytes[i] = next() as u8;
            }
            bytes.truncate((next() as usize) % (bytes.len() + 1));
            let _ = decode(&bytes);
        }
    }
}
