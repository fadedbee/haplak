//! The dump format: a database's tables as one deterministic file, for
//! snapshots between nodes (haplak-consensus carries it) and for comparing nodes.
//!
//! ```text
//! {"format":1,"db_format":2,"slot":A,"index":I,"digest":"<hex>"}\n
//! table   0x01, kind (0 table, 1 multimap), u32 name length, name
//! entry   0x02, u32 key length, key, u32 value length, value
//! ...     (every `haplak_db:` table, by name; each table's entries in key order,
//!          a multimap's values in order within a key)
//! end     0x03
//! SHA-256 of every byte before it (32 bytes)
//! ```
//!
//! Keys and values are written as redb orders them: strings as UTF-8, `u64`s and `u32`s
//! big-endian, byte strings as they are. Two databases at the same slot write the same
//! bytes, so the trailer **is** the full-state hash: `haplak-db verify` prints it, and two
//! nodes compare databases without sending them. (It names no cluster: snapshots come only
//! from peers whose every frame names the same cluster.)
//!
//! Pure: no files, clocks or threads (the readers and writers are the caller's).

use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

/// The dump format written now; a reader refuses any other.
pub const DUMP_FORMAT: u32 = 1;

const TABLE: u8 = 1;
const ENTRY: u8 = 2;
const END: u8 = 3;

/// A key or value's type, as redb stores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Str,
    U64,
    U32,
    /// `(u32, u32)`.
    U32Pair,
    Bytes,
}

/// A table's types, and whether it is a multimap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    pub key: Ty,
    pub value: Ty,
    pub multimap: bool,
}

/// The types of haplak-db's table `name` (`None`: not one of its tables).
pub fn kind_of(name: &str) -> Option<Kind> {
    let plain = |key, value| Some(Kind { key, value, multimap: false });
    match name {
        "haplak_db:meta" | "haplak_db:table_versions" => plain(Ty::Str, Ty::U64),
        "haplak_db:schema" => plain(Ty::U32, Ty::Bytes),
        "haplak_db:digest" | "haplak_db:outcomes" => plain(Ty::Str, Ty::Bytes),
        "haplak_db:blob_refs" | "haplak_db:row_items" | "haplak_db:sums" => plain(Ty::Bytes, Ty::Bytes),
        "haplak_db:outcome_order" => plain(Ty::U64, Ty::Str),
        "haplak_db:schema_history" => plain(Ty::U32Pair, Ty::Bytes),
        "haplak_db:aborted" => plain(Ty::U64, Ty::Bytes),
        n if n.starts_with("haplak_db:rows:") => plain(Ty::Bytes, Ty::Bytes),
        n if n.starts_with("haplak_db:index:") => Some(Kind { key: Ty::Bytes, value: Ty::Bytes, multimap: true }),
        _ => None,
    }
}

/// The dump's first line.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub format: u32,
    /// The database file's format ([`super::upgrade::DB_FORMAT`]).
    pub db_format: u64,
    /// The next slot to apply (the snapshot is the state after every slot before it).
    pub slot: u64,
    /// The next global index.
    pub index: u64,
    /// The rolling digest after `slot` slots, in hex.
    pub digest: String,
}

/// Writes a dump, hashing as it goes.
pub struct Writer<W: Write> {
    out: W,
    hash: Sha256,
    bytes: u64,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W, header: &Header) -> io::Result<Writer<W>> {
        let mut w = Writer { out, hash: Sha256::new(), bytes: 0 };
        let mut line = serde_json::to_vec(header).map_err(io::Error::other)?;
        line.push(b'\n');
        w.put(&line)?;
        Ok(w)
    }

    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.hash.update(b);
        self.bytes += b.len() as u64;
        self.out.write_all(b)
    }

    fn put_len(&mut self, b: &[u8]) -> io::Result<()> {
        let len = u32::try_from(b.len()).map_err(|_| io::Error::other("a key or value over 4 GiB"))?;
        self.put(&len.to_be_bytes())?;
        self.put(b)
    }

    /// A table begins.
    pub fn table(&mut self, name: &str, multimap: bool) -> io::Result<()> {
        self.put(&[TABLE, multimap as u8])?;
        self.put_len(name.as_bytes())
    }

    /// An entry of the current table.
    pub fn entry(&mut self, key: &[u8], value: &[u8]) -> io::Result<()> {
        self.put(&[ENTRY])?;
        self.put_len(key)?;
        self.put_len(value)
    }

    /// Ends the dump: returns its full-state hash and length.
    pub fn finish(mut self) -> io::Result<([u8; 32], u64)> {
        self.put(&[END])?;
        let hash: [u8; 32] = self.hash.finalize().into();
        self.out.write_all(&hash)?;
        self.out.flush()?;
        Ok((hash, self.bytes + 32))
    }
}

/// One record of a dump being read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Table { name: String, multimap: bool },
    Entry { key: Vec<u8>, value: Vec<u8> },
}

/// Reads a dump, record by record, hashing as it goes; [`Reader::finish`] checks the
/// trailer.
pub struct Reader<R: Read> {
    input: R,
    hash: Sha256,
    pub header: Header,
    ended: bool,
}

fn bad(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

impl<R: Read> Reader<R> {
    pub fn new(mut input: R) -> io::Result<Reader<R>> {
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        loop {
            input.read_exact(&mut b)?;
            line.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
            if line.len() > 64 << 10 {
                return Err(bad("not a haplak-db dump (no header line)"));
            }
        }
        let header: Header = serde_json::from_slice(&line).map_err(|e| bad(format!("not a haplak-db dump: {e}")))?;
        if header.format != DUMP_FORMAT {
            return Err(bad(format!("dump format {} is not {DUMP_FORMAT}", header.format)));
        }
        let mut hash = Sha256::new();
        hash.update(&line);
        Ok(Reader { input, hash, header, ended: false })
    }

    fn take(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut v = vec![0; n];
        self.input.read_exact(&mut v)?;
        self.hash.update(&v);
        Ok(v)
    }

    fn take_len(&mut self) -> io::Result<Vec<u8>> {
        let len = u32::from_be_bytes(self.take(4)?.try_into().expect("4 bytes"));
        self.take(len as usize)
    }

    /// The next record; `None` at the end.
    pub fn next_record(&mut self) -> io::Result<Option<Record>> {
        if self.ended {
            return Ok(None);
        }
        let tag = self.take(1)?[0];
        Ok(Some(match tag {
            TABLE => {
                let multimap = self.take(1)?[0] == 1;
                let name = String::from_utf8(self.take_len()?).map_err(|_| bad("a table name that is not UTF-8"))?;
                Record::Table { name, multimap }
            }
            ENTRY => Record::Entry { key: self.take_len()?, value: self.take_len()? },
            END => {
                self.ended = true;
                return Ok(None);
            }
            t => return Err(bad(format!("an unknown record type {t}"))),
        }))
    }

    /// After the last record: checks the trailer, and that nothing follows; returns the
    /// full-state hash.
    pub fn finish(mut self) -> io::Result<[u8; 32]> {
        if !self.ended {
            return Err(bad("the dump was not read to its end"));
        }
        let got: [u8; 32] = std::mem::take(&mut self.hash).finalize().into();
        let mut trailer = [0u8; 32];
        self.input.read_exact(&mut trailer)?;
        if trailer != got {
            return Err(bad("the dump is damaged: its trailer does not match its contents"));
        }
        if self.input.read(&mut [0u8; 1])? != 0 {
            return Err(bad("bytes follow the dump's trailer"));
        }
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header { format: DUMP_FORMAT, db_format: 2, slot: 7, index: 9, digest: "00".into() }
    }

    fn sample() -> (Vec<u8>, [u8; 32]) {
        let mut out = Vec::new();
        let mut w = Writer::new(&mut out, &header()).unwrap();
        w.table("haplak_db:meta", false).unwrap();
        w.entry(b"next_slot", &7u64.to_be_bytes()).unwrap();
        w.table("haplak_db:index:1:by_name", true).unwrap();
        w.entry(b"ann", b"\x01").unwrap();
        w.entry(b"ann", b"\x02").unwrap();
        let (hash, len) = w.finish().unwrap();
        assert_eq!(len, out.len() as u64);
        (out, hash)
    }

    #[test]
    fn reads_back_what_was_written_and_checks_the_trailer() {
        let (bytes, hash) = sample();
        let mut r = Reader::new(&bytes[..]).unwrap();
        assert_eq!(r.header, header());
        let mut records = Vec::new();
        while let Some(rec) = r.next_record().unwrap() {
            records.push(rec);
        }
        assert_eq!(records.len(), 5);
        assert_eq!(records[2], Record::Table { name: "haplak_db:index:1:by_name".into(), multimap: true });
        assert_eq!(r.finish().unwrap(), hash);
        assert_eq!(&bytes[bytes.len() - 32..], &hash);
        // A changed byte, a cut, or extra bytes are refused.
        let read_all = |b: &[u8]| -> io::Result<[u8; 32]> {
            let mut r = Reader::new(b)?;
            while r.next_record()?.is_some() {}
            r.finish()
        };
        let mut damaged = bytes.clone();
        let at = damaged.len() - 40;
        damaged[at] ^= 1;
        assert!(read_all(&damaged).is_err());
        assert!(read_all(&bytes[..bytes.len() - 1]).is_err());
        assert!(read_all(&[&bytes[..], b"x"].concat()).is_err());
        assert!(Reader::new(&b"{\"format\":9}\n"[..]).is_err());
    }

    #[test]
    fn every_table_has_known_types() {
        assert_eq!(kind_of("haplak_db:rows:65000").map(|k| k.multimap), Some(false));
        assert_eq!(kind_of("haplak_db:index:1:email").map(|k| k.multimap), Some(true));
        assert_eq!(kind_of("haplak_db:schema_history").map(|k| k.key), Some(Ty::U32Pair));
        assert_eq!(kind_of("app:own"), None);
        assert_eq!(kind_of("haplak_db:something_new"), None);
    }
}
