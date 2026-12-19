//! Command lines, from bytes as they arrive.

/// The longest command line, its ending included: RFC 5321 says 512, and extensions'
/// parameters (RFC 4954's `AUTH` above all) add to it.
pub const MAX_LINE: usize = 12_288;

/// Bytes received and not yet used.
#[derive(Debug, Default)]
pub struct Buffer {
    bytes: Vec<u8>,
    /// How many of them, from the start, are used.
    at: usize,
}

/// Why there's no line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineError {
    /// Longer than [`MAX_LINE`]. What came so far is dropped; the rest of the line is too.
    TooLong,
    /// It ends with a bare LF, or has a bare CR within it.
    BadEnding,
}

impl Buffer {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.at > 0 {
            self.bytes.drain(..self.at);
            self.at = 0;
        }
        self.bytes.extend_from_slice(bytes);
    }

    pub fn rest(&self) -> &[u8] {
        &self.bytes[self.at..]
    }

    pub fn is_empty(&self) -> bool {
        self.rest().is_empty()
    }

    /// Marks the first `n` bytes used.
    pub fn used(&mut self, n: usize) {
        self.at = (self.at + n).min(self.bytes.len());
    }

    /// Drops everything: what was sent in plain text before TLS must not be read as if it
    /// came after.
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.at = 0;
    }

    /// The next line, without its CRLF; `None` until it has all come.
    pub fn line(&mut self) -> Option<Result<Vec<u8>, LineError>> {
        let rest = self.rest();
        let Some(end) = rest.iter().position(|&b| b == b'\n') else {
            if rest.len() >= MAX_LINE {
                self.clear();
                return Some(Err(LineError::TooLong));
            }
            return None;
        };
        let line = rest[..end].to_vec();
        self.used(end + 1);
        if end >= MAX_LINE {
            return Some(Err(LineError::TooLong));
        }
        match line.strip_suffix(b"\r") {
            Some(l) if !l.contains(&b'\r') => Some(Ok(l.to_vec())),
            _ => Some(Err(LineError::BadEnding)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_however_the_bytes_arrive() {
        let mut b = Buffer::default();
        for byte in b"EHLO x\r\nNOOP\r\n" {
            b.push(&[*byte]);
        }
        assert_eq!(b.line(), Some(Ok(b"EHLO x".to_vec())));
        assert_eq!(b.line(), Some(Ok(b"NOOP".to_vec())));
        assert_eq!(b.line(), None);
        b.push(b"a\nb\rc\r\n\r\n");
        assert_eq!(b.line(), Some(Err(LineError::BadEnding)));
        assert_eq!(b.line(), Some(Err(LineError::BadEnding)));
        assert_eq!(b.line(), Some(Ok(Vec::new())));
        b.push(&vec![b'x'; MAX_LINE]);
        assert_eq!(b.line(), Some(Err(LineError::TooLong)));
        assert!(b.is_empty());
    }
}
