//! Finding the name a connection is for, from its first bytes, without decrypting
//! anything: a TLS ClientHello's server name (SNI), or an HTTP request's `Host`.

/// What the bytes read so far say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sniff {
    /// Not enough yet: read more.
    More,
    /// Done: the name (in lower case, without a final dot), or `None` if there isn't one
    /// (no SNI, no `Host`, or not TLS or HTTP at all).
    Done(Option<String>),
}

/// The most of a ClientHello read (it may span several TLS records).
pub const MAX_HELLO: usize = 16 * 1024;

/// The most of an HTTP request head read.
pub const MAX_HEAD: usize = 8 * 1024;

/// A name as routes hold them: lower case, without a final dot. `None` if it isn't one.
/// Labels may hold `_`, as DNS names may (`_acme-challenge.shop.example.com`, which the
/// ACME server asks about), though host names may not.
pub fn normalise(name: &str) -> Option<String> {
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    (!name.is_empty() && name.len() <= 253 && name.split('.').all(label)).then_some(name)
}

/// The server name in a TLS ClientHello, which may span several handshake records.
pub fn sni(bytes: &[u8]) -> Sniff {
    match bytes.first() {
        None => return Sniff::More,
        Some(0x16) => {}
        Some(_) => return Sniff::Done(None), // not a TLS client's first record
    }
    // The handshake messages, from the records' fragments.
    let mut handshake = Vec::new();
    let mut at = 0;
    while let Some(header) = bytes.get(at..at + 5) {
        if header[0] != 0x16 {
            return Sniff::Done(None); // not a handshake record: not a TLS client's start
        }
        let len = u16::from_be_bytes([header[3], header[4]]) as usize;
        let Some(fragment) = bytes.get(at + 5..at + 5 + len) else {
            // A partial record: what's there of it may already hold the whole hello.
            handshake.extend_from_slice(&bytes[at + 5..]);
            break;
        };
        handshake.extend_from_slice(fragment);
        at += 5 + len;
    }
    let Some(&[kind, a, b, c]) = handshake.get(..4) else { return Sniff::More };
    if kind != 1 {
        return Sniff::Done(None); // not a ClientHello
    }
    let len = u32::from_be_bytes([0, a, b, c]) as usize;
    match handshake.get(4..4 + len) {
        Some(hello) => Sniff::Done(hello_sni(hello)),
        None => Sniff::More,
    }
}

/// The server name in a ClientHello's body.
fn hello_sni(hello: &[u8]) -> Option<String> {
    let mut r = Reader(hello);
    r.skip(2 + 32)?; // version, random
    let n = r.u8()? as usize;
    r.skip(n)?; // session id
    let n = r.u16()? as usize;
    r.skip(n)?; // cipher suites
    let n = r.u8()? as usize;
    r.skip(n)?; // compression methods
    let n = r.u16()? as usize;
    let mut exts = Reader(r.take(n)?);
    while !exts.0.is_empty() {
        let kind = exts.u16()?;
        let n = exts.u16()? as usize;
        let data = exts.take(n)?;
        if kind != 0 {
            continue;
        }
        let mut list = Reader(data);
        let n = list.u16()? as usize;
        let mut list = Reader(list.take(n)?);
        while !list.0.is_empty() {
            let name_type = list.u8()?;
            let n = list.u16()? as usize;
            let name = list.take(n)?;
            if name_type == 0 {
                return normalise(std::str::from_utf8(name).ok()?);
            }
        }
    }
    None
}

/// Reads big-endian fields from the front of a slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = rest;
        Some(head)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
}

/// The `Host` of an HTTP/1 request, from its head (up to the blank line), without its port.
pub fn host(bytes: &[u8]) -> Sniff {
    let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
        // A request line that can't be HTTP's: don't wait for more.
        let line = bytes.split(|b| *b == b'\n').next().unwrap_or(bytes);
        if !line.iter().all(|b| b.is_ascii_graphic() || *b == b' ' || *b == b'\r') {
            return Sniff::Done(None);
        }
        return Sniff::More;
    };
    let Ok(head) = std::str::from_utf8(&bytes[..end]) else { return Sniff::Done(None) };
    let value = head.split("\r\n").skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim().eq_ignore_ascii_case("host").then(|| value.trim())
    });
    let Some(value) = value else { return Sniff::Done(None) };
    // Without its port; an IPv6 address (`[::1]:80`) isn't a name anyway.
    let name = if value.starts_with('[') { return Sniff::Done(None) } else { value.split(':').next().unwrap_or("") };
    Sniff::Done(normalise(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ClientHello for `name` (or none), as one record.
    pub fn hello(name: Option<&str>) -> Vec<u8> {
        let mut exts = Vec::new();
        // An extension before SNI (supported versions), to be skipped.
        exts.extend_from_slice(&[0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04]);
        if let Some(name) = name {
            let n = name.len() as u16;
            exts.extend_from_slice(&[0x00, 0x00]);
            exts.extend_from_slice(&(n + 5).to_be_bytes());
            exts.extend_from_slice(&(n + 3).to_be_bytes());
            exts.push(0);
            exts.extend_from_slice(&n.to_be_bytes());
            exts.extend_from_slice(name.as_bytes());
        }
        let mut body = vec![0x03, 0x03];
        body.extend_from_slice(&[7; 32]);
        body.push(32);
        body.extend_from_slice(&[9; 32]);
        body.extend_from_slice(&[0x00, 0x02, 0x13, 0x01]);
        body.extend_from_slice(&[0x01, 0x00]);
        body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
        body.extend_from_slice(&exts);
        let mut hs = vec![0x01];
        hs.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        hs.extend_from_slice(&body);
        record(&hs)
    }

    fn record(fragment: &[u8]) -> Vec<u8> {
        let mut r = vec![0x16, 0x03, 0x01];
        r.extend_from_slice(&(fragment.len() as u16).to_be_bytes());
        r.extend_from_slice(fragment);
        r
    }

    #[test]
    fn the_server_name() {
        assert_eq!(sni(&hello(Some("Shop.Example.COM"))), Sniff::Done(Some("shop.example.com".into())));
        assert_eq!(sni(&hello(None)), Sniff::Done(None));
    }

    #[test]
    fn a_hello_read_in_pieces() {
        let h = hello(Some("shop.example.com"));
        for cut in [0, 1, 4, 5, 9, 50, h.len() - 1] {
            assert_eq!(sni(&h[..cut]), Sniff::More, "cut at {cut}");
        }
    }

    #[test]
    fn a_hello_over_several_records() {
        let h = hello(Some("shop.example.com"));
        let hs = &h[5..];
        let mut split = record(&hs[..20]);
        split.extend(record(&hs[20..60]));
        assert_eq!(sni(&split), Sniff::More);
        split.extend(record(&hs[60..]));
        assert_eq!(sni(&split), Sniff::Done(Some("shop.example.com".into())));
    }

    #[test]
    fn not_tls() {
        assert_eq!(sni(b"GET / HTTP/1.1\r\n"), Sniff::Done(None));
        assert_eq!(sni(&record(&[0x02, 0, 0, 0])), Sniff::Done(None), "a ServerHello");
        assert_eq!(sni(&hello(Some("not a name!"))), Sniff::Done(None));
    }

    #[test]
    fn the_host() {
        let req = |h: &str| format!("GET / HTTP/1.1\r\nUser-Agent: x\r\n{h}\r\nAccept: */*\r\n\r\nbody");
        assert_eq!(host(req("Host: Shop.Example.com").as_bytes()), Sniff::Done(Some("shop.example.com".into())));
        assert_eq!(host(req("host:shop.example.com:8080").as_bytes()), Sniff::Done(Some("shop.example.com".into())));
        assert_eq!(host(req("HOST: shop.example.com.").as_bytes()), Sniff::Done(Some("shop.example.com".into())));
        assert_eq!(host(req("Host: [::1]:80").as_bytes()), Sniff::Done(None));
        assert_eq!(host(req("X-Other: y").as_bytes()), Sniff::Done(None));
        assert_eq!(host(b"GET / HTTP/1.1\r\nHost: shop.example.com\r\n"), Sniff::More);
        assert_eq!(host(b"GE"), Sniff::More);
        assert_eq!(host(&[0x16, 0x03, 0x01, 0x00]), Sniff::Done(None), "TLS on port 80");
    }

    /// Random bytes, and random damage to real hellos and requests, never panic.
    #[test]
    fn never_panics() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let seeds = [hello(Some("shop.example.com")), b"GET / HTTP/1.1\r\nHost: a.example\r\n\r\n".to_vec(), Vec::new()];
        for _ in 0..30_000 {
            let mut bytes = seeds[(next() % 3) as usize].clone();
            bytes.extend((0..next() % 32).map(|_| next() as u8));
            for _ in 0..next() % 6 {
                if bytes.is_empty() {
                    break;
                }
                let i = (next() as usize) % bytes.len();
                bytes[i] = next() as u8;
            }
            bytes.truncate((next() as usize) % (bytes.len() + 1));
            let _ = (sni(&bytes), host(&bytes));
        }
    }
}
