//! Restoring a JSON snapshot export into an empty database (a new cluster).
//!
//! The file is checked first (its trailer's SHA-256 covers every line before it), and every
//! model in it must be the importing code's version, with the same fields: a backup in an
//! older shape is restored by the code that took it, then migrated as usual. The database must
//! be empty. Rows are written with `put`, in transactions well within a command's limit, so
//! the new cluster's log starts afresh, and versions and global indexes are new.
//!
//! Only a backup (`export --backup`) is restored: it has every field, and its blobs beside
//! it, in `<file>.blobs/`. Each blob is uploaded again, so its commitment changes
//! (commitments include a random nonce), and the row is rewritten with the new one. A row
//! naming a blob the backup doesn't hold (in a `Vec` of them, say) stops the import.
//!
//! Serial keys' counters (haplak-db's `Sequence` rows) come last: each becomes the larger of
//! its value in the backup and what writing the rows moved it to (past the largest id), so
//! a backup of rows alone works too, and the next new row never collides.
//!
//! Every node checks references (`#[reference(..)]`) as it applies each transaction, so the
//! models are written in an order in which each names rows already written (see
//! [`crate::core::order`]). A `"set_null"` reference that can't be (to its own model, or round a
//! cycle) is written as none, and filled in once every row is in. A `"restrict"` reference round
//! a cycle can't be, and stops the import unless its row comes in the same transaction.

use crate::core::jsonl::{self, Line};
use crate::core::order::{self, References};
use crate::Error;
use haplak_db::core::store::Snapshot;
use haplak_db::{BlobField, Database, ModelCodec, OnDelete, Shape};
use serde_json::Value as J;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Rows' JSON per transaction, at most (a command may be 1 MiB).
const BATCH_BYTES: usize = 256 * 1024;
const BATCH_ROWS: usize = 500;

/// What an import did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub rows: u64,
    pub transactions: u64,
    /// Blobs uploaded again, with new commitments.
    pub uploaded: u64,
    /// Where the backup came from: the cluster, the slot it reflects, and that slot's time.
    pub from_cluster: String,
    pub from_slot: u64,
    pub from_time: String,
}

struct Pending {
    codec: ModelCodec,
    value: J,
    items: Vec<haplak_consensus::Item>,
}

/// A model's top-level blob fields.
fn blob_fields(codec: &ModelCodec) -> Vec<String> {
    let blob = |s: &Shape| matches!(s, Shape::Blob) || matches!(s, Shape::Option(inner) if **inner == Shape::Blob);
    codec.fields.fields.iter().filter(|f| blob(&f.shape)).map(|f| f.name.clone()).collect()
}

/// Checks the trailer's SHA-256, and returns the header.
fn check(path: &Path) -> Result<jsonl::Header, Error> {
    let mut reader = BufReader::new(std::fs::File::open(path)?);
    let mut hash = Sha256::new();
    let (mut header, mut trailer) = (None, None);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if trailer.is_some() {
            return Err(Error::Refused(format!("{}: lines after the trailer", path.display())));
        }
        match serde_json::from_str::<Line>(&line) {
            Ok(Line::Header(h)) if header.is_none() => header = Some(h),
            Ok(Line::Trailer(t)) => {
                trailer = Some(t);
                continue;
            }
            Ok(_) if header.is_some() => {}
            Ok(_) => return Err(Error::Refused(format!("{}: no header line", path.display()))),
            Err(e) => return Err(Error::Refused(format!("{}: a line isn't part of an export: {e}", path.display()))),
        }
        hash.update(line.as_bytes());
    }
    let header = header.ok_or_else(|| Error::Refused(format!("{}: empty", path.display())))?;
    let trailer = trailer.ok_or_else(|| Error::Refused(format!("{}: no trailer: the export was cut short", path.display())))?;
    let sha: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sha != trailer.sha256 {
        return Err(Error::Refused(format!("{}: damaged (its SHA-256 doesn't match its trailer's)", path.display())));
    }
    if header.kind != jsonl::Kind::Snapshot {
        return Err(Error::Refused(format!("{}: a change export; import needs a snapshot", path.display())));
    }
    Ok(header)
}

pub(crate) fn import(db: &Database, path: &Path) -> Result<Imported, Error> {
    let header = check(path)?;
    if !header.backup {
        return Err(Error::Refused(format!("{}: not a backup (it may leave fields out, and has no blobs): export with --backup to restore", path.display())));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let blobs_dir = path.with_file_name(format!("{name}.blobs"));
    // Every model in the backup, in this code's version and shape.
    for (name, m) in &header.models {
        let codec = db.models().codecs().find(|c| c.name == name).ok_or_else(|| Error::Refused(format!("the backup has {name}, which this code doesn't define")))?;
        if codec.version != m.version || codec.fields.fingerprint().as_deref() != Some(m.fields_hash.as_str()) {
            return Err(Error::Refused(format!(
                "the backup has {name} version {}, and this code version {}: restore it with the code that took it, then migrate",
                m.version, codec.version
            )));
        }
    }
    // Into an empty database only.
    let snap = db.snapshot()?;
    for codec in db.models().codecs() {
        let mut any = false;
        let _ = snap.for_each_row(codec.id, |_, _| {
            any = true;
            Err("stop".into())
        });
        if any {
            return Err(Error::Refused(format!("this database already has {} rows: import only into an empty database (a new cluster)", codec.name)));
        }
    }
    let _ = snap.schema();
    drop(snap);

    // No deadline runs on half of a backup's rows.
    let _held = db.hold_deadlines();
    let mut done = Imported {
        rows: 0,
        transactions: 0,
        uploaded: 0,
        from_cluster: header.cluster.clone(),
        from_slot: header.slot,
        from_time: header.time.clone(),
    };
    // Each model's checked references, as (field, model), and which can be written as none.
    let schema = db.models().schema();
    let mut refs: BTreeMap<String, References> = BTreeMap::new();
    let mut clearable: BTreeSet<(String, String)> = BTreeSet::new();
    for name in header.models.keys() {
        let codec = db.models().codecs().find(|c| c.name == name).expect("checked above");
        let mut list = Vec::new();
        for (index, i) in &schema.models[&codec.id].indexes {
            let Some(r) = i.references else { continue };
            let target = schema.models.get(&r.model).map_or_else(String::new, |d| d.name.clone());
            // A reference nested in a field (a basket's `lines.product`) has no column of its
            // own, but still orders the load; only a top-level one can be written as none.
            let Some(f) = codec.fields.fields.iter().find(|f| f.index.as_deref() == Some(index.as_str())) else {
                list.push((index.clone(), target));
                continue;
            };
            list.push((f.name.clone(), target));
            if r.on_delete == OnDelete::SetNull {
                clearable.insert((name.clone(), f.name.clone()));
            }
        }
        refs.insert(name.clone(), list);
    }
    let (order, deferred) = order::load_order(&refs);

    let mut batch: Vec<Pending> = Vec::new();
    let mut batch_bytes = 0usize;
    // The counters, written after every row (see the module's docs).
    let mut counters: Vec<J> = Vec::new();
    // Rows written with deferred references as none, to write again in full at the end.
    let mut later: Vec<Pending> = Vec::new();
    for model in &order {
        let codec = db.models().codecs().find(|c| c.name == model).cloned().expect("checked above");
        let blanks: Vec<String> = deferred.get(model).into_iter().flatten().filter(|f| clearable.contains(&(model.clone(), (*f).clone()))).cloned().collect();
        let reader = BufReader::new(std::fs::File::open(path)?);
        for line in reader.lines() {
            let line = line?;
            let Ok(Line::Row(row)) = serde_json::from_str::<Line>(&line) else { continue };
            if row.model != *model {
                continue;
            }
            if codec.id == <haplak_db::Sequence as haplak_db::Model>::TABLE_ID {
                counters.push(row.value);
                done.rows += 1;
                continue;
            }
            let mut value = row.value;
            let mut items: Vec<haplak_consensus::Item> = Vec::new();
            let bytes = line.len();
            for field in blob_fields(&codec) {
                let Some(hex) = value.get(&field).and_then(crate::core::columns::commitment) else { continue };
                let file = std::fs::File::open(blobs_dir.join(&hex)).map_err(|e| Error::Refused(format!("{}: blob {hex}: {e}", blobs_dir.display())))?;
                let uploaded = db.upload(file)?;
                uploaded.new_items(&mut items);
                value[&field] = serde_json::to_value(&uploaded).map_err(|e| Error::Refused(e.to_string()))?;
                done.uploaded += 1;
            }
            let restored: BTreeSet<haplak_consensus::Commitment> = items.iter().map(|i| i.c).collect();
            if let Some(c) = codec.commitments(&value)?.into_iter().find(|c| !restored.contains(c)) {
                return Err(Error::Refused(format!("{}: a row names blob {} other than in a top-level field, which import can't restore", codec.name, c.hex())));
            }
            let mut first = value.clone();
            for f in &blanks {
                if first.get(f).is_some_and(|v| !v.is_null()) {
                    first[f.as_str()] = J::Null;
                }
            }
            if first != value {
                later.push(Pending { codec: codec.clone(), value, items: Vec::new() });
            }
            batch.push(Pending { codec: codec.clone(), value: first, items });
            batch_bytes += bytes;
            done.rows += 1;
            if batch.len() >= BATCH_ROWS || batch_bytes >= BATCH_BYTES {
                write(db, &batch)?;
                done.transactions += 1;
                batch.clear();
                batch_bytes = 0;
            }
        }
    }
    if !batch.is_empty() {
        write(db, &batch)?;
        done.transactions += 1;
    }
    // The counters: never below where the rows moved them.
    if !counters.is_empty() {
        db.write(|tx| {
            for c in &counters {
                let held: haplak_db::Sequence = serde_json::from_value(c.clone()).map_err(|e| haplak_db::Error::Decode(format!("Sequence: {e}")))?;
                let now = tx.get::<haplak_db::Sequence, _>(&held.model)?.map_or(0, |s| s.next);
                tx.put(haplak_db::Sequence { next: held.next.max(now), ..held })?;
            }
            Ok(())
        })?;
        done.transactions += 1;
    }
    // The deferred references, filled in.
    let (mut from, mut bytes) = (0, 0usize);
    for (i, p) in later.iter().enumerate() {
        bytes += p.value.to_string().len();
        if i + 1 == later.len() || i + 1 - from >= BATCH_ROWS || bytes >= BATCH_BYTES {
            write(db, &later[from..=i])?;
            done.transactions += 1;
            (from, bytes) = (i + 1, 0);
        }
    }
    Ok(done)
}

fn write(db: &Database, batch: &[Pending]) -> Result<(), Error> {
    db.write(|tx| {
        for p in batch {
            p.codec.put_json(tx, p.value.clone())?;
            for i in &p.items {
                tx.attach_blob(*i)?;
            }
        }
        Ok(())
    })?;
    Ok(())
}
