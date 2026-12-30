//! What a read is watched as is enough: over random histories and random reads, whenever a
//! read's answer changes, one of the changes made since is one its watch wants. (A watch may
//! want more than it needs; how near it is, for the reads pages make, is in `stale.rs`.)

mod common;

use common::{random_log, schema, slot_time, Rng, EVENT, ITEM, USER};
use haplak_db::pure::apply::apply_with;
use haplak_db::pure::envelope::End;
use haplak_db::pure::memstore::MemStore;
use haplak_db::pure::store::Snapshot;
use haplak_db::pure::watched::Wants;
use haplak_db::{EntryRange, IndexKey, Key, KeyRange, RawTx, ToKey};

/// A read, chosen by a seed, so that it can be made again.
#[derive(Clone, Copy, Debug)]
struct Reads(u64);

fn range(rng: &mut Rng, keys: u64, wide: bool) -> KeyRange {
    let key = |k: u64| if wide { (k as u32).to_key() } else { (k as u8).to_key() };
    let end = |rng: &mut Rng| (rng.below(2) == 0).then(|| key(rng.below(keys)));
    KeyRange { from: end(rng), to: end(rng) }
}

fn entries(rng: &mut Rng) -> EntryRange {
    let keys = if rng.below(2) == 0 { KeyRange::only(&(rng.below(3) as u8).to_key()) } else { range(rng, 3, false) };
    let at = |rng: &mut Rng| -> Option<(Key, Key)> { (rng.below(4) == 0).then(|| ((rng.below(3) as u8).to_key(), (rng.below(6) as u32).to_key())) };
    let (from, to) = (at(rng), at(rng));
    EntryRange::new(keys, from, to)
}

/// The answers of a few reads, some of which depend on others' answers (a join), and what of
/// the database they are watched as.
fn read<S: Snapshot>(which: Reads, s: &S) -> (String, Wants) {
    let mut rng = Rng(which.0);
    let mut t = RawTx::new(s);
    t.watching();
    let mut out = String::new();
    for _ in 0..1 + rng.below(3) {
        // Sometimes a limit too high to be recorded in the log as the entries seen.
        let limit = [1, 2, 3, 500, usize::MAX][rng.below(5) as usize];
        let tag = |rng: &mut Rng| IndexKey { index: "tag".into(), key: (rng.below(3) as u8).to_key() };
        let line = match rng.below(12) {
            0 => format!("{:?}", t.get(ITEM, &(rng.below(6) as u32).to_key())),
            1 => format!("{:?}", t.count(ITEM, None)),
            2 => format!("{:?}", { let of = tag(&mut rng); t.count(ITEM, Some(&of)) }),
            3 => format!("{:?}", t.sum(ITEM, "n", None)),
            4 => format!("{:?}", { let of = tag(&mut rng); t.sum(ITEM, "n_by_tag", Some(&of)) }),
            5 => format!("{:?}", { let r = range(&mut rng, 6, true); if rng.below(2) == 0 { t.scan_first(ITEM, &r, limit) } else { t.scan_last(ITEM, &r, limit) } }),
            6 => format!("{:?}", { let r = entries(&mut rng); if rng.below(2) == 0 { t.index_scan_first(ITEM, "tag", &r, limit) } else { t.index_scan_last(ITEM, "tag", &r, limit) } }),
            7 => format!("{:?}", { let r = entries(&mut rng); let end = if rng.below(2) == 0 { End::First } else { End::Last }; t.index_ends(ITEM, "tag", &r, end, limit) }),
            8 => format!("{:?}", { let r = range(&mut rng, 3, false); t.groups(ITEM, "tag", &r, limit) }),
            9 => format!("{:?}", { let r = range(&mut rng, 3, false); t.sum_groups(ITEM, "n_by_tag", "tag", &r, limit) }),
            10 => format!("{:?}", { let r = range(&mut rng, 6, true); t.scan_few(ITEM, &r) }),
            // A join: each row found names another, by the number of a tag.
            _ => {
                let found = t.scan_last(ITEM, &KeyRange::all(), limit);
                let others: Vec<_> = found.iter().map(|(_, r)| (t.get(USER, &u32::from(r.indexes[0].key.as_bytes()[0]).to_key()), t.get(EVENT, &1u32.to_key()))).collect();
                format!("{found:?} {others:?}")
            }
        };
        out.push_str(&line);
    }
    (out, t.take_watched())
}

#[test]
fn an_answer_changes_only_with_a_change_its_watch_wants() {
    let (mut changed, mut woken, mut quiet) = (0, 0, 0);
    for seed in 0..60 {
        let (log, _, _) = random_log(seed, 80);
        let mut store = MemStore::with_schema(&schema());
        let mut rng = Rng(seed ^ 0xa5a5);
        let mut open: Vec<(Reads, String, Wants)> = Vec::new();
        for (i, (envelope, _, _)) in log.iter().enumerate() {
            open.extend((0..8).map(|_| {
                let which = Reads(rng.next());
                let (answer, wants) = read(which, &store);
                (which, answer, wants)
            }));
            let mut changes = Vec::new();
            apply_with(&mut store, i as u64, slot_time(i), envelope, Some(&mut changes));
            // Each that is told reads again, as a page does; the others must still be right.
            for (which, answer, wants) in &mut open {
                let told = changes.iter().any(|c| wants.matches(c));
                let (now, wants_now) = read(*which, &store);
                if now != *answer {
                    assert!(told, "seed {seed}, command {i}: {which:?} wasn't told, but\n{answer}\nis now\n{now}\nafter {changes:?}\nwith {wants:?}");
                    changed += 1;
                }
                if told {
                    woken += 1;
                    (*answer, *wants) = (now, wants_now);
                } else {
                    quiet += 1;
                }
            }
        }
    }
    println!("{changed} answers changed, {woken} reads were told, {quiet} weren't");
    assert!(changed > 1_000 && quiet > woken, "{changed} changed, {woken} told, {quiet} not");
}
