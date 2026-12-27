//! Pictures: which kinds the shop takes, told by their first bytes.

// ANCHOR: kind
/// The largest picture the shop takes: 5 MB.
pub const LARGEST: u64 = 5 * 1024 * 1024;

/// A kind of picture the shop takes and serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Webp,
}

impl Kind {
    /// The kind of picture these bytes are, from their first few (their
    /// "magic number"), whatever the file was called; `None` for anything
    /// else, including SVG, which can carry scripts.
    pub fn of(bytes: &[u8]) -> Option<Kind> {
        match bytes {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => {
                Some(Kind::Png)
            }
            [0xff, 0xd8, 0xff, ..] => Some(Kind::Jpeg),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Kind::Webp),
            _ => None,
        }
    }

    /// Its media type, for the `Content-Type` it's served with.
    pub fn media_type(self) -> &'static str {
        match self {
            Kind::Png => "image/png",
            Kind::Jpeg => "image/jpeg",
            Kind::Webp => "image/webp",
        }
    }
}
// ANCHOR_END: kind

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_known_by_their_first_bytes() {
        assert_eq!(Kind::of(b"\x89PNG\r\n\x1a\n...."), Some(Kind::Png));
        assert_eq!(Kind::of(&[0xff, 0xd8, 0xff, 0xe0]), Some(Kind::Jpeg));
        assert_eq!(Kind::of(b"RIFF\0\0\0\0WEBPVP8 "), Some(Kind::Webp));
        assert_eq!(Kind::of(b"<svg xmlns=..."), None);
        assert_eq!(Kind::of(b"hello"), None);
    }
}
