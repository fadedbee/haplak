//! Dumps of a database file ([`crate::core::dump`] has the format): written from a redb
//! read transaction, so the applier carries on meanwhile, and imported into a new file.

use crate::core::dump::{kind_of, Header, Reader, Record, Ty, Writer, DUMP_FORMAT};
use crate::store_redb::{DB_FORMAT, DIGEST, FORMAT_KEY, META, NEXT_INDEX, NEXT_SLOT};
use redb::{
    Database, Durability, MultimapTableDefinition, MultimapTableHandle, ReadTransaction, ReadableDatabase, ReadableMultimapTable, ReadableTable,
    TableDefinition, TableHandle,
};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;

/// What a dump holds, and its full-state hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dumped {
    pub header: Header,
    pub hash: [u8; 32],
    pub bytes: u64,
}

fn storage(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Entries written to a new file per transaction while importing.
const IMPORT_BATCH: usize = 50_000;

macro_rules! dump_plain {
    ($txn:expr, $w:expr, $name:expr, $k:ty, $v:ty, |$kk:ident| $ek:expr, |$vv:ident| $ev:expr) => {{
        let t = $txn.open_table(TableDefinition::<$k, $v>::new($name)).map_err(storage)?;
        for item in t.iter().map_err(storage)? {
            let (k, v) = item.map_err(storage)?;
            let ($kk, $vv) = (k.value(), v.value());
            $w.entry(AsRef::<[u8]>::as_ref(&$ek), AsRef::<[u8]>::as_ref(&$ev))?;
        }
    }};
}

/// Writes a dump of every `haplak_db:` table that `txn` sees to `out`. A table of that
/// prefix this version doesn't know is an error; other tables (an application's own) are
/// left out.
pub fn write_dump_from(txn: &ReadTransaction, out: impl Write) -> io::Result<Dumped> {
    let meta = match txn.open_table(META) {
        Ok(t) => Some(t),
        Err(redb::TableError::TableDoesNotExist(_)) => None,
        Err(e) => return Err(storage(e)),
    };
    let get = |k: &str| -> io::Result<u64> {
        let Some(meta) = &meta else { return Ok(0) };
        Ok(meta.get(k).map_err(storage)?.map(|v| v.value()).unwrap_or(0))
    };
    let (slot, index) = (get(NEXT_SLOT)?, get(NEXT_INDEX)?);
    let digest = match txn.open_table(DIGEST) {
        Ok(t) => t.get("rolling").map_err(storage)?.map(|v| v.value().to_vec()).unwrap_or_default(),
        Err(redb::TableError::TableDoesNotExist(_)) => Vec::new(),
        Err(e) => return Err(storage(e)),
    };
    let digest = digest.iter().map(|b| format!("{b:02x}")).collect();
    let header = Header { format: DUMP_FORMAT, db_format: get(FORMAT_KEY)?, slot, index, digest };
    drop(meta);
    let mut tables: Vec<(String, bool)> = txn.list_tables().map_err(storage)?.map(|h| (h.name().to_string(), false)).collect();
    tables.extend(txn.list_multimap_tables().map_err(storage)?.map(|h| (h.name().to_string(), true)));
    tables.retain(|(n, _)| n.starts_with("haplak_db:"));
    tables.sort();
    let mut w = Writer::new(BufWriter::with_capacity(1 << 20, out), &header)?;
    for (name, multimap) in &tables {
        let kind = kind_of(name).filter(|k| k.multimap == *multimap).ok_or_else(|| io::Error::other(format!("a table this version can't dump: {name}")))?;
        w.table(name, *multimap)?;
        let name = name.as_str();
        match (kind.key, kind.value, kind.multimap) {
            (Ty::Bytes, Ty::Bytes, true) => {
                let t = txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(name)).map_err(storage)?;
                for item in t.iter().map_err(storage)? {
                    let (k, values) = item.map_err(storage)?;
                    for v in values {
                        w.entry(k.value(), v.map_err(storage)?.value())?;
                    }
                }
            }
            (Ty::Bytes, Ty::Bytes, false) => dump_plain!(txn, w, name, &[u8], &[u8], |k| k, |v| v),
            (Ty::Str, Ty::U64, false) => dump_plain!(txn, w, name, &str, u64, |k| k.as_bytes(), |v| v.to_be_bytes()),
            (Ty::Str, Ty::Bytes, false) => dump_plain!(txn, w, name, &str, &[u8], |k| k.as_bytes(), |v| v),
            (Ty::U32, Ty::Bytes, false) => dump_plain!(txn, w, name, u32, &[u8], |k| k.to_be_bytes(), |v| v),
            (Ty::U64, Ty::Str, false) => dump_plain!(txn, w, name, u64, &str, |k| k.to_be_bytes(), |v| v.as_bytes()),
            (Ty::U64, Ty::Bytes, false) => dump_plain!(txn, w, name, u64, &[u8], |k| k.to_be_bytes(), |v| v),
            (Ty::U32Pair, Ty::Bytes, false) => {
                dump_plain!(txn, w, name, (u32, u32), &[u8], |k| [k.0.to_be_bytes(), k.1.to_be_bytes()].concat(), |v| v)
            }
            other => return Err(io::Error::other(format!("{name}: no dump for {other:?}"))),
        }
    }
    let (hash, bytes) = w.finish()?;
    Ok(Dumped { header, hash, bytes })
}

/// Writes a dump of `db` to `out` (from one read transaction: the database may carry on
/// changing meanwhile).
pub fn write_dump(db: &impl ReadableDatabase, out: impl Write) -> io::Result<Dumped> {
    let txn = db.begin_read().map_err(storage)?;
    write_dump_from(&txn, out)
}

/// The full-state hash of `db`: its dump's, without writing the dump anywhere.
pub fn state_hash(db: &impl ReadableDatabase) -> io::Result<Dumped> {
    write_dump(db, io::sink())
}

fn be<const N: usize>(b: &[u8], what: &str) -> io::Result<[u8; N]> {
    b.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("a {what} of {} bytes", b.len())))
}

fn utf8(b: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(b).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a string that is not UTF-8"))
}

/// Writes one table's entries in a transaction of their own.
fn insert_batch(db: &Database, name: &str, multimap: bool, entries: &[(Vec<u8>, Vec<u8>)]) -> io::Result<()> {
    let kind = kind_of(name).filter(|k| k.multimap == multimap).ok_or_else(|| io::Error::other(format!("a table this version doesn't know: {name}")))?;
    let mut txn = db.begin_write().map_err(storage)?;
    txn.set_durability(Durability::None).map_err(storage)?;
    {
        macro_rules! fill {
            ($k:ty, $v:ty, |$kk:ident| $dk:expr, |$vv:ident| $dv:expr) => {{
                let mut t = txn.open_table(TableDefinition::<$k, $v>::new(name)).map_err(storage)?;
                for ($kk, $vv) in entries {
                    t.insert($dk, $dv).map_err(storage)?;
                }
            }};
        }
        match (kind.key, kind.value, kind.multimap) {
            (Ty::Bytes, Ty::Bytes, true) => {
                let mut t = txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(name)).map_err(storage)?;
                for (k, v) in entries {
                    t.insert(k.as_slice(), v.as_slice()).map_err(storage)?;
                }
            }
            (Ty::Bytes, Ty::Bytes, false) => fill!(&[u8], &[u8], |k| k.as_slice(), |v| v.as_slice()),
            (Ty::Str, Ty::U64, false) => fill!(&str, u64, |k| utf8(k)?, |v| u64::from_be_bytes(be(v, "u64")?)),
            (Ty::Str, Ty::Bytes, false) => fill!(&str, &[u8], |k| utf8(k)?, |v| v.as_slice()),
            (Ty::U32, Ty::Bytes, false) => fill!(u32, &[u8], |k| u32::from_be_bytes(be(k, "u32")?), |v| v.as_slice()),
            (Ty::U64, Ty::Str, false) => fill!(u64, &str, |k| u64::from_be_bytes(be(k, "u64")?), |v| utf8(v)?),
            (Ty::U64, Ty::Bytes, false) => fill!(u64, &[u8], |k| u64::from_be_bytes(be(k, "u64")?), |v| v.as_slice()),
            (Ty::U32Pair, Ty::Bytes, false) => {
                fill!((u32, u32), &[u8], |k| {
                    let b: [u8; 8] = be(k, "(u32, u32)")?;
                    (u32::from_be_bytes(b[..4].try_into().expect("4")), u32::from_be_bytes(b[4..].try_into().expect("4")))
                }, |v| v.as_slice())
            }
            other => return Err(io::Error::other(format!("{name}: no import for {other:?}"))),
        }
    }
    txn.commit().map_err(storage)
}

/// Imports the dump at `dump` into a new database file `into` (which must not exist),
/// checking it is of this database format. The file is written in large non-durable
/// transactions, then one durable commit, and is deleted again if the dump turns out to be
/// damaged.
pub fn import_dump(dump: &Path, into: &Path) -> io::Result<Dumped> {
    if into.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} exists", into.display())));
    }
    let mut r = Reader::new(BufReader::with_capacity(1 << 20, File::open(dump)?))?;
    let header = r.header.clone();
    if header.db_format != DB_FORMAT {
        return Err(io::Error::other(format!("the dump is of database format {}, not {DB_FORMAT}", header.db_format)));
    }
    let result = (|| {
        let db = Database::create(into).map_err(storage)?;
        let mut table: Option<(String, bool)> = None;
        let mut batch: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let flush = |table: &Option<(String, bool)>, batch: &mut Vec<(Vec<u8>, Vec<u8>)>| -> io::Result<()> {
            if let Some((name, multimap)) = table {
                insert_batch(&db, name, *multimap, batch)?;
            }
            batch.clear();
            Ok(())
        };
        while let Some(rec) = r.next_record()? {
            match rec {
                Record::Table { name, multimap } => {
                    flush(&table, &mut batch)?;
                    table = Some((name, multimap));
                }
                Record::Entry { key, value } => {
                    if table.is_none() {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "an entry before any table"));
                    }
                    batch.push((key, value));
                    if batch.len() >= IMPORT_BATCH {
                        flush(&table, &mut batch)?;
                    }
                }
            }
        }
        flush(&table, &mut batch)?;
        let hash = r.finish()?;
        // One durable commit makes everything before it durable.
        let mut txn = db.begin_write().map_err(storage)?;
        txn.set_durability(Durability::Immediate).map_err(storage)?;
        txn.set_quick_repair(true);
        txn.commit().map_err(storage)?;
        Ok(hash)
    })();
    match result {
        Ok(hash) => {
            let bytes = std::fs::metadata(dump)?.len();
            Ok(Dumped { header, hash, bytes })
        }
        Err(e) => {
            let _ = std::fs::remove_file(into);
            Err(e)
        }
    }
}
