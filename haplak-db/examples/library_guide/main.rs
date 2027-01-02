//! Every example in haplak-db-users-guide.md, run against a one-node cluster:
//! `cargo run -p haplak-db --example library_guide`. The guide quotes the code between
//! each `ANCHOR:` and `ANCHOR_END:` comment, so change both together.

mod schema;

use haplak_db::console::Console;
use haplak_db::pure::console::parse;
use haplak_db::{
    query, refused, AgreedTime, ClusterTime, Committed, Database, Date, DbConfig, Error, Event, ExternalTime, Freshness, Id, Models, Ref, Tx, ViewEvent,
};
use schema::*;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

type R<T> = Result<T, Error>;

fn node(dir: &std::path::Path, port: u16) -> haplak_consensus::NodeHandle {
    // ANCHOR: node
    let config = haplak_consensus::NodeConfig {
        id: 0,
        peers: vec![haplak_consensus::Peer::new(0, ([127, 0, 0, 1], port).into())],
        data_dir: Some(dir.join("node")),
        quiet: true,
        secret: Some(haplak_consensus::TEST_SECRET.into()),
        ..haplak_consensus::NodeConfig::default()
    };
    haplak_consensus::spawn(config).expect("the node starts")
    // ANCHOR_END: node
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn date(s: &str) -> Date {
    s.parse().unwrap()
}

// ANCHOR: models_v1
fn models_v1() -> R<Models> {
    Models::new()
        .define::<v1::Branch>()?
        .define::<v1::Book>()?
        .define::<Member>()?
        .define::<Item>()?
        .define::<Loan>()?
        .define::<ReadingList>()?
        .define::<ReadingListEntry>()?
        .define::<Fine>()?
        .define::<Review>()?
        .define::<Talk>()?
        .define::<Booking>()
}
// ANCHOR_END: models_v1

// ANCHOR: models
/// Version 1's Branch, as version 2: its town is the first word of its name.
fn town_of(old: v1::Branch) -> Branch {
    let town = old.name.split_whitespace().next().unwrap_or_default().to_string();
    Branch { code: old.code, name: old.name, opened_on: old.opened_on, town }
}

fn models() -> R<Models> {
    let models = Models::new()
        .define::<Branch>()?
        .define::<Book>()?
        .define::<Member>()?
        .define::<Item>()?
        .define::<Loan>()?
        .define::<ReadingList>()?
        .define::<ReadingListEntry>()?
        .define::<Fine>()?
        .define::<Review>()?
        .define::<Talk>()?
        .define::<Booking>()?
        .view::<TalkSeats>()? // for the data console: see section 13
        .view::<Account>()?
        .upgrade::<v1::Branch, Branch>(town_of)? // older rows need a function
        .reads_older::<Book>(); // older rows read as they are
    Ok(models)
}
// ANCHOR_END: models

fn main() -> R<()> {
    let dir = std::env::temp_dir().join(format!("library-guide-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port = free_port();
    // ANCHOR: config
    let config = DbConfig {
        path: dir.join("db.redb"),
        durable_every_ms: 1_000,   // at most this long between durable redb commits
        write_timeout_ms: 10_000,  // then a write's outcome is reported as unknown
        max_retries: 20,           // runs of a write's closure after conflicts
        cache_bytes: 64 << 20,     // redb's page cache
        ..DbConfig::default()      // open_timeout_ms, compact_every_{slots,bytes,minutes}
    };
    // ANCHOR_END: config

    // ---- Version 1: the first release.
    {
        let db = Database::open(node(&dir, port), models_v1()?, config.clone())?;
        db.write(|tx| {
            for (code, name, opened) in [("LDS-C", "Leeds Central", "1884-04-17"), ("LDS-H", "Leeds Headingley", "1906-09-01"), ("YRK-M", "York Minster", "1927-03-12")] {
                tx.insert(v1::Branch { code: code.into(), name: name.into(), opened_on: date(opened) })?;
            }
            for (isbn, title, author, published, pages) in [
                ("978-0-14-000001", "Middlemarch", "George Eliot", "1871-12-01", 880),
                ("978-0-14-000002", "Silas Marner", "George Eliot", "1861-04-02", 240),
                ("978-0-14-000003", "Bleak House", "Charles Dickens", "1853-03-01", 1017),
                ("978-0-19-000004", "Mrs Dalloway", "Virginia Woolf", "1925-05-14", 194),
                ("978-0-19-000005", "To the Lighthouse", "Virginia Woolf", "1927-05-05", 209),
                ("978-0-19-000006", "Orlando", "Virginia Woolf", "1928-10-11", 333),
                ("978-0-00-000007", "Wolf Hall", "Hilary Mantel", "2009-04-30", 653),
            ] {
                tx.insert(v1::Book { isbn: isbn.into(), title: title.into(), author: author.into(), published: date(published), pages })?;
            }
            Ok(())
        })?;
        let node = db.close()?; // the node keeps running
        node.shutdown().map_err(|e| Error::Node(e.to_string()))?;
    }

    // ---- Version 2, and its migration.
    // ANCHOR: migrate
    let db = Database::open(node(&dir, port), models()?, config.clone())?;
    let branches = db.migrate_from::<v1::Branch, Branch>(town_of)?;
    let books = db.migrate::<Book>()?;
    println!("migrated {} branches and {} books", branches.rows, books.rows);
    // ANCHOR_END: migrate
    let db = Arc::new(db);

    seed(&db)?;
    queries(&db)?;
    writes(&db)?;
    freshness(&db)?;
    watches(&db)?;
    deadlines(&db)?;
    blobs_and_async(&db)?;
    looking(&db, &dir.join("library.dump"))?;

    // ANCHOR: shutdown
    db.stop()?; // from any shared handle: deadlines, then the applier; reads still work
    let db = Arc::into_inner(db).expect("the last handle");
    db.shutdown()?; // a last durable commit, then the node stops
    let copy = dir.join("copy.redb");
    haplak_db::dump::import_dump(&dir.join("library.dump"), &copy).map_err(|e| Error::Storage(e.to_string()))?;
    let verified = haplak_db::verify(&[dir.join("db.redb"), copy]).map_err(Error::Storage)?;
    println!("{}", verified.report());
    // ANCHOR_END: shutdown
    std::fs::remove_dir_all(&dir).ok();
    Ok(())
}

/// The library's members, copies, loans and so on.
fn seed(db: &Database) -> R<()> {
    // ANCHOR: seed_members
    let ann = db.write(|tx| {
        let home = Ref::of(&tx.get::<Branch, _>("LDS-C")?.ok_or(refused("no-such-branch"))?);
        tx.insert_serial(|id| Member {
            id,
            email: "ann@example.com".into(),
            name: "Ann Smith".into(),
            card: Some("C-0001".into()),
            home,
            referred_by: None,
            phone: "0113 496 0000".into(),
            password_hash: "argon2id$...".into(),
            joined_at: AgreedTime::on_commit(),
            photo: None,
        })
    })?;
    println!("member {} joined at {:?}, the commit's time {:?}", ann.value.id, ann.value.joined_at, ann.time);
    // ANCHOR_END: seed_members
    let ann = ann.value;
    db.write(|tx| {
        let leeds = Ref::of(&tx.get::<Branch, _>("LDS-H")?.ok_or(refused("no-such-branch"))?);
        let york = Ref::of(&tx.get::<Branch, _>("YRK-M")?.ok_or(refused("no-such-branch"))?);
        let ann_ref = Ref::of(&ann);
        let member = |id, email: &str, name: &str, home: &Ref<Branch>, referred_by: Option<Ref<Member>>| Member {
            id,
            email: email.into(),
            name: name.into(),
            card: None,
            home: home.clone(),
            referred_by,
            phone: String::new(),
            password_hash: String::new(),
            joined_at: AgreedTime::on_commit(),
            photo: None,
        };
        tx.insert_serial(|id| member(id, "Bob@Example.com", "Bob Jones", &leeds, None))?;
        tx.insert_serial(|id| member(id, "cy@example.com", "Cy Patel", &york, Some(ann_ref)))?;
        tx.insert_serial(|id| member(id, "dee@example.com", "Dee Brown", &york, None))?;
        let eve = tx.insert_serial(|id| member(id, "eve@example.com", "Eve Green", &york, None))?;
        // Dee was referred by Eve, who joined after her.
        let mut dee = tx.get::<Member, _>(&4)?.ok_or(refused("no-such-member"))?;
        dee.referred_by = Some(Ref::of(&eve));
        tx.update(dee)?;
        Ok(())
    })?;
    db.write(|tx| {
        let branch = |tx: &mut Tx, code: &str| -> R<Ref<Branch>> { Ok(Ref::of(&tx.get::<Branch, _>(code)?.ok_or(refused("no-such-branch"))?)) };
        let book = |tx: &mut Tx, isbn: &str| -> R<Ref<Book>> { Ok(Ref::of(&tx.get::<Book, _>(isbn)?.ok_or(refused("no-such-book"))?)) };
        for (barcode, isbn, code, shelf) in [
            (1001, "978-0-14-000001", "LDS-C", 12),
            (1002, "978-0-14-000001", "YRK-M", 3),
            (1003, "978-0-14-000002", "LDS-C", 12),
            (1004, "978-0-14-000003", "LDS-C", 14),
            (1005, "978-0-19-000004", "LDS-H", 7),
            (1006, "978-0-19-000006", "LDS-C", 30),
            (1007, "978-0-00-000007", "YRK-M", 2),
        ] {
            let item = Item { barcode, book: book(tx, isbn)?, branch: branch(tx, code)?, shelf };
            tx.insert(item)?;
        }
        Ok(())
    })?;
    // Loans, reading lists, reviews and a paid fine.
    let now = db.now();
    db.write(|tx| {
        let members: Vec<Member> = tx.all()?;
        let (ann, bob, cy) = (Ref::of(&members[0]), Ref::of(&members[1]), Ref::of(&members[2]));
        let item = |tx: &mut Tx, barcode: u64| -> R<Ref<Item>> { Ok(Ref::of(&tx.get::<Item, _>(&barcode)?.ok_or(refused("no-such-item"))?)) };
        let book = |tx: &mut Tx, isbn: &str| -> R<Ref<Book>> { Ok(Ref::of(&tx.get::<Book, _>(isbn)?.ok_or(refused("no-such-book"))?)) };
        let loan = |id, item, member: &Ref<Member>, due_at| Loan { id, item, member: *member, out_at: AgreedTime::on_commit(), due_at, returned_at: None };
        let a = item(tx, 1001)?;
        tx.insert_serial(|id| loan(id, a, &ann, Some(now + Duration::from_secs(14 * 86_400))))?;
        let b = item(tx, 1004)?;
        tx.insert_serial(|id| loan(id, b, &bob, Some(now - Duration::from_secs(3 * 86_400))))?; // overdue
        let c = item(tx, 1007)?;
        tx.insert_serial(|id| loan(id, c, &ann, Some(now + Duration::from_secs(7 * 86_400))))?;
        let (orlando, wolf_hall, bleak, middlemarch) = (book(tx, "978-0-19-000006")?, book(tx, "978-0-00-000007")?, book(tx, "978-0-14-000003")?, book(tx, "978-0-14-000001")?);
        // ANCHOR: seed_lists
        for (owner, name, books) in [
            (ann, "summer", vec![(&orlando, "for the train"), (&wolf_hall, "")]),
            (ann, "someday", vec![(&bleak, "all of it")]),
            (bob, "winter", vec![(&middlemarch, "")]),
        ] {
            let list = tx.insert_serial(|id| ReadingList { id, owner, name: name.into() })?;
            for (book, note) in books {
                tx.insert(ReadingListEntry { list: Ref::of(&list), book: book.clone(), note: note.into() })?;
            }
        }
        // ANCHOR_END: seed_lists
        let first = tx.insert_serial(|id| Review {
            id,
            book: middlemarch.clone(),
            reviewer: *ann.id(),
            reply_to: None,
            stars: 5,
            text: "A whole town seen from every side, and not one character is a caricature. Dorothea and Lydgate stay with you for years afterwards.".into(),
            written_at: AgreedTime::on_commit(),
        })?;
        tx.insert_serial(|id| Review { id, book: middlemarch.clone(), reviewer: *bob.id(), reply_to: Some(Ref::of(&first)), stars: 4, text: "Agreed, though it is long.".into(), written_at: AgreedTime::on_commit() })?;
        tx.insert_serial(|id| Review { id, book: orlando.clone(), reviewer: *cy.id(), reply_to: None, stars: 3, text: "Playful, and odd.".into(), written_at: AgreedTime::on_commit() })?;
        // ANCHOR: seed_fines
        let paid = ExternalTime::from_unix_ms(1_762_300_000_000); // from the card processor
        tx.insert_serial(|id| Fine {
            id,
            member: cy,
            loan: Id::new(99), // a loan since deleted: an Id isn't checked
            pence: 150,
            issued_on: Date::new(2026, 11, 2).expect("a date"),
            paid_at: Some(paid),
            late_ms: 4 * 86_400_000,
        })?;
        tx.insert_serial(|id| Fine { id, member: cy, loan: Id::new(98), pence: 80, issued_on: date("2026-12-01"), paid_at: None, late_ms: 0 })?;
        // ANCHOR_END: seed_fines
        Ok(())
    })?;
    // Two talks, and who has booked.
    db.write(|tx| {
        for (code, title, days, seats) in [("LDS-C", "Middlemarch, read aloud", 5, 12), ("YRK-M", "Who was Orlando?", 9, 8)] {
            let branch = Ref::of(&tx.get::<Branch, _>(code)?.ok_or(refused("no-such-branch"))?);
            tx.insert_serial(|id| Talk { id, branch, title: title.into(), starts_at: (now + Duration::from_secs(days * 86_400)).date().at_hour(19), seats })?;
        }
        Ok(())
    })?;
    for (talk, member, seats) in [(1, 1, 2), (1, 2, 4), (2, 1, 1)] {
        book_seats(db, talk, member, seats)?;
    }
    Ok(())
}

// ANCHOR: book_seats
/// Books `seats` more seats at a talk for a member.
fn book_seats(db: &Database, talk: u64, member: u64, seats: u32) -> R<Committed<()>> {
    db.write(|tx| {
        let talk: Talk = tx.get(&talk)?.ok_or(refused("no-such-talk"))?;
        let member: Member = tx.get(&member)?.ok_or(refused("no-such-member"))?;
        let had = tx.get::<Booking, _>(&(Id::of(&talk), Id::of(&member)))?.map_or(0, |b| b.seats);
        tx.upsert(Booking { talk: Ref::of(&talk), member: Ref::of(&member), seats: had + seats })?;
        Ok(())
    })
}
// ANCHOR_END: book_seats

fn queries(db: &Database) -> R<()> {
    let now = db.now(); // read before the transaction, and passed in
    db.read(Freshness::Local, |tx| {
        // ANCHOR: q_get
        let leeds: Option<Branch> = tx.get("LDS-C")?;
        // ANCHOR_END: q_get
        println!("Q get: {:?}", leeds.map(|b| b.name));

        // ANCHOR: q_get_fields
        let key = (Id::<ReadingList>::new(1), Id::<Book>::new("978-0-19-000006".to_string()));
        let entry: Option<ReadingListEntry> = tx.get(&key)?;
        // ANCHOR_END: q_get_fields
        println!("Q key of two fields: {:?}", entry.map(|e| e.note));

        // ANCHOR: q_get_by
        let typed = "ANN@Example.com";
        let ann: Option<Member> = tx.get_by(MemberIndex::email, &lower(typed))?;
        // ANCHOR_END: q_get_by
        let ann = ann.expect("Ann");
        println!("Q get_by (by = lower): {}", ann.name);

        // ANCHOR: q_get_by_optional
        let holder: Option<Member> = tx.get_by(MemberIndex::card, "C-0001")?;
        // ANCHOR_END: q_get_by_optional
        println!("Q card: {:?}", holder.map(|m| m.name));

        // ANCHOR: q_get_by_fields
        let summer: Option<ReadingList> = tx.get_by(ReadingListIndex::owner_name, &(Ref::of(&ann), "summer".to_string()))?;
        // ANCHOR_END: q_get_by_fields
        let summer = summer.expect("Ann's summer list");
        println!("Q unique over two fields: list {}", summer.id);

        // ANCHOR: q_follow
        let loan: Loan = tx.first()?.expect("a loan");
        let item: Item = tx.follow(&loan.item)?; // an Item, not an Option: it must exist
        let book: Book = tx.follow(&item.book)?;
        // ANCHOR_END: q_follow
        println!("Q follow: loan {} is of {} (shelf {})", loan.id, book.title, item.shelf);

        // ANCHOR: q_follow_id
        let fine: Fine = tx.first()?.expect("a fine");
        let its_loan: Option<Loan> = tx.follow(&fine.loan)?; // an Id may name a row that's gone
        // ANCHOR_END: q_follow_id
        println!("Q follow an Id: {:?}", its_loan.map(|l| l.id));

        // ANCHOR: q_belonging_to
        let middlemarch: Book = tx.get("978-0-14-000001")?.expect("Middlemarch");
        let copies: Vec<Item> = tx.belonging_to(&middlemarch)?; // through Item::book
        let entries: Vec<ReadingListEntry> = tx.belonging_to(&summer)?; // through ReadingListEntry::list
        let on_lists: Vec<ReadingListEntry> = tx.belonging_to(&middlemarch)?; // through ReadingListEntry::book
        // ANCHOR_END: q_belonging_to
        println!("Q belonging_to: {} copies; {} entries; on {} lists", copies.len(), entries.len(), on_lists.len());

        // ANCHOR: q_all
        let branches: Vec<Branch> = tx.all()?;
        // ANCHOR_END: q_all
        println!("Q all: {:?}", branches.iter().map(|b| &b.code).collect::<Vec<_>>());

        // ANCHOR: q_range
        let penguin: Vec<Book> = tx.range("978-0-14-".to_string().."978-0-14.".to_string())?; // '.' follows '-'
        // ANCHOR_END: q_range
        println!("Q range (key prefix): {:?}", penguin.iter().map(|b| &b.title).collect::<Vec<_>>());

        // ANCHOR: q_range_fields
        let from = |talk| (Id::<Talk>::new(talk), Id::<Member>::new(0));
        let first_booked: Vec<Booking> = tx.first_n(from(1)..from(2), 10)?;
        // ANCHOR_END: q_range_fields
        println!("Q range (first field of the key): {:?}", first_booked.iter().map(|b| (*b.member.key(), b.seats)).collect::<Vec<_>>());

        // ANCHOR: q_all_by
        let in_leeds: Vec<Branch> = tx.all_by(BranchIndex::town, "Leeds")?;
        // ANCHOR_END: q_all_by
        println!("Q all_by: {}", in_leeds.len());

        // ANCHOR: q_range_by
        let twenties: Vec<Book> = tx.range_by(BookIndex::published, date("1920-01-01")..date("1930-01-01"))?;
        // ANCHOR_END: q_range_by
        println!("Q range_by dates: {:?}", twenties.iter().map(|b| &b.title).collect::<Vec<_>>());

        // ANCHOR: q_starting
        let woolf: Vec<Book> = tx.range_by(BookIndex::author_published.starting("Virginia Woolf"), ..)?;
        // ANCHOR_END: q_starting
        println!("Q starting: {:?}", woolf.iter().map(|b| &b.title).collect::<Vec<_>>());

        // ANCHOR: q_starting_range
        let late_woolf: Vec<Book> = tx.range_by(BookIndex::author_published.starting("Virginia Woolf"), date("1926-01-01")..)?;
        // ANCHOR_END: q_starting_range
        println!("Q starting + range: {:?}", late_woolf.iter().map(|b| &b.title).collect::<Vec<_>>());

        // ANCHOR: q_page
        let page: Vec<Book> = tx.first_n_by(BookIndex::title, .., 3)?; // by title, ignoring case
        let last = page.last().expect("a full page");
        let next: Vec<Book> = tx.first_n_by(BookIndex::title.after(&lower(&last.title), &last.isbn), .., 3)?;
        // ANCHOR_END: q_page
        println!("Q pages: {:?} then {:?}", page.iter().map(|b| &b.title).collect::<Vec<_>>(), next.iter().map(|b| &b.title).collect::<Vec<_>>());

        // ANCHOR: q_last_n
        let newest: Vec<Member> = tx.last_n(.., 2)?; // serial keys: the newest first
        // ANCHOR_END: q_last_n
        println!("Q last_n: {:?}", newest.iter().map(|m| &m.name).collect::<Vec<_>>());

        // ANCHOR: q_only
        let anns_loans: Vec<Loan> = tx.last_n_by(LoanIndex::member.only(&Ref::of(&ann)), .., 10)?;
        // ANCHOR_END: q_only
        println!("Q only: Ann's loans, newest first: {:?}", anns_loans.iter().map(|l| l.id).collect::<Vec<_>>());

        // ANCHOR: q_before
        let best: Vec<Review> = tx.last_n_by(ReviewIndex::stars, .., 2)?; // most stars first
        let last = best.last().expect("a full page");
        let then: Vec<Review> = tx.last_n_by(ReviewIndex::stars.before(&last.stars, &last.id), .., 2)?;
        // ANCHOR_END: q_before
        println!("Q before: {:?} then {:?}", best.iter().map(|r| r.stars).collect::<Vec<_>>(), then.iter().map(|r| r.stars).collect::<Vec<_>>());

        // ANCHOR: q_first_last
        let oldest_branch: Option<Branch> = tx.first()?; // smallest key
        let latest_loan: Option<Loan> = tx.last()?; // largest key: the newest, for a serial key
        // ANCHOR_END: q_first_last
        println!("Q first/last: {:?} {:?}", oldest_branch.map(|b| b.code), latest_loan.map(|l| l.id));

        // ANCHOR: q_min_max
        let shortest_long: Option<Book> = tx.first_by(BookIndex::long, ..)?; // MIN(pages) of long books
        let newest_book: Option<Book> = tx.last_by(BookIndex::published, ..)?; // MAX(published)
        let oldest: Option<Date> = tx.min_by(BookIndex::published, ..)?; // the key alone: no row is read
        // ANCHOR_END: q_min_max
        println!("Q min/max: {:?} {:?} {oldest:?}", shortest_long.map(|b| b.title), newest_book.map(|b| b.title));

        // ANCHOR: q_count
        let books = tx.count::<Book>()?; // no row is read
        let copies = tx.count_by(ItemIndex::book, &Ref::of(&middlemarch))?; // nor here
        let no_fines = tx.is_empty::<Fine>()?;
        // ANCHOR_END: q_count
        println!("Q count: {books} books, {copies} copies of Middlemarch, no fines: {no_fines}");

        // ANCHOR: q_computed
        let long_reviews: Vec<Review> = tx.range_by(ReviewIndex::text, 20..)?; // 20 words or more
        // ANCHOR_END: q_computed
        println!("Q computed key: {} long reviews", long_reviews.len());

        // ANCHOR: q_overdue
        let overdue: Vec<Loan> = tx.range_by(LoanIndex::due_at, ..now)?;
        // ANCHOR_END: q_overdue
        println!("Q overdue: {:?}", overdue.iter().map(|l| l.id).collect::<Vec<_>>());

        // ANCHOR: q_latest_of
        let anns_latest: Vec<Loan> = tx.last_n_by(LoanIndex::member_out_at.starting(&Ref::of(&ann)), .., 1)?;
        // ANCHOR_END: q_latest_of
        println!("Q latest of: {:?}", anns_latest.iter().map(|l| l.id).collect::<Vec<_>>());

        // ANCHOR: q_intersect
        let central = Ref::of(&tx.get::<Branch, _>("LDS-C")?.expect("Leeds Central"));
        let here: Vec<Item> = tx.all_by(ItemIndex::branch_book.starting(&central), &Ref::of(&middlemarch))?;
        // ANCHOR_END: q_intersect
        println!("Q both fields: {:?}", here.iter().map(|i| i.barcode).collect::<Vec<_>>());

        // ANCHOR: q_join
        let mut out = Vec::new();
        for loan in tx.all_by(LoanIndex::member, &Ref::of(&ann))? {
            let item = tx.follow(&loan.item)?;
            let book = tx.follow(&item.book)?;
            out.push((loan.id, book.title, loan.due_at));
        }
        // ANCHOR_END: q_join
        println!("Q join: {out:?}");

        // ANCHOR: q_or
        let mut victorian: Vec<Book> = tx.range_by(BookIndex::author_published.starting("Charles Dickens"), ..)?;
        victorian.extend(tx.range_by(BookIndex::author_published.starting("George Eliot"), ..)?);
        victorian.sort_by_key(|b| b.published);
        // ANCHOR_END: q_or
        println!("Q or: {:?}", victorian.iter().map(|b| &b.title).collect::<Vec<_>>());

        // ANCHOR: q_filter
        let cy: Member = tx.get(&3)?.expect("Cy");
        let unpaid: Vec<Fine> = tx.all_by(FineIndex::member, &Ref::of(&cy))?.into_iter().filter(|f| f.paid_at.is_none()).collect();
        // ANCHOR_END: q_filter
        println!("Q filter: Cy's unpaid fines: {:?}", unpaid.iter().map(|f| f.id).collect::<Vec<_>>());

        // ANCHOR: q_sum
        let owed = tx.sum_by(FineSum::owed, &Ref::of(&cy))?; // what Cy owes
        let charged = tx.sum(FineSum::pence)?; // every fine there has been
        // ANCHOR_END: q_sum
        println!("Q sum: Cy owes {owed}p; {charged}p charged");
        assert_eq!(owed, unpaid.iter().map(|f| i128::from(f.pence)).sum::<i128>(), "the kept total is the rows'");

        // ANCHOR: q_group
        let by_stars: Vec<(u8, usize)> = tx.count_each(ReviewIndex::stars, .., 10)?; // at most 10 groups
        let one_star = tx.count_by(ReviewIndex::stars, &1)?; // a group nothing is in counts 0
        // ANCHOR_END: q_group
        println!("Q group: {by_stars:?}, {one_star} of one star");

        // ANCHOR: q_sums
        let booked = tx.sum_each(BookingSum::seats_by_talk, .., 10)?;
        // ANCHOR_END: q_sums
        println!("Q sums: {:?}", booked.iter().map(|(talk, seats)| (*talk.key(), *seats)).collect::<Vec<_>>());

        // ANCHOR: q_view
        let talk: TalkSeats = tx.get(&1)?.expect("talk 1");
        let every_talk: Vec<TalkSeats> = tx.range(..)?;
        // ANCHOR_END: q_view
        println!("Q view: {} has {} of {} seats free; {:?}", talk.title, talk.free, talk.seats, every_talk.iter().map(|t| t.free).collect::<Vec<_>>());

        // ANCHOR: q_views
        let soon: Vec<Talk> = tx.first_n_by(TalkIndex::starts_at, now.., 5)?; // the next five talks
        let soon: Vec<TalkSeats> = tx.view_each(soon)?;
        let account: Account = tx.view(cy.clone())?;
        // ANCHOR_END: q_views
        println!("Q views: {:?}; {} owes {}p", soon.iter().map(|t| (&t.title, t.free)).collect::<Vec<_>>(), account.name, account.owed);

        // ANCHOR: q_exists
        let taken = tx.count_by(MemberIndex::email, &lower("BOB@example.com"))? > 0;
        // ANCHOR_END: q_exists
        println!("Q exists: {taken}");

        // ANCHOR: q_distinct
        let authors: BTreeSet<String> = tx.all::<Book>()?.into_iter().map(|b| b.author).collect();
        // ANCHOR_END: q_distinct
        println!("Q distinct: {authors:?}");

        // ANCHOR: q_replies
        let first: Review = tx.first()?.expect("a review");
        let replies: Vec<Review> = tx.belonging_to(&first)?; // through reply_to
        let by_ann: Vec<Review> = tx.all_by(ReviewIndex::reviewer, &Id::of(&ann))?;
        // ANCHOR_END: q_replies
        println!("Q replies: {} replies; Ann wrote {}", replies.len(), by_ann.len());

        // ANCHOR: q_sql
        let victorian_sql: Vec<Book> = tx.select(&query!(
            FROM Book WHERE author IN ("Charles Dickens", "George Eliot") ORDER BY published
        ))?;
        let anns: Vec<(u64, String)> = tx.select(&query!(
            SELECT Loan.id, Book.title FROM Loan JOIN Item JOIN Book WHERE Loan.member = {Ref::of(&ann)}
        ))?;
        let unpaid_sql: Vec<Fine> = tx.select(&query!(FROM Fine WHERE member = {Ref::of(&cy)} AND paid_at IS NULL))?;
        let charged_sql = tx.select_value(&query!(SELECT SUM(pence) FROM Fine))?;
        let by_stars_sql: Vec<(u8, usize)> = tx.select(&query!(SELECT stars, COUNT(*) FROM Review GROUP BY stars))?;
        // ANCHOR_END: q_sql
        assert_eq!(victorian_sql, victorian, "IN reads as the two ranges do");
        assert_eq!(anns, out.iter().map(|(id, title, _)| (*id, title.clone())).collect::<Vec<_>>(), "the join reads as the follows do");
        assert_eq!((&unpaid_sql, charged_sql), (&unpaid, charged));
        assert_eq!(by_stars_sql, by_stars, "the groups that have rows, from the kept counts");
        println!("Q sql: {:?}; {anns:?}; {} unpaid; {charged_sql}p; {by_stars_sql:?}", victorian_sql.iter().map(|b| &b.title).collect::<Vec<_>>(), unpaid_sql.len());

        // ANCHOR: q_sql_view
        let to_book: Vec<(String, u32)> = tx.select(&query!(
            SELECT title, free FROM TalkSeats WHERE starts_at > {now} AND free > 0 ORDER BY starts_at LIMIT 5
        ))?;
        let owes: Option<i64> = tx.select_one(&query!(SELECT owed FROM Account WHERE id = 3))?;
        // ANCHOR_END: q_sql_view
        println!("Q sql view: {to_book:?}; Cy owes {owes:?}");
        Ok(())
    })
}

fn writes(db: &Database) -> R<()> {
    // ANCHOR: w_update
    db.write(|tx| {
        let mut bob: Member = tx.get(&2)?.ok_or(refused("no-such-member"))?;
        bob.card = Some("C-0002".into());
        tx.update(bob)?; // fails with NotFound if the row has gone
        Ok(())
    })?;
    // ANCHOR_END: w_update

    // ANCHOR: w_upsert_put
    let old = db.write(|tx| {
        let winter = Ref::of(&tx.get::<ReadingList, _>(&3)?.ok_or(refused("no-such-list"))?);
        let book = Ref::of(&tx.get::<Book, _>("978-0-14-000001")?.ok_or(refused("no-such-book"))?);
        tx.upsert(ReadingListEntry { list: winter, book, note: "by the fire".into() }) // returns the old row
    })?;
    db.write(|tx| tx.put(Branch { code: "YRK-M".into(), name: "York Minster".into(), opened_on: date("1927-03-12"), town: "York".into() }))?;
    // ANCHOR_END: w_upsert_put
    println!("upsert replaced {:?}", old.value.map(|e| e.note));

    // ANCHOR: w_next_id
    let fine = db.write(|tx| {
        let loan: Loan = tx.get(&2)?.ok_or(refused("no-such-loan"))?;
        let id = tx.next_id::<Fine>()?; // the id, before the row is built
        let fine = Fine { id, member: loan.member, loan: Id::of(&loan), pence: 0, issued_on: date("2026-12-18"), paid_at: None, late_ms: 0 };
        tx.insert(fine.clone())?;
        Ok(fine.id)
    })?;
    // ANCHOR_END: w_next_id
    println!("fine {} recorded", fine.value);

    // ANCHOR: w_refused
    let borrowed = db.write(|tx| {
        let cy: Member = tx.get(&3)?.ok_or(refused("no-such-member"))?;
        if tx.sum_by(FineSum::owed, &Ref::of(&cy))? > 0 {
            return Err(refused("library-fines-unpaid")); // nothing is submitted
        }
        let item = Ref::of(&tx.get::<Item, _>(&1006)?.ok_or(refused("no-such-item"))?);
        tx.insert_serial(|id| Loan { id, item, member: Ref::of(&cy), out_at: AgreedTime::on_commit(), due_at: None, returned_at: None })
    });
    match borrowed {
        Err(e @ Error::Refused(_)) => println!("refused: {e}; for the user: {:?}", e.message()),
        other => println!("borrowed: {:?}", other.map(|c| c.value.id)),
    }
    // ANCHOR_END: w_refused

    // ANCHOR: w_errors
    let twice = db.write(|tx| {
        let copy: Item = tx.get(&1001)?.ok_or(refused("no-such-item"))?;
        tx.insert(copy) // the same barcode again
    });
    assert!(matches!(twice, Err(Error::AlreadyExists { .. })));

    let same_email = db.write(|tx| {
        let ann: Member = tx.get(&1)?.ok_or(refused("no-such-member"))?;
        tx.insert_serial(|id| Member { id, email: "ANN@EXAMPLE.COM".into(), card: None, ..ann.clone() })
    });
    assert!(matches!(same_email, Err(Error::UniqueViolation { .. })), "{same_email:?}");

    let unsaved = Book { isbn: "978-0-00-999999".into(), title: "Not Here".into(), author: "Nobody".into(), published: date("2000-01-01"), pages: 1, subtitle: None };
    let dangling = db.write(|tx| {
        let branch = Ref::of(&tx.get::<Branch, _>("LDS-C")?.ok_or(refused("no-such-branch"))?);
        tx.insert(Item { barcode: 2000, book: Ref::of(&unsaved), branch, shelf: 1 })
    });
    assert!(matches!(dangling, Err(Error::ForeignKeyViolation { .. })), "{dangling:?}");

    let huge = db.write(|tx| tx.put(Book { subtitle: Some("x".repeat(2 << 20)), ..unsaved.clone() }));
    assert!(matches!(huge, Err(Error::TooLarge(_))), "{huge:?}"); // over MAX_COMMAND_BYTES
    // ANCHOR_END: w_errors

    // ANCHOR: w_bound
    // Talk 1 has 6 of its 12 seats free, and Cy wants 7.
    match book_seats(db, 1, 3, 7) {
        Err(e @ Error::BelowSum { .. }) => println!("refused: {e}; for the user: {:?}", e.message()),
        other => println!("booked: {other:?}"),
    }
    // The other way, a room with 5 seats is too small for the 6 booked.
    let smaller = db.write(|tx| {
        let talk: Talk = tx.get(&1)?.ok_or(refused("no-such-talk"))?;
        tx.update(Talk { seats: 5, ..talk })
    });
    assert!(matches!(smaller, Err(Error::BelowSum { .. })), "{smaller:?}");
    // ANCHOR_END: w_bound

    // ANCHOR: w_delete
    // Restrict (a plain Ref): members call this branch home.
    let busy = db.write(|tx| tx.delete::<Branch, _>("LDS-C"));
    assert!(matches!(busy, Err(Error::Referenced { .. })), "{busy:?}");

    // Cascade: Silas Marner's copies go with it.
    let gone = db.write(|tx| tx.delete::<Book, _>("978-0-14-000002"))?;
    println!("deleted {}", gone.value.title);

    // Set to None: Dee was referred by Eve. (Eve's reading lists and bookings would cascade.)
    db.write(|tx| tx.delete::<Member, _>(&5))?;
    let dee: Member = db.read(Freshness::Local, |tx| tx.get(&4))?.expect("Dee");
    assert!(dee.referred_by.is_none());

    // Cascade through a row's own table: deleting a review deletes its replies.
    db.write(|tx| tx.delete::<Review, _>(&1))?;
    // ANCHOR_END: w_delete
    let (silas_copies, reviews) = db.read(Freshness::Local, |tx| Ok((tx.get::<Item, _>(&1003)?, tx.count::<Review>()?)))?;
    println!("Silas Marner's copy: {silas_copies:?}; reviews left: {reviews}");
    Ok(())
}

fn freshness(db: &Database) -> R<()> {
    // ANCHOR: freshness
    let done: Committed<()> = db.write(|tx| {
        let mut ann: Member = tx.get(&1)?.ok_or(refused("no-such-member"))?;
        ann.name = "Ann Smith-Jones".into();
        tx.update(ann).map(|_| ())
    })?;
    // On any node: wait until this node has applied that write, then read.
    let name = db.read(Freshness::AtLeast(done.slot), |tx| Ok(tx.get::<Member, _>(&1)?.map(|m| m.name)))?;
    // Every write acknowledged anywhere before the read began (one round trip to a quorum).
    let members = db.read(Freshness::Latest, |tx| tx.count::<Member>())?;
    // Whatever this node has: never waits.
    let books = db.read(Freshness::Local, |tx| tx.count::<Book>())?;
    // ANCHOR_END: freshness
    println!("freshness: {name:?}, {members} members, {books} books, slot {} index {:?} time {:?}", done.slot, done.index, done.time);
    // ANCHOR: times
    let now: ClusterTime = db.now();
    let today: Date = now.date();
    let opening = today.next().at_hour(9); // 09:00 UTC tomorrow
    let in_a_week = now + Duration::from_secs(7 * 86_400);
    let paid = ExternalTime::from_unix_ms(1_762_300_000_000).as_cluster_time(); // to compare
    let started = haplak_db::LocalTime::now(); // this machine's clock: never stored
    let _ = db.read(Freshness::Local, |tx| tx.count::<Loan>())?;
    println!("{today} opens {opening:?}; a week: {in_a_week:?}; paid {:?} ago; read took {:?}", now.since(paid), haplak_db::LocalTime::now().since(started));
    // ANCHOR_END: times
    db.catch_up(Freshness::Latest)?;
    db.wait_applied(db.applied().0, Duration::from_secs(1))?;
    println!("applied {:?}, last committed {}, stopped {:?}", db.applied(), db.last_committed(), db.stopped());
    Ok(())
}

fn watches(db: &Database) -> R<()> {
    // ANCHOR: watch
    let mut every_loan = db.watch::<Loan>(..)?; // make the watch before reading
    let ann = Ref::of(&db.read(Freshness::Local, |tx| tx.get::<Member, _>(&1))?.expect("Ann"));
    let mut anns = db.watch_by(LoanIndex::member.only(&ann), ..)?;
    db.write(|tx| {
        let item = Ref::of(&tx.get::<Item, _>(&1005)?.ok_or(refused("no-such-item"))?);
        tx.insert_serial(|id| Loan { id, item, member: ann, out_at: AgreedTime::on_commit(), due_at: None, returned_at: None })
    })?;
    match every_loan.blocking_next() {
        Some(Ok(Event::Inserted { slot, new })) => println!("loan {} made in slot {slot}", new.id),
        Some(Ok(Event::Lagged)) => println!("missed some: read afresh, and watch again"),
        other => println!("{other:?}"),
    }
    let mine = anns.try_next(); // without waiting
    // ANCHOR_END: watch
    println!("Ann's watch: {:?}", mine.map(|e| e.map(|e| e.slot())));

    // ANCHOR: watch_view
    let mut seats = db.watch::<TalkSeats>(1..=1)?; // talk 1's row, and its total
    let mut bookings = db.watch_belonging_to::<Booking>(&Id::<Talk>::new(1))?; // its bookings' rows
    book_seats(db, 1, 3, 2)?;
    match seats.blocking_next() {
        Some(Ok(ViewEvent::Changed { .. })) => {
            let talk: TalkSeats = db.read(Freshness::Local, |tx| tx.get(&1))?.expect("talk 1");
            println!("{} seats free", talk.free);
        }
        Some(Ok(ViewEvent::Lagged)) => println!("missed some: read afresh, and watch again"),
        other => println!("{other:?}"),
    }
    if let Some(Ok(Event::Inserted { new, .. })) = bookings.blocking_next() {
        println!("member {} booked {}", new.member.key(), new.seats);
    }
    // ANCHOR_END: watch_view
    Ok(())
}

fn deadlines(db: &Arc<Database>) -> R<()> {
    // ANCHOR: deadline
    db.on_deadline(LoanIndex::due_at, |tx, loan: Loan, now| {
        let late = now.since(loan.due_at.expect("due"));
        let days = late.as_secs() / 86_400;
        tx.insert_serial(|id| Fine { id, member: loan.member, loan: Id::of(&loan), pence: 20 * days as i64, issued_on: now.date(), paid_at: None, late_ms: late.as_millis() as u64 })?;
        tx.update(Loan { due_at: None, ..loan })?; // or it would run for ever
        Ok(())
    })?;
    // ANCHOR_END: deadline
    for _ in 0..100 {
        if db.read(Freshness::Local, |tx| tx.count::<Fine>())? >= 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let fines: Vec<Fine> = db.read(Freshness::Local, |tx| tx.all())?;
    println!("fines: {:?}", fines.iter().map(|f| (f.id, f.pence)).collect::<Vec<_>>());
    // ANCHOR: deadline_ops
    println!("failing: {:?}", db.failing_deadlines());
    let held = db.hold_deadlines(); // none run until it's dropped: for an import in batches
    drop(held);
    // ANCHOR_END: deadline_ops
    Ok(())
}

fn blobs_and_async(db: &Arc<Database>) -> R<()> {
    // ANCHOR: blob
    let photo = db.upload(&b"\x89PNG...a small picture"[..])?; // a quorum holds it on return
    db.write(|tx| {
        let ann: Member = tx.get(&1)?.ok_or(refused("no-such-member"))?;
        tx.update(Member { photo: Some(photo.clone()), ..ann }).map(|_| ())
    })?;
    let (len, mut file) = db.open_blob(&photo)?; // to stream
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| Error::Storage(e.to_string()))?;
    // ANCHOR_END: blob
    println!("photo: {len} bytes, {} read", bytes.len());

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        // ANCHOR: async
        let books = db.read_async(Freshness::Local, |tx| tx.count::<Book>()).await?;
        let renamed = db
            .write_async(|tx| {
                let mut b: Branch = tx.get("LDS-H")?.ok_or(refused("no-such-branch"))?;
                b.name = "Leeds Headingley Library".into();
                tx.update(b).map(|_| ())
            })
            .await?;
        let leaflet = db.upload_async(std::io::Cursor::new(b"opening hours".to_vec())).await?;
        let text = db.read_blob_async(leaflet).await?;
        let task = db.watch::<Branch>(..)?.forward(|event| {
            println!("forwarded: {:?}", event.map(|e| e.slot()));
            false // stop after one
        });
        db.write_async(|tx| tx.put(Branch { code: "BFD".into(), name: "Bradford Central".into(), opened_on: date("1910-01-01"), town: "Bradford".into() })).await?;
        task.await.ok();
        // ANCHOR_END: async

        // ANCHOR: watch_async
        let mut bradford = db.watch::<Branch>("BFD".to_string()..="BFD".to_string())?;
        db.write_async(|tx| {
            let old: Branch = tx.get("BFD")?.ok_or(refused("no-such-branch"))?;
            tx.update(Branch { name: "Bradford City".into(), ..old }).map(|_| ())
        })
        .await?;
        db.write_async(|tx| tx.delete::<Branch, _>("BFD").map(|_| ())).await?;
        for _ in 0..2 {
            match bradford.next().await {
                Some(Ok(Event::Updated { old, new, .. })) => println!("renamed {} to {}", old.name, new.name),
                Some(Ok(Event::Deleted { old, .. })) => println!("closed {}", old.name),
                other => println!("{other:?}"),
            }
        }
        // ANCHOR_END: watch_async

        // ANCHOR: stale
        let stale = db.stale();
        stale.watch::<Branch>(..)?; // before reading
        stale.watch::<Book>(..)?; // as many as the answer needs
        let count = |tx: &mut haplak_db::Tx| Ok((tx.count::<Branch>()?, tx.count::<Book>()?));
        let before = db.read_async(Freshness::Local, count).await?;
        db.write_async(|tx| tx.put(Branch { code: "YRK".into(), name: "York".into(), opened_on: date("1927-01-01"), town: "York".into() })).await?;
        db.write_async(|tx| tx.delete::<Branch, _>("YRK").map(|_| ())).await?;
        stale.changed().await?; // two changes since the last, told of once
        let after = db.read_async(Freshness::Local, count).await?;
        println!("{before:?}, then {after:?}; anything more: {}", stale.try_changed());
        // ANCHOR_END: stale
        println!("async: {books} books, renamed in slot {}, leaflet {} bytes", renamed.slot, text.len());
        Ok::<_, Error>(())
    })?;
    Ok(())
}

fn looking(db: &Database, dump_to: &std::path::Path) -> R<()> {
    // ANCHOR: console
    let snapshot = db.snapshot()?;
    let console = Console::new(db.models(), &snapshot); // .show_hidden(true) for #[export(skip)]
    for line in ["tables", "describe Member", "get Member 1", "last 2 Loan", "follow Loan 1 item", "belonging_to Book 978-0-14-000001 Item", "count Review stars 3", "describe TalkSeats", "get TalkSeats 1"] {
        let command = parse(line).map_err(Error::Invalid)?.expect("a command");
        println!("> {line}\n{}", console.answer(&command).map_err(Error::Invalid)?);
    }
    // ANCHOR_END: console

    // ANCHOR: raw
    use haplak_db::pure::store::Snapshot;
    use haplak_db::{IndexKey, Model, Outcome, RawTx, ToKey, Value};
    let snap = db.snapshot()?;
    let row = snap.get(Member::TABLE_ID, &1u64.to_key()).expect("Ann's row");
    let json = db.models().row_json(Member::TABLE_ID, row.model_version, &row.value)?; // as the current version
    println!("Member 1, stored as version {}: {json}", row.model_version);

    let mut raw = RawTx::new(&snap);
    let hull = serde_json::json!({"code": "HUL", "name": "Hull Central", "opened_on": "1901-01-01", "town": "Hull"});
    raw.put(Branch::TABLE_ID, "HUL".to_key(), Value::Json(hull.to_string()), vec![IndexKey { index: "town".into(), key: "Hull".to_key() }]);
    let envelope = raw.finish().expect("it writes");
    let applied = db.submit(&envelope, "import-hull-1")?; // the key: unique to this attempt
    assert_eq!(applied.outcome, Outcome::Committed);
    let again = db.outcome("import-hull-1")?; // learnt again, by key
    println!("raw put: slot {}, {:?}; schema has {} models", applied.slot, again.map(|a| a.outcome), db.schema().models.len());
    // ANCHOR_END: raw

    // ANCHOR: tools
    let file = std::fs::File::create(dump_to).map_err(|e| Error::Storage(e.to_string()))?;
    let dumped = db.dump(file)?; // every row, and a hash of the whole state
    let space = db.file_space()?; // whether compacting the file is worth it
    let inventory = db.inventory()?; // formats, models, row counts: nothing from any row
    // ANCHOR_END: tools
    println!("dump: {dumped:?}\nspace: {space:?}\ninventory: {} models", inventory.models.len());

    Ok(())
}

/// Not run: what to say when a write fails, the majority being gone.
#[allow(dead_code)]
fn majority_gone(db: &Database) -> Option<&'static str> {
    // ANCHOR: majority
    let hull = Branch { code: "HUL".into(), name: "Hull Central".into(), opened_on: date("1901-01-01"), town: "Hull".into() };
    let problem = match db.write(|tx| tx.insert(hull.clone())) {
        Ok(_) => None,
        Err(Error::OutcomeUnknown { .. }) => Some("It may have been saved. Look before you try again."),
        Err(_) => Some("It wasn't saved. Try again in a moment."),
    };
    // ANCHOR_END: majority
    problem
}
