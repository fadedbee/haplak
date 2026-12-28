//! A message's bytes on the wire: dots stuffed, and ended by a line with only a dot.
//!
//! Servers that disagree about where a message ends can be made to see two messages in
//! one ("SMTP smuggling"). So the end is exactly `CRLF . CRLF`, and a message with a bare
//! CR or LF is refused, whichever way it's sent.

/// Reads a message sent with `DATA`.
#[derive(Debug, Default)]
pub struct DataDecoder {
    state: At,
    /// A bare CR or LF has been seen.
    bare: bool,
}

/// What the last bytes were.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum At {
    /// The start of a line (or of the message).
    #[default]
    LineStart,
    Middle,
    /// A CR.
    Cr,
    /// A dot starting a line, not yet passed on.
    Dot,
    /// Such a dot, then a CR.
    DotCr,
}

impl DataDecoder {
    /// Decodes `input`, adding the message's own bytes to `out`. `Some(n)` once the message
    /// has ended, after `n` bytes of `input`.
    pub fn decode(&mut self, input: &[u8], out: &mut Vec<u8>) -> Option<usize> {
        for (i, &b) in input.iter().enumerate() {
            self.state = match (self.state, b) {
                (At::DotCr, b'\n') => return Some(i + 1),
                (At::DotCr, _) => {
                    // The dot was stuffed, before a bare CR.
                    self.bare = true;
                    out.push(b'\r');
                    self.push(b, out)
                }
                (At::Dot, b'\r') => At::DotCr,
                (At::LineStart, b'.') => At::Dot,
                (At::Cr, b'\n') => {
                    out.push(b);
                    At::LineStart
                }
                (At::Cr, _) => {
                    self.bare = true;
                    self.push(b, out)
                }
                // The dot that started the line was stuffed: only what follows is the message's.
                (At::Dot | At::LineStart | At::Middle, _) => self.push(b, out),
            };
        }
        None
    }

    fn push(&mut self, b: u8, out: &mut Vec<u8>) -> At {
        out.push(b);
        match b {
            b'\r' => At::Cr,
            b'\n' => {
                self.bare = true;
                At::Middle
            }
            _ => At::Middle,
        }
    }

    /// Whether the message has a bare CR or LF.
    pub fn has_bare_newline(&self) -> bool {
        self.bare
    }
}

/// Looks for bare CRs and LFs in a message sent in chunks (`BDAT`).
#[derive(Debug, Default)]
pub struct Newlines {
    cr: bool,
    bare: bool,
}

impl Newlines {
    pub fn look(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if (b == b'\n') != self.cr {
                self.bare = true;
            }
            self.cr = b == b'\r';
        }
    }

    /// Whether the message, if it ended here, has any.
    pub fn bare(&self) -> bool {
        self.bare || self.cr
    }
}

/// Writes a message for `DATA`, in pieces of any size: dots stuffed, every line ended by
/// CRLF (a bare CR or LF becomes one), then the end.
#[derive(Debug, Default)]
pub struct DataEncoder {
    middle: bool,
    cr: bool,
}

impl DataEncoder {
    pub fn encode(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for &b in bytes {
            if self.cr {
                out.push(b'\n');
                self.middle = false;
                self.cr = false;
                if b == b'\n' {
                    continue;
                }
            }
            match b {
                b'\r' => {
                    out.push(b);
                    self.cr = true;
                }
                b'\n' => {
                    out.extend_from_slice(b"\r\n");
                    self.middle = false;
                }
                _ => {
                    if b == b'.' && !self.middle {
                        out.push(b'.');
                    }
                    out.push(b);
                    self.middle = true;
                }
            }
        }
    }

    /// The end, after the last piece.
    pub fn finish(self, out: &mut Vec<u8>) {
        if self.cr {
            out.push(b'\n');
        } else if self.middle {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b".\r\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message and what follows it, decoded whole and byte by byte.
    fn decode(wire: &[u8]) -> Option<(Vec<u8>, Vec<u8>, bool)> {
        let mut whole = (DataDecoder::default(), Vec::new());
        let end = whole.0.decode(wire, &mut whole.1);
        let mut d = DataDecoder::default();
        let mut out = Vec::new();
        let each = (0..wire.len()).find(|&i| d.decode(&wire[i..i + 1], &mut out).is_some());
        assert_eq!(end, each.map(|i| i + 1));
        assert_eq!((&out, d.bare), (&whole.1, whole.0.bare));
        end.map(|n| (out, wire[n..].to_vec(), d.bare))
    }

    #[test]
    fn ends_only_at_crlf_dot_crlf() {
        assert_eq!(decode(b"Hi\r\n.\r\nQUIT\r\n"), Some((b"Hi\r\n".to_vec(), b"QUIT\r\n".to_vec(), false)));
        assert_eq!(decode(b".\r\n"), Some((vec![], vec![], false)), "an empty message");
        assert_eq!(decode(b"..a\r\n...\r\n.b\r\n.\r\n"), Some((b".a\r\n..\r\nb\r\n".to_vec(), vec![], false)));
        // Each way round a smuggled end: not one, and the message is refused.
        for end in [&b"\n.\n"[..], b"\n.\r\n", b"\r.\r", b"\r\n.\n", b"\r\n.\r", b"\r.\r\n", b"\r\r\n.\r\r\n"] {
            let mut wire = b"a".to_vec();
            wire.extend_from_slice(end);
            wire.extend_from_slice(b"MAIL FROM:<b@c.d>\r\n.\r\n");
            let (message, after, bare) = decode(&wire).unwrap();
            assert!(after.is_empty() && bare, "{end:?}");
            assert!(message.windows(4).any(|w| w == b"MAIL"), "{end:?}");
        }
    }

    #[test]
    fn what_is_encoded_decodes_to_itself() {
        for message in [&b""[..], b"a", b"a\r\n", b".\r\n.\r\n", b".", b"a\r\n.\r\nb", b"\r\n\r\n"] {
            for size in 1..4 {
                let (mut e, mut wire) = (DataEncoder::default(), Vec::new());
                message.chunks(size).for_each(|c| e.encode(c, &mut wire));
                e.finish(&mut wire);
                let (back, after, bare) = decode(&wire).unwrap();
                assert!(after.is_empty() && !bare);
                let mut want = message.to_vec();
                if !want.is_empty() && !want.ends_with(b"\r\n") {
                    want.extend_from_slice(b"\r\n");
                }
                assert_eq!(back, want, "{message:?} by {size}");
            }
        }
        // Bare ones are mended, so nothing we send can smuggle either.
        let (mut e, mut wire) = (DataEncoder::default(), Vec::new());
        e.encode(b"a\n.\nb\r.\rc", &mut wire);
        e.finish(&mut wire);
        assert_eq!(wire, b"a\r\n..\r\nb\r\n..\r\nc\r\n.\r\n");
    }

    #[test]
    fn bare_newlines_in_chunks() {
        let bare = |parts: &[&[u8]]| {
            let mut n = Newlines::default();
            parts.iter().for_each(|p| n.look(p));
            n.bare()
        };
        assert!(!bare(&[b"a\r", b"\nb\r\n"]));
        assert!(bare(&[b"a\nb"]) && bare(&[b"a\r", b"b"]) && bare(&[b"a\r"]) && bare(&[b"\n"]) && bare(&[b"\r\r\n"]));
    }
}
