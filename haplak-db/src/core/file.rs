//! How much of a database file is free. Pure: the sizes come from the caller.

/// A file's length, and the bytes its pages in use take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub file_bytes: u64,
    pub used_bytes: u64,
}

impl Space {
    /// The free share of the file, in whole per cent: worth `haplak-db compact-file` once
    /// it is large (half, say) and the file is too.
    pub fn free_percent(&self) -> u64 {
        if self.file_bytes == 0 {
            return 0;
        }
        self.file_bytes.saturating_sub(self.used_bytes).saturating_mul(100) / self.file_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_share() {
        let mb: u64 = 1 << 20;
        let space = |file: u64, used: u64| Space { file_bytes: file * mb, used_bytes: used * mb };
        assert_eq!(space(100, 30).free_percent(), 70);
        assert_eq!(space(100, 100).free_percent(), 0);
        assert_eq!(Space { file_bytes: 0, used_bytes: 0 }.free_percent(), 0);
        assert_eq!(space(10, 12).free_percent(), 0, "more used than the length (pages at its end) is none free");
    }
}
