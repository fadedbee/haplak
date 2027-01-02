//! Just enough of DNS to route a query: its question's name, a `REFUSED` answer for a name no
//! app claims (as each app's own DNS answers a name outside its zone), and a `SERVFAIL` one for
//! a name whose app doesn't answer.

use crate::pure::sniff::normalise;

/// A DNS message's fixed header.
const HEADER: usize = 12;

/// The name a query asks about (lower case, no final dot), or `None` if the message has no
/// question or isn't DNS.
pub fn question(msg: &[u8]) -> Option<String> {
    let header = msg.get(..HEADER)?;
    let qdcount = u16::from_be_bytes([header[4], header[5]]);
    if qdcount == 0 || header[2] & 0x80 != 0 {
        return None; // no question, or an answer, not a query
    }
    let (name, _) = name(msg, HEADER)?;
    if name.is_empty() {
        return None; // the root
    }
    normalise(&name)
}

/// The name at `at` (no compression: a question's name has nothing earlier to point at),
/// and where it ends.
fn name(msg: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    loop {
        let len = *msg.get(at)? as usize;
        at += 1;
        if len == 0 {
            return Some((labels.join("."), at));
        }
        if len > 63 {
            return None; // a pointer, or a reserved label type
        }
        labels.push(std::str::from_utf8(msg.get(at..at + len)?).ok()?.to_string());
        at += len;
    }
}

/// The `REFUSED` answer to `query`. `None` if it isn't a query with a question.
pub fn refused(query: &[u8]) -> Option<Vec<u8>> {
    empty(query, 5)
}

/// The `SERVFAIL` answer to `query`, on which a resolver asks another of the zone's servers at
/// once. `None` if it isn't a query with a question.
pub fn failed(query: &[u8]) -> Option<Vec<u8>> {
    empty(query, 2)
}

/// An answer with no records, only the code `rcode`: `query`'s id, opcode, recursion-desired bit
/// and first question.
fn empty(query: &[u8], rcode: u8) -> Option<Vec<u8>> {
    let header = query.get(..HEADER)?;
    if u16::from_be_bytes([header[4], header[5]]) == 0 || header[2] & 0x80 != 0 {
        return None;
    }
    let (_, end) = name(query, HEADER)?;
    let question = query.get(HEADER..end + 4)?; // the name, then its type and class
    let mut out = Vec::with_capacity(HEADER + question.len());
    out.extend_from_slice(&header[..2]); // id
    out.push(0x80 | (header[2] & 0x79)); // a response; the opcode and RD kept
    out.push(rcode);
    out.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(question);
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A query for `name`, type A.
    pub fn query(id: u16, name: &str) -> Vec<u8> {
        let mut q = id.to_be_bytes().to_vec();
        q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.').filter(|l| !l.is_empty()) {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.extend_from_slice(&[0, 0, 1, 0, 1]);
        q
    }

    #[test]
    fn the_question() {
        assert_eq!(question(&query(7, "Node0.Shop.Example.com.")).as_deref(), Some("node0.shop.example.com"));
        assert_eq!(question(&query(7, "_acme-challenge.shop.example.com")).as_deref(), Some("_acme-challenge.shop.example.com"), "as the ACME server asks");
        assert_eq!(question(&query(7, "")), None, "the root");
        assert_eq!(question(&[0; 5]), None);
        let mut answer = query(7, "shop.example.com");
        answer[2] |= 0x80;
        assert_eq!(question(&answer), None);
        let mut pointer = query(7, "shop.example.com");
        pointer[HEADER] = 0xc0;
        assert_eq!(question(&pointer), None);
    }

    #[test]
    fn refused_keeps_the_id_and_question() {
        let q = query(0xbeef, "blog.example.org");
        let r = refused(&q).unwrap();
        assert_eq!(&r[..2], &[0xbe, 0xef]);
        assert_eq!((r[2] & 0x80, r[2] & 0x01, r[3] & 0x0f), (0x80, 0x01, 5));
        assert_eq!(&r[4..12], &[0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&r[12..], &q[12..]);
        assert_eq!(refused(&[1, 2, 3]), None);
    }

    #[test]
    fn failed_differs_only_in_its_code() {
        let q = query(0xbeef, "shop.example.com");
        let (mut f, r) = (failed(&q).unwrap(), refused(&q).unwrap());
        assert_eq!(f[3] & 0x0f, 2);
        f[3] = r[3];
        assert_eq!(f, r);
        assert_eq!(failed(&r), None, "an answer isn't answered");
    }

    #[test]
    fn never_panics() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..30_000 {
            let mut bytes = query(next() as u16, "node1.shop.example.com");
            for _ in 0..next() % 6 {
                let i = (next() as usize) % bytes.len();
                bytes[i] = next() as u8;
            }
            bytes.truncate((next() as usize) % (bytes.len() + 1));
            let _ = (question(&bytes), refused(&bytes), failed(&bytes));
        }
    }
}
