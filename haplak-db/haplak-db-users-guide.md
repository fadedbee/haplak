# haplak-db user's guide

haplak-db is a clustered database for Rust programs. Every node holds the whole database
in a local [redb](https://www.redb.org) file. Changes go through haplak-consensus's
replicated log, so every node applies the same changes in the same order. You describe
your data as ordinary Rust structs. You read and write it with transactions: closures
that run against a local snapshot.

This guide builds one small application, a lending library. It shows every facility
through that application: the models, 41 queries, writes and their errors, times,
watches, deadlines, blobs, async code, migrations, the tools for looking inside, and
the raw layer. The last section lists what can't be done efficiently yet, with
suggestions for the API.

Every example comes from [examples/library_guide](examples/library_guide), which
runs them all against a one-node cluster:

```sh
cargo run -p haplak-db --example library_guide
```

Each result shown is that program's output (December 2026). The code the guide quotes
lies between `ANCHOR:` and `ANCHOR_END:` comments in the example, so change both
together.

Contents:

1. [How it works](#1-how-it-works)
2. [Starting a database](#2-starting-a-database)
3. [The demonstration schema](#3-the-demonstration-schema)
4. [Transactions](#4-transactions)
5. [Queries](#5-queries)
6. [Writing](#6-writing)
7. [Times](#7-times)
8. [Watches](#8-watches)
9. [Deadlines](#9-deadlines)
10. [Blobs](#10-blobs)
11. [Async code](#11-async-code)
12. [Changing models: versions and migrations](#12-changing-models-versions-and-migrations)
13. [Looking inside](#13-looking-inside)
14. [The raw layer](#14-the-raw-layer)
15. [Stopping](#15-stopping)
16. [Errors](#16-errors)
17. [What can't be done efficiently yet, and recommendations](#17-what-cant-be-done-efficiently-yet-and-recommendations)

## 1. How it works

- **A model** is a struct with `#[haplak_db::model(..)]`. It has a primary key, and any
  number of secondary indexes. Rows are stored as JSON by default, or as postcard.
- **A read** (`db.read`) runs a closure against a snapshot of this node's copy. Nothing
  leaves the node, unless you ask for fresher data than this node has.
- **A write** (`db.write`) runs the closure against a snapshot too. It records what the
  closure read and what it wrote, and submits that record to the log. Every node checks
  the reads still hold, and applies the writes. If something the closure read changed
  meanwhile, the write *conflicts*, and the closure runs again on a newer snapshot (up
  to `max_retries` times). So the closure **must have no effects outside the
  database**: it may run more than once.
- **Indexes are exact.** Every query names a primary key or an index, and the database
  reads only the rows in the range asked for. There is no query planner and no table
  scan you didn't write yourself.
- **References are checked.** A `Ref<M>` field must name a row that exists, and deleting
  that row is refused, cascades, or sets the field to `None`, as the model says.
- **Totals are kept.** A `#[sum]` is added up as rows are written, so reading it reads no
  row. A *view* (`#[haplak_db::db_view]`) is a row read together with such totals, and a
  *bound* (`#[at_least(..)]`, `#[at_most(..)]`) refuses a write that would take a total past a
  limit.
- **Times are agreed.** Each committed write has one cluster time, the same on every
  node, so rows never record times from different nodes' clocks.

## 2. Starting a database

A database runs on a haplak-consensus node. A one-node cluster, for development and
tests:

```rust
let config = haplak_consensus::NodeConfig {
    id: 0,
    peers: vec![haplak_consensus::Peer::new(0, ([127, 0, 0, 1], port).into())],
    data_dir: Some(dir.join("node")),
    quiet: true,
    secret: Some(haplak_consensus::TEST_SECRET.into()),
    ..haplak_consensus::NodeConfig::default()
};
haplak_consensus::spawn(config).expect("the node starts")
```

Nodes sign what they send each other with a secret, and a node won't start without one.
`TEST_SECRET` is published, so it's for tests alone: a real cluster's nodes share a secret of
their own, in a file (`secret_file`).

Then open the database on that node, with the models this code knows, and a `DbConfig`:

```rust
let config = DbConfig {
    path: dir.join("db.redb"),
    durable_every_ms: 1_000,   // at most this long between durable redb commits
    write_timeout_ms: 10_000,  // how long a write may take, with its retries
    max_retries: 20,           // runs of a write's closure after conflicts
    cache_bytes: 64 << 20,     // redb's page cache
    ..DbConfig::default()      // open_timeout_ms, compact_every_{slots,bytes,minutes}
};

let db = Database::open(node, models()?, config)?;
```

`DbConfig` has these fields:

| field | meaning | default |
|---|---|---|
| `path` | the redb file | |
| `durable_every_ms` | the longest gap between durable commits. Commits in between are cheaper; after a crash they're replayed from the log. | |
| `write_timeout_ms` | how long a write may take, with its retries, before it fails or its outcome is unknown ([section 6](#when-the-majority-is-gone)) | |
| `max_retries` | how often a conflicting write's closure runs again before `Error::Conflict` | |
| `open_timeout_ms` | how long opening may go without progress while catching up | |
| `compact_every_slots`, `compact_every_bytes`, `compact_every_minutes` | when haplak-consensus may drop the log behind the database's durable state | bytes: `DEFAULT_COMPACT_EVERY_BYTES` (4 GiB); minutes: an hour |
| `cache_bytes` | redb's page cache | `DEFAULT_CACHE_BYTES` (1 GiB) |

`open` checks the models against what the file holds. A model whose shape changed
without a new version, or an older version with no way to read it, is refused here,
rather than when a page first reads such a row.

> If you use the `haplak` web framework, `App` opens the database for you. Everything
> from section 4 on applies unchanged.

## 3. The demonstration schema

The library has branches, books, members, physical copies of books (`Item`, so as not to
clash with the standard `Copy` trait), loans, reading lists, fines, reviews, and evening
talks that members book seats at.

```rust
use haplak_db::{AgreedTime, Blob, ClusterTime, Date, ExternalTime, Id, Ref};
use serde::{Deserialize, Serialize};

/// A library branch. (Version 2: version 1 had no `town`.)
#[haplak_db::model(table_id = 1, version = 2)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Branch {
    #[primary_key]
    pub code: String, // "LDS-C"
    pub name: String,
    pub opened_on: Date,
    #[index]
    pub town: String,
}

/// A title the library has heard of. (Version 2 added `subtitle`, and two indexes.)
#[haplak_db::model(
    table_id = 2,
    version = 2,
    index(fields(author, published)),                         // BookIndex::author_published
    index(name = "long", by = Book::long, key = u32, optional) // BookIndex::long
)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Book {
    #[primary_key]
    pub isbn: String,
    #[index(by = lower)] // found whatever the case
    pub title: String,
    pub author: String,
    #[index]
    pub published: Date,
    pub pages: u32,
    #[serde(default)] // version 1 rows have none
    pub subtitle: Option<String>,
}

impl Book {
    /// The page count of a long book (500 pages or more); others aren't in the index.
    fn long(&self) -> Option<u32> {
        (self.pages >= 500).then_some(self.pages)
    }
}

pub fn lower(s: &str) -> String {
    s.to_lowercase()
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Member {
    #[primary_key(serial)] // numbered 1, 2, 3 by the database
    pub id: u64,
    #[index(unique, by = lower)] // one member per address, whatever its case
    pub email: String,
    pub name: String,
    #[index(unique, optional)] // a card number, once issued; None isn't indexed
    pub card: Option<String>,
    pub home: Ref<Branch>,                // can't delete a branch members call home
    pub referred_by: Option<Ref<Member>>, // set to None if that member leaves
    #[export(skip)]                       // personal: left out of exports
    pub phone: String,
    #[secret]                             // never shown by the data console, or exported
    pub password_hash: String,
    pub joined_at: AgreedTime,            // filled in as the write commits
    #[blob]                               // a file, kept beside the log
    pub photo: Option<Blob>,
}

/// One physical copy of a book, on a shelf at a branch.
#[haplak_db::model(table_id = 4, version = 1, index(fields(branch, book)))]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    #[primary_key]
    pub barcode: u64,
    #[reference(on_delete = "cascade")] // deleting a book deletes its copies
    pub book: Ref<Book>,
    pub branch: Ref<Branch>,
    #[sql(postgres_type = "SMALLINT")] // a hint for SQL exports
    pub shelf: u16,
}

#[haplak_db::model(table_id = 5, version = 1, index(fields(member, out_at)))]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Loan {
    #[primary_key(serial)]
    pub id: u64,
    pub item: Ref<Item>, // an item on loan can't be deleted
    pub member: Ref<Member>,
    pub out_at: AgreedTime,
    #[deadline] // Database::on_deadline says what happens when it passes
    pub due_at: Option<ClusterTime>,
    pub returned_at: Option<AgreedTime>,
}

/// A member's named list of books to read.
#[haplak_db::model(table_id = 6, version = 1, index(fields(owner, name), unique))]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReadingList {
    #[primary_key(serial)]
    pub id: u64,
    #[reference(on_delete = "cascade")]
    pub owner: Ref<Member>,
    pub name: String, // a member's lists have different names: ReadingListIndex::owner_name
}

/// One book on a reading list: a row of its own, keyed by both.
#[haplak_db::model(table_id = 9, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReadingListEntry {
    #[primary_key]
    #[reference(on_delete = "cascade")] // deleting a list deletes its entries
    pub list: Ref<ReadingList>,
    #[primary_key]
    pub book: Ref<Book>, // a book is on a list once
    pub note: String,
}

#[haplak_db::model(
    table_id = 7,
    version = 1,
    encoding = "postcard",
    sum(value = Fine::owed, by = member, name = "owed") // FineSum::owed: what each member owes
)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Fine {
    #[primary_key(serial)]
    pub id: u64,
    pub member: Ref<Member>,
    pub loan: Id<Loan>, // unchecked: the fine outlives the loan
    #[sum] // FineSum::pence: the total of every fine, paid or not
    pub pence: i64,
    pub issued_on: Date,
    pub paid_at: Option<ExternalTime>, // by the card provider's clock
    #[not_a_time] // a duration, though its name looks like a time
    pub late_ms: u64,
}

impl Fine {
    /// What is still to pay.
    fn owed(&self) -> i64 {
        if self.paid_at.is_none() { self.pence } else { 0 }
    }
}

#[haplak_db::model(table_id = 8, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Review {
    #[primary_key(serial)]
    pub id: u64,
    #[reference(on_delete = "cascade")]
    pub book: Ref<Book>,
    #[index]
    pub reviewer: Id<Member>, // unchecked: reviews stay when members leave
    #[reference(on_delete = "cascade")] // deleting a review deletes its replies
    pub reply_to: Option<Ref<Review>>,
    #[index]
    pub stars: u8,
    #[index(by = words, key = u32)] // ReviewIndex::text is by word count
    pub text: String,
    pub written_at: AgreedTime,
}

pub fn words(text: &str) -> u32 {
    text.split_whitespace().count() as u32
}

/// An evening talk at a branch, with so many seats.
#[haplak_db::model(table_id = 10, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Talk {
    #[primary_key(serial)]
    pub id: u64,
    pub branch: Ref<Branch>,
    pub title: String,
    #[index]
    pub starts_at: ClusterTime,
    #[at_least(BookingSum::seats_by_talk)] // never fewer than its bookings take
    pub seats: u32,
}

/// The seats a member has booked at a talk.
#[haplak_db::model(table_id = 11, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Booking {
    #[primary_key]
    #[reference(on_delete = "cascade")]
    pub talk: Ref<Talk>,
    #[primary_key]
    #[reference(on_delete = "cascade")]
    pub member: Ref<Member>,
    #[sum(by = talk)] // BookingSum::seats_by_talk: each talk's total
    pub seats: u32,
}
```

The models are registered together. The order doesn't matter, but every model a
`Ref` or `Id` names must be there:

```rust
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
```

(`view` is explained [below](#views), and `upgrade` and `reads_older` in
[section 12](#12-changing-models-versions-and-migrations).
`R<T>` is `Result<T, haplak_db::Error>` throughout.)

### One value in each field

Every field of these models holds one value, and a list is a table of its own: this is
*first normal form*. So a reading list's books aren't a `Vec` inside its row. Each is a row
of `ReadingListEntry`, which refers to its list, and is deleted with it.

- **Changes stay small.** Adding a book writes one short row, and two people changing
  different entries of one list don't conflict.
- **Everything can be queried.** Each entry's `book` is an ordinary reference, with an index
  that can be counted, paged and watched.
- **The key says what is unique.** `ReadingListEntry` has two `#[primary_key]` fields, so its
  key is the pair (list, book), and a book is on a list once. In the same way a `Booking` is
  one member's seats at one talk.

`ReadingList` could itself be keyed by its owner and name. It has a serial `id` instead, so
that a reference to it is one value too, and a unique index over the two fields keeps a
member's list names apart. (A key of several fields is still fine to refer to. haplak-export
gives each part of it a column.)

A model may hold a `Vec`, or a struct of your own, and haplak-db stores it. Section
[17.10](#1710-references-inside-a-list-cant-be-queried-directly) says what you give up.

### What the attributes mean

**On the model:**

| attribute | meaning |
|---|---|
| `table_id = n` | the table's permanent number. Never reuse one. |
| `version = n` | the row format's version. Raise it whenever the struct's fields change. |
| `encoding = "postcard"` | store rows as postcard (compact binary), not JSON |
| `name = ".."` | the model's name in the schema, if not the struct's |
| `crate = ..` | the path to haplak_db, when it's re-exported by another crate |
| `index(fields(a, b))` | an index over several fields, in order: `XIndex::a_b` |
| `index(fields(..), unique)` | the same, unique |
| `index(name = "n", by = f, key = T, optional)` | an index over a computed key. `f(&self)` returns `T`, or `Option<T>` if `optional`, when a `None` leaves the row out. |
| `sum(of = field, by = i, name = "n")` | keeps the total of a field, for each key of index `i` (or, without `by`, of the whole table): `XSum::n` |
| `sum(value = f, by = i, name = "n")` | the same, of what `f(&self) -> i64` makes of each row |

**On a field:**

| attribute | meaning |
|---|---|
| `#[primary_key]` | the row's key. Any key type: strings, integers, dates, tuples. |
| `#[primary_key]` on several fields | the key is all of them, in order. It is looked up with a tuple, in which a `Ref<M>` field is an `Id<M>`. |
| `#[primary_key(serial)]` | a `u64` key the database numbers, with no gaps and no reuse |
| `#[index]` | a secondary index on the field: `XIndex::field` |
| `#[index(unique)]` | the same, and no two rows may share a value |
| `#[index(optional)]` | for an `Option` field: rows with `None` aren't indexed (so a unique optional index allows many `None`s) |
| `#[index(by = f)]` | index `f(&field)` rather than the field (here, lower case) |
| `#[index(by = f, key = T)]` | the same, where `f` returns another type `T` |
| `#[sum]` | keeps the total of the field (a whole number of up to 64 bits) over the whole table: `XSum::field` |
| `#[sum(by = i)]` | keeps its total for each key of the index `i`: `XSum::field_by_i` |
| `#[at_least(YSum::n)]` | a bound: the field may never be less than that total of another model's rows, for the rows that refer to this one |
| `#[at_most(YSum::n)]` | the other bound: the field may never be more than that total. A field may have one of each |
| `#[reference(on_delete = "restrict" \| "set_null" \| "cascade")]` | what deleting the row a `Ref` names does to this row. A plain `Ref` restricts by default; an `Option<Ref>` sets it to `None`. |
| `#[deadline]` | on a `ClusterTime` or `Option<ClusterTime>`: a handler runs when the time passes |
| `#[not_a_time]` | says that a field whose name looks like a time (ending `_at`, `_ms`, `_us`, `_secs` or `_timestamp`) isn't one |
| `#[blob]` | on a `Blob` or `Option<Blob>`: a file stored beside the log, not in the row |
| `#[export(skip)]` | left out of exports, and hidden by the console unless `show_hidden` |
| `#[secret]` | left out of exports too, and never shown by the data console, even with `show_hidden` |
| `#[sql(postgres_type = .., mariadb_type = ..)]` | the column type for SQL exports |

**How large a total can be:** a total is wider than what it adds up, and of the same
signedness, so **at least 2^48 rows (281 million million) add up without overflowing**,
whatever their values:

| the field | its total | rows that can't overflow it |
|---|---|---|
| `u8`, `i8` | `u64`, `i64` | 2^56 |
| `u16`, `i16` | `u64`, `i64` | 2^48 |
| `u32`, `i32` | `u128`, `i128` | 2^96 |
| `u64`, `i64`, or what a function makes of a row | `u128`, `i128` | 2^64 |

A `u128` or `i128` field can't be summed, or bounded with `#[at_least]` or `#[at_most]`: no type is
wider for its total, which two rows could overflow. That is a compile error, as is a sum of floats (the
total would depend on the order of adding) or of a `usize` (its size depends on the machine).

**On other structs:** `#[haplak_db::db_view(of = M)]` makes a [view](#views).
`#[haplak_db::embedded]` is for a struct held inside a row: it makes the `Ref`s in it
checked, and indexed under their path. The library has no use for it, as it keeps its lists
in tables.

**References:**

- `Ref<M>` is checked. It is made only from a row (`Ref::of(&row)`), so you can't
  invent one. It is indexed automatically: each top-level `Ref` field gets an index
  constant (`ItemIndex::book`, `MemberIndex::home`, `ReviewIndex::reply_to`). `.id()`
  gives its `Id`, and `.key()` its key.
- `Id<M>` is a typed key that isn't checked: `Id::of(&row)`, `Id::new(key)`, `.key()`.
  Use it for rows that may outlive what they name, such as a fine and its loan, or a
  review and its reviewer. Add `#[index]` if you want to query by it.
- Both are `Copy` when the key is (here, `Ref<Member>`, `Ref<Item>` and every `Id<..>`
  with a `u64` key), so they can be passed around freely. `Ref<Book>` and `Ref<Branch>`
  have `String` keys, so they need `.clone()`.

The generated index constants used below are:

- `BranchIndex::town`
- `BookIndex::title`, `published`, `author_published` and `long`
- `MemberIndex::email`, `card`, `home` and `referred_by`
- `ItemIndex::book`, `branch` and `branch_book`
- `LoanIndex::item`, `member`, `due_at` and `member_out_at`
- `ReadingListIndex::owner` and `owner_name`
- `ReadingListEntryIndex::list` and `book`
- `FineIndex::member`
- `ReviewIndex::book`, `reviewer`, `reply_to`, `stars` and `text`
- `TalkIndex::branch` and `starts_at`
- `BookingIndex::talk` and `member`

And the sums:

- `FineSum::pence` and `owed`
- `TalkSum::seats` (a bounded field is a sum too)
- `BookingSum::seats_by_talk`

### Views

A view is a model's row, read together with totals that other models keep for it, and values
worked out from those:

```rust
/// A talk, with how many of its seats are booked and free.
#[haplak_db::db_view(of = Talk)]
#[derive(Clone, Debug, PartialEq)]
pub struct TalkSeats {
    #[row]
    pub talk: Talk,
    #[sum(BookingSum::seats_by_talk)]
    pub booked: u32,
    #[value(talk.seats - booked)]
    pub free: u32,
}

/// A member, with what they owe.
#[haplak_db::db_view(of = Member)]
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    #[row]
    pub member: Member,
    #[sum(FineSum::owed)]
    pub owed: i64,
}
```

- `#[row]` is the model's row. The view derefs to it, so `talk_seats.title` works.
- `#[sum(..)]` is a kept total, grouped by a reference to the view's model. Its field may be
  any type the total fits in: `booked` is a `u32`, though the total of `u32`s is a `u128`. (One
  too large for the field is an error when the view is read.)
- `#[value(..)]` is an expression over the fields before it.

A view is read, queried and watched as its model is ([Q32 and Q33](#reading-views), Q41, and
[section 8](#8-watches)). Nothing is stored for it: reading one reads its row, and one number
for each total, however many rows that total adds up. So there is no count of free seats to
keep in step with the bookings by hand.

## 4. Transactions

```rust
let value = db.read(Freshness::Local, |tx| { /* reads */ Ok(value) })?;
let committed = db.write(|tx| { /* reads and writes */ Ok(value) })?;
```

A `read` returns the closure's value. A `write` returns `Committed<T>`:

| field | meaning |
|---|---|
| `value` | the closure's value |
| `slot` | the log slot the write committed in (use it with `Freshness::AtLeast`) |
| `index` | the write's global command index (`Option`): the version of each row it wrote |
| `time` | the commit's agreed time (`Option<AgreedTime>`) |

A closure that returns an error writes nothing. To refuse a write for a reason of your
own, return `refused("message-key")`. The key is a Fluent message key, for showing the
person why ([section 6](#writes-refused)).

### Freshness

A read says how fresh its snapshot must be:

```rust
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
```

- `Local` is right for most page loads.
- `AtLeast(slot)` gives "read your own writes" after a redirect to another node: carry
  the slot in the redirect.
- `Latest` is for the rare read that must see everything acknowledged so far.

The same waits are available outside a transaction: `db.catch_up(freshness)`, and
`db.wait_applied(slot, timeout)`.

## 5. Queries

All queries run inside `read` or `write` closures, on `tx`. The data is the library
after seeding:

- three branches: Leeds Central `LDS-C`, Leeds Headingley `LDS-H` and York Minster `YRK-M`;
- seven books;
- five members: Ann, Bob, Cy, Dee and Eve;
- seven items, three loans (Bob's is overdue), three reading lists with four entries, three
  reviews and two fines;
- two talks: talk 1 has 12 seats, of which Ann has booked 2 and Bob 4, and talk 2 has 8, of
  which Ann has booked 1.

Rows come back as a `Vec<M>` or an `Option<M>`. Each query is a `Tx` method; Q40 and Q41
write some of them again in SQL, with `query!`, which compiles to the same reads.

> **Inside a write, a read is also a promise.** If what it read changes before your write
> commits, the write conflicts and runs again. What counts as "what it read" depends on the
> query:
>
> - **A row** (`get`, `follow`): that row.
> - **The rows with one key** (`all_by`, `belonging_to`): those rows, and any that join them,
>   if there are fewer than 100.
> - **A page** (`first`, `last_n`, `first_n_by` and so on, of at most 100 rows): the rows it
>   returned, and any that would have been among them, unless this write has already changed
>   the same model.
> - **A count or a total** (`count_by`, `sum_by`): that number.
> - **Anything longer** (`all`, `range`, `range_by`, a list of groups): *any* write to the
>   model. Keep these for reads, where they cost only the rows returned.

### Single rows

**Q1. Get by primary key.**

```rust
let leeds: Option<Branch> = tx.get("LDS-C")?;
```

Result: `Some("Leeds Central")`.

**Q2. Get by a key of several fields.** The key is a tuple of the `#[primary_key]` fields, in
order, with an `Id` for each `Ref`.

```rust
let key = (Id::<ReadingList>::new(1), Id::<Book>::new("978-0-19-000006".to_string()));
let entry: Option<ReadingListEntry> = tx.get(&key)?;
```

Result: Ann's note on Orlando, `Some("for the train")`.

**Q3. Get by a unique index, ignoring case.** The index is over `lower(email)`, so look
it up by the lower-case form of whatever the person typed.

```rust
let typed = "ANN@Example.com";
let ann: Option<Member> = tx.get_by(MemberIndex::email, &lower(typed))?;
```

Result: Ann Smith.

**Q4. Get by an optional unique index.** Members without a card aren't in the index at all.

```rust
let holder: Option<Member> = tx.get_by(MemberIndex::card, "C-0001")?;
```

Result: Ann Smith.

**Q5. Get by a unique index over several fields.** The key is a tuple again, here with a
`Ref`, as the index's fields have.

```rust
let summer: Option<ReadingList> = tx.get_by(ReadingListIndex::owner_name, &(Ref::of(&ann), "summer".to_string()))?;
```

Result: list 1.

**Q6. Follow references.** `follow` on a `Ref` returns the row itself (not an
`Option`), because a checked reference always names a row that exists.

```rust
let loan: Loan = tx.first()?.expect("a loan");
let item: Item = tx.follow(&loan.item)?; // an Item, not an Option: it must exist
let book: Book = tx.follow(&item.book)?;
```

Result: loan 1 is of Middlemarch, on shelf 12.

**Q7. Follow an `Id`.** An `Id` isn't checked, so `follow` returns an `Option`.

```rust
let fine: Fine = tx.first()?.expect("a fine");
let its_loan: Option<Loan> = tx.follow(&fine.loan)?; // an Id may name a row that's gone
```

Result: `None` (fine 1 names loan 99, which no longer exists).

**Q8. The rows that refer to a row (`belonging_to`).** haplak-db finds the reference
field from the two types. It takes a row, a `Ref` or an `Id`.

```rust
let middlemarch: Book = tx.get("978-0-14-000001")?.expect("Middlemarch");
let copies: Vec<Item> = tx.belonging_to(&middlemarch)?; // through Item::book
let entries: Vec<ReadingListEntry> = tx.belonging_to(&summer)?; // through ReadingListEntry::list
let on_lists: Vec<ReadingListEntry> = tx.belonging_to(&middlemarch)?; // through ReadingListEntry::book
```

Result: two copies; two entries on Ann's summer list; Middlemarch is on one list. If a model
refers to another through more than one field, the call is ambiguous
(`Error::AmbiguousReference`): use `all_by` with the field's index instead.

### Lists by primary key

**Q9. Every row.**

```rust
let branches: Vec<Branch> = tx.all()?;
```

Result: `["LDS-C", "LDS-H", "YRK-M"]`, in key order.

**Q10. A key range: keys with a prefix.** For a string prefix, the range ends at the
prefix with its last character's successor.

```rust
let penguin: Vec<Book> = tx.range("978-0-14-".to_string().."978-0-14.".to_string())?; // '.' follows '-'
```

Result: `["Middlemarch", "Silas Marner", "Bleak House"]`.

**Q11. The first field of a key of several.** Everyone booked on talk 1: the keys from
(1, 0) up to, but not including, (2, 0).

```rust
let from = |talk| (Id::<Talk>::new(talk), Id::<Member>::new(0));
let first_booked: Vec<Booking> = tx.first_n(from(1)..from(2), 10)?;
```

Result: members 1 and 2, with 2 seats and 4. When you want them all, `belonging_to` (Q8) is
shorter. A range of the key is for a page of them.

**Q12. The newest rows.** `last_n` reads backwards, so with a serial key it gives the
newest first.

```rust
let newest: Vec<Member> = tx.last_n(.., 2)?; // serial keys: the newest first
```

Result: `["Eve Green", "Dee Brown"]`. (`first_n(range, n)` is its forward twin.)

**Q13. The first and last rows.**

```rust
let oldest_branch: Option<Branch> = tx.first()?; // smallest key
let latest_loan: Option<Loan> = tx.last()?; // largest key: the newest, for a serial key
```

Result: `LDS-C` and loan 3.

### Lists by secondary index

**Q14. Every row with a key.**

```rust
let in_leeds: Vec<Branch> = tx.all_by(BranchIndex::town, "Leeds")?;
```

Result: two branches.

**Q15. A range of keys.**

```rust
let twenties: Vec<Book> = tx.range_by(BookIndex::published, date("1920-01-01")..date("1930-01-01"))?;
```

Result: `["Mrs Dalloway", "To the Lighthouse", "Orlando"]`, in date order.

**Q16. The first field of a multi-field index.** `starting` fixes the first field,
leaving an index over the rest (here, `published`).

```rust
let woolf: Vec<Book> = tx.range_by(BookIndex::author_published.starting("Virginia Woolf"), ..)?;
```

Result: `["Mrs Dalloway", "To the Lighthouse", "Orlando"]`.

**Q17. One field fixed, a range on the next.**

```rust
let late_woolf: Vec<Book> = tx.range_by(BookIndex::author_published.starting("Virginia Woolf"), date("1926-01-01")..)?;
```

Result: `["To the Lighthouse", "Orlando"]`.

**Q18. Rows with one key, newest first (`only`).** `only` narrows an index to one key.
The rows then come in primary-key order, and the range argument is over the primary key.

```rust
let anns_loans: Vec<Loan> = tx.last_n_by(LoanIndex::member.only(&Ref::of(&ann)), .., 10)?;
```

Result: loans `[3, 1]`. The next page would be `last_n_by(LoanIndex::member.only(&ann_ref), ..oldest_id, 10)`.

**Q19. Pages, forwards (`after`).** To start the next page, give the last row's index
key and its primary key. Rows that share a key stay in a stable order, and the row
needn't still exist.

```rust
let page: Vec<Book> = tx.first_n_by(BookIndex::title, .., 3)?; // by title, ignoring case
let last = page.last().expect("a full page");
let next: Vec<Book> = tx.first_n_by(BookIndex::title.after(&lower(&last.title), &last.isbn), .., 3)?;
```

Result: `["Bleak House", "Middlemarch", "Mrs Dalloway"]`, then `["Orlando", "Silas Marner", "To the Lighthouse"]`.

**Q20. Pages, backwards (`before`).**

```rust
let best: Vec<Review> = tx.last_n_by(ReviewIndex::stars, .., 2)?; // most stars first
let last = best.last().expect("a full page");
let then: Vec<Review> = tx.last_n_by(ReviewIndex::stars.before(&last.stars, &last.id), .., 2)?;
```

Result: stars `[5, 4]`, then `[3]`. `after` and `before` also chain onto a `starting(..)`.

**Q21. Minimum and maximum (`first_by`, `last_by`).** `long` is an optional computed
index, so this is "the shortest book of 500 pages or more".

```rust
let shortest_long: Option<Book> = tx.first_by(BookIndex::long, ..)?; // MIN(pages) of long books
let newest_book: Option<Book> = tx.last_by(BookIndex::published, ..)?; // MAX(published)
let oldest: Option<Date> = tx.min_by(BookIndex::published, ..)?; // the key alone: no row is read
```

Result: Wolf Hall (653 pages), Wolf Hall (2009), and 1853-03-01. `min_by` and `max_by` give
the key alone, without reading a row.

**Q22. A range over a computed key.** `ReviewIndex::text` is over the word count, not
the text.

```rust
let long_reviews: Vec<Review> = tx.range_by(ReviewIndex::text, 20..)?; // 20 words or more
```

Result: one review.

**Q23. Rows past a time.** A `#[deadline]` field is indexed, so overdue loans are a
range. Read `now` before the transaction (`let now = db.now();`) and pass it in, so the
closure gives the same answer if it runs again, and tests can choose the time.

```rust
let overdue: Vec<Loan> = tx.range_by(LoanIndex::due_at, ..now)?;
```

Result: `[2]` (Bob's).

**Q24. The latest of each kind (`starting` plus `last_n_by`).** A member's newest loan,
through the `(member, out_at)` index:

```rust
let anns_latest: Vec<Loan> = tx.last_n_by(LoanIndex::member_out_at.starting(&Ref::of(&ann)), .., 1)?;
```

Result: `[3]`.

**Q25. Two fields at once.** A multi-field index answers "copies of this book at this
branch" directly.

```rust
let central = Ref::of(&tx.get::<Branch, _>("LDS-C")?.expect("Leeds Central"));
let here: Vec<Item> = tx.all_by(ItemIndex::branch_book.starting(&central), &Ref::of(&middlemarch))?;
```

Result: `[1001]`.

**Q26. Rows found through an `Id` index, and replies.**

```rust
let first: Review = tx.first()?.expect("a review");
let replies: Vec<Review> = tx.belonging_to(&first)?; // through reply_to
let by_ann: Vec<Review> = tx.all_by(ReviewIndex::reviewer, &Id::of(&ann))?;
```

Result: one reply; Ann wrote one review.

### Counts and totals

**Q27. Counts.** `count`, `count_by` and `is_empty` use numbers the database keeps up to
date. No rows are read, however many there are. In a write they conflict only if the
number changes, not when a row is updated.

```rust
let books = tx.count::<Book>()?; // no row is read
let copies = tx.count_by(ItemIndex::book, &Ref::of(&middlemarch))?; // nor here
let no_fines = tx.is_empty::<Fine>()?;
```

Result: 7 books, 2 copies of Middlemarch, `false`.

**Q28. Existence.**

```rust
let taken = tx.count_by(MemberIndex::email, &lower("BOB@example.com"))? > 0;
```

Result: `true` (the address was stored as `Bob@Example.com`).

**Q29. Group and count.** `count_each` gives each key of an index with its kept count, in key
order. Like a page of rows, it takes a limit.

```rust
let by_stars: Vec<(u8, usize)> = tx.count_each(ReviewIndex::stars, .., 10)?; // at most 10 groups
let one_star = tx.count_by(ReviewIndex::stars, &1)?; // a group nothing is in counts 0
```

Result: `[(3, 1), (4, 1), (5, 1)]`, and 0.

**Q30. A total (`sum`, `sum_by`).** The database adds these up as fines are written, so no
fine is read, however many there are. `owed` is a sum over a function, `Fine::owed`, which
gives 0 for a fine that has been paid.

```rust
let owed = tx.sum_by(FineSum::owed, &Ref::of(&cy))?; // what Cy owes
let charged = tx.sum(FineSum::pence)?; // every fine there has been
```

Result: Cy owes 80p, and 230p has been charged in all. As a count does, a total conflicts in a
write only if the number changes.

**Q31. A total for each group (`sum_each`).**

```rust
let booked = tx.sum_each(BookingSum::seats_by_talk, .., 10)?;
```

Result: 6 seats at talk 1, and 1 at talk 2.

### Reading views

**Q32. A view, by key.** `get`, `range` and `first_n` read a view by its model's key.

```rust
let talk: TalkSeats = tx.get(&1)?.expect("talk 1");
let every_talk: Vec<TalkSeats> = tx.range(..)?;
```

Result: "Middlemarch, read aloud" has 6 of 12 seats free, and the two talks have `[6, 7]`.

**Q33. A view of rows read another way.** Read the rows through any index, then turn them into
views with `view_each`, or one with `view`.

```rust
let soon: Vec<Talk> = tx.first_n_by(TalkIndex::starts_at, now.., 5)?; // the next five talks
let soon: Vec<TalkSeats> = tx.view_each(soon)?;
let account: Account = tx.view(cy.clone())?;
```

Result: `[("Middlemarch, read aloud", 6), ("Who was Orlando?", 7)]`; Cy Patel owes 80p.

### Done in your own code

The `Tx` methods have no joins, `OR` or `DISTINCT`, and they filter only by an index. You
write the rest in Rust over the queries above, or (joins, `IN` and filters) in SQL with
`query!` (Q40), which writes the same loops. Each is correct, but its cost grows with the rows
read (see [section 17](#17-what-cant-be-done-efficiently-yet-and-recommendations)).

**Q34. A join.** A member's loans, with each book's title:

```rust
let mut out = Vec::new();
for loan in tx.all_by(LoanIndex::member, &Ref::of(&ann))? {
    let item = tx.follow(&loan.item)?;
    let book = tx.follow(&item.book)?;
    out.push((loan.id, book.title, loan.due_at));
}
```

Result: `[(1, "Middlemarch", due 2027-01-10), (3, "Wolf Hall", due 2027-01-03)]`.

**Q35. `OR`: two ranges, merged.**

```rust
let mut victorian: Vec<Book> = tx.range_by(BookIndex::author_published.starting("Charles Dickens"), ..)?;
victorian.extend(tx.range_by(BookIndex::author_published.starting("George Eliot"), ..)?);
victorian.sort_by_key(|b| b.published);
```

Result: `["Bleak House", "Silas Marner", "Middlemarch"]`.

**Q36. A filter on a field that isn't indexed.**

```rust
let cy: Member = tx.get(&3)?.expect("Cy");
let unpaid: Vec<Fine> = tx.all_by(FineIndex::member, &Ref::of(&cy))?.into_iter().filter(|f| f.paid_at.is_none()).collect();
```

Result: fine 2. This reads all of Cy's fines and drops the paid ones. For what they add up to,
use the kept total (Q30).

**Q37. Distinct values.**

```rust
let authors: BTreeSet<String> = tx.all::<Book>()?.into_iter().map(|b| b.author).collect();
```

Result: `{"Charles Dickens", "George Eliot", "Hilary Mantel", "Virginia Woolf"}`.

### Queries that decide a write

**Q38. Read your own write on another node.** The `Freshness::AtLeast(done.slot)` read
in [section 4](#freshness). It returned `Some("Ann Smith-Jones")`.

**Q39. Check, then write.** A write's reads are checked as it commits. So "lend only
if nothing is owed" is safe against a fine arriving at the same moment: that fine changes the
total, which makes the write run again. See [Refused](#writes-refused) below. A limit on a
total needs no check of your own: see [Bounds](#writes-bounds).

### In SQL: `query!`

**Q40. Q35, Q34, Q36, Q30 and Q29 again, as queries.** `query!` is a SQL-like language,
checked as the crate compiles (its documentation has the grammar). It chooses a key, an index
or a range of one from the `WHERE`, filters with the rest, and reads what the methods above
would, so it costs the same and, in a write, conflicts with the same writes:

```rust
let victorian_sql: Vec<Book> = tx.select(&query!(
    FROM Book WHERE author IN ("Charles Dickens", "George Eliot") ORDER BY published
))?;
let anns: Vec<(u64, String)> = tx.select(&query!(
    SELECT Loan.id, Book.title FROM Loan JOIN Item JOIN Book WHERE Loan.member = {Ref::of(&ann)}
))?;
let unpaid_sql: Vec<Fine> = tx.select(&query!(FROM Fine WHERE member = {Ref::of(&cy)} AND paid_at IS NULL))?;
let charged_sql = tx.select_value(&query!(SELECT SUM(pence) FROM Fine))?;
let by_stars_sql: Vec<(u8, usize)> = tx.select(&query!(SELECT stars, COUNT(*) FROM Review GROUP BY stars))?;
```

Results: Q35's `["Bleak House", "Silas Marner", "Middlemarch"]`, Q34's
`[(1, "Middlemarch"), (3, "Wolf Hall")]`, Q36's fine 2, Q30's 230p, and Q29's
`[(3, 1), (4, 1), (5, 1)]`.

- The `IN` reads one range of `author_published` for each author, as Q35 does, and sorts
  them by `published` in memory.
- Each `JOIN` is a lookup per row, by the one reference that links the two models (an `ON`
  names it when there's more than one): Q34's `follow`s.
- `{..}` is a hole: a Rust value, compared as a key. It never becomes text, so there is
  nothing to inject.
- A query that would read every row of its model to filter or sort it compiles with a
  warning naming the field to index; `#[allow(deprecated)]` allows it. `query.explain()`
  says how a query reads.
- `GROUP BY` reads the counts `stars`' index keeps (`tx.count_each`), not the reviews: only
  what the database keeps is added up, so grouping by a field with no index of its own, or
  a `SUM` of a field with no `#[sum]`, is a compile error naming what to add. Without `GROUP
  BY`, one `COUNT(*)`, `SUM`, `MIN` or `MAX` is read with `tx.select_value`.
- `tx.select_one` gives one row or `None`, `tx.select_count` counts (a kept count when it
  can), `query.after(&last)` gives the next page, and `db.watch_query` watches what a query
  gives. A `Ref` field compares with an `Id`, and an `Id` field with a `Ref`.

**Q41. Views, as queries.** A view is queried as a model is, by its row's fields and its own:

```rust
let to_book: Vec<(String, u32)> = tx.select(&query!(
    SELECT title, free FROM TalkSeats WHERE starts_at > {now} AND free > 0 ORDER BY starts_at LIMIT 5
))?;
let owes: Option<i64> = tx.select_one(&query!(SELECT owed FROM Account WHERE id = 3))?;
```

Result: `[("Middlemarch, read aloud", 6), ("Who was Orlando?", 7)]`, and `Some(80)`.

A view's own fields can only filter. Here the talks are read in order of `starts_at`, and
each one's total is read to test `free > 0`, until five have passed. Terms on the model's
fields are tested first, so no total is read for a row they leave out.

## 6. Writing

### Inserting

`insert` fails with `AlreadyExists` if the key is taken. `insert_serial` numbers the row
for you. The id is given to your closure, and the row is returned:

```rust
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
```

Output: `member 1 joined at AgreedTime(not agreed yet), the commit's time Some(AgreedTime(2026-12-18T02:43:44.797Z))`.

`AgreedTime::on_commit()` is a placeholder. Every node fills in the commit's agreed
time as it applies the write. The row returned to you was built before the commit, so
it still says "not agreed yet": use `Committed::time`, or read the row again.

When you need the id before the row is built, use `next_id`:

```rust
let fine = db.write(|tx| {
    let loan: Loan = tx.get(&2)?.ok_or(refused("no-such-loan"))?;
    let id = tx.next_id::<Fine>()?; // the id, before the row is built
    let fine = Fine { id, member: loan.member, loan: Id::of(&loan), pence: 0, issued_on: date("2026-12-18"), paid_at: None, late_ms: 0 };
    tx.insert(fine.clone())?;
    Ok(fine.id)
})?;
```

Serial ids have no gaps and are never reused. Two transactions numbering the same
model at once conflict, and one runs again.

A list and its entries go in together, in one write, so nobody sees a list half made. (`ann`
and `bob` are `Ref<Member>`s, and the books `Ref<Book>`s.)

```rust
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
```

An `Id` can name anything, including rows that never existed:

```rust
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
```

### Updating, upserting, putting

```rust
db.write(|tx| {
    let mut bob: Member = tx.get(&2)?.ok_or(refused("no-such-member"))?;
    bob.card = Some("C-0002".into());
    tx.update(bob)?; // fails with NotFound if the row has gone
    Ok(())
})?;
```

`update` returns the old row. `upsert` inserts or replaces, and returns the old row if
there was one. `put` writes without reading. It never conflicts, so the last writer
wins:

```rust
let old = db.write(|tx| {
    let winter = Ref::of(&tx.get::<ReadingList, _>(&3)?.ok_or(refused("no-such-list"))?);
    let book = Ref::of(&tx.get::<Book, _>("978-0-14-000001")?.ok_or(refused("no-such-book"))?);
    tx.upsert(ReadingListEntry { list: winter, book, note: "by the fire".into() }) // returns the old row
})?;
db.write(|tx| tx.put(Branch { code: "YRK-M".into(), name: "York Minster".into(), opened_on: date("1927-03-12"), town: "York".into() }))?;
```

Use `put` for data with one obvious owner, such as an import, and `update` when the
row's old value matters.

<a id="writes-refused"></a>
### Refused

```rust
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
```

Output: `refused: refused: library-fines-unpaid; for the user: Some(Message { key: "library-fines-unpaid", args: [] })`.

`Error::message()` gives a translatable message for the errors a person's action can cause:
refusals, references and [bounds](#writes-bounds).

<a id="writes-bounds"></a>
### Bounds: a limit on a total

A talk can't have more seats booked than it has. This books them, and has no check:

```rust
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
```

The check is on the model. `#[at_least(BookingSum::seats_by_talk)]` on `Talk::seats` says that
a talk's seats may never be fewer than its bookings take. A write that would break that is
refused, from whichever side it comes:

```rust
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
```

Output: `refused: Talk's seats would be 1 below Booking's seats_by_talk; for the user: Some(Message { key: "haplak-db-below-sum", args: [("short", Int(1))] })`.

- **Two people can't both have the last seat.** Every node checks the bound as it applies the
  write, in the log's order: the first has it, and the second is refused.
- **They don't conflict on the total, either.** The check isn't one of the write's reads. If
  the closure read the total itself (with `sum_by`, or the `TalkSeats` view), every booking of
  the talk would make the others run again.
- **Room made in the same write counts.** So one write can move a booking to another talk.
- **`#[at_most(..)]` is the same the other way up:** the field may never be more than the total.
  With `#[at_most(PaymentSum::amount_by_order)]` on an order's `refunded`, a refund can't be more
  than was paid, and a payment that has been refunded can't be deleted, lowered or moved to
  another order. Such a write is refused with `AboveSum`, which says how far `over_by` it would
  be. A new row whose field isn't 0 must be written with the rows that cover it, in one write.
- **Adding a bound to a model that has rows needs a new version,** as a new index does. Rows
  there already aren't checked until they, or the rows their total adds up, are next written.
- The bounded field is a whole number, not an `Option`. The haplak framework has a message for
  the refusal in its catalogue; give your own if "there aren't enough" doesn't suit.

### Deleting, and what references do

```rust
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
```

`delete` returns the deleted row. The cascade is done by every node as the write is
applied, all in that one write. A restrict anywhere along a cascade refuses the whole
delete. Deleting a book that is on loan would fail, because `Loan::item` restricts the
item's deletion.

### Errors from writes

```rust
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
```

The email clash is caught although the case differs, because the unique index is over
`lower(email)`. A whole transaction must fit in `MAX_COMMAND_BYTES` (1 MiB). Large
files belong in blobs ([section 10](#10-blobs)), and large imports in several writes.

### When the majority is gone

A cluster that can't reach most of its nodes can't save anything. That's a fault, like a full
disk: rare, and not something for every page to model. `write` has three kinds of result, and
most apps treat the last two the same:

| result | what it means | what to say |
|---|---|---|
| `Ok` | saved, on a majority of the nodes | |
| `Err(OutcomeUnknown)` | the majority was lost while the write was being decided: nobody can say whether it was saved until the nodes are back | "Look before you try again" |
| any other `Err` | **nothing was saved** | why, or "Try again in a moment" |

```rust
let hull = Branch { code: "HUL".into(), name: "Hull Central".into(), opened_on: date("1901-01-01"), town: "Hull".into() };
let problem = match db.write(|tx| tx.insert(hull.clone())) {
    Ok(_) => None,
    Err(Error::OutcomeUnknown { .. }) => Some("It may have been saved. Look before you try again."),
    Err(_) => Some("It wasn't saved. Try again in a moment."),
};
```

(This one is compiled, but not run: it needs a cluster that loses its majority.)

A node that already knows it has no majority fails the write at once, with
`Error::NoMajority`. It counts another node as up for 2.5 heartbeats (2.5 seconds by default),
so only a write in the first moments of the fault is sent, and it gives `OutcomeUnknown` after
`write_timeout_ms`.

- **Once the nodes are back, what you see is what was saved.** Every write expires: if it isn't
  decided within its time, it does nothing, so an old write doesn't turn up later. One that was
  being decided as the majority was lost is settled before anything newer.
- **Make trying again safe where it matters:** read something that the transaction also changes.
  An order that reads a basket, and deletes it, can't be placed twice, as the second try finds
  the basket empty. A unique key does the same.

## 7. Times

| type | what it is | stored? |
|---|---|---|
| `AgreedTime` | a commit's time, the same on every node. Written as `AgreedTime::on_commit()`. `.time()` reads it. | yes |
| `ClusterTime` | a time on the cluster's clock: `db.now()`, a deadline, a due date. Supports `+`/`-` with a `Duration`, `.date()`, `.since(earlier)`. | yes |
| `ExternalTime` | a time from another system's clock (a payment provider): `ExternalTime::from_unix_ms(ms)`, `.as_cluster_time()` to compare | yes |
| `Date` | a calendar date: `Date::new(y, m, d)`, `"2026-12-18".parse()`, `.next()`, `.at_hour(h)` | yes |
| `LocalTime` | this machine's clock, for measuring durations | **no** (the macro refuses it) |

```rust
let now: ClusterTime = db.now();
let today: Date = now.date();
let opening = today.next().at_hour(9); // 09:00 UTC tomorrow
let in_a_week = now + Duration::from_secs(7 * 86_400);
let paid = ExternalTime::from_unix_ms(1_762_300_000_000).as_cluster_time(); // to compare
let started = haplak_db::LocalTime::now(); // this machine's clock: never stored
let _ = db.read(Freshness::Local, |tx| tx.count::<Loan>())?;
println!("{today} opens {opening:?}; a week: {in_a_week:?}; paid {:?} ago; read took {:?}", now.since(paid), haplak_db::LocalTime::now().since(started));
```

Output: `2026-12-18 opens ClusterTime(2026-12-19T09:00:00Z); a week: ClusterTime(2026-12-25T02:43:45.004Z); ...`.

The macro refuses a field whose name looks like a time (ending `_at`, `_ms`, `_us`,
`_secs` or `_timestamp`) but whose type is an integer. Use one of the types above, or
mark it `#[not_a_time]`. It also refuses clock types that other nodes can't trust:
`LocalTime`, `Instant`, `SystemTime`, and chrono, time or jiff date-times.

## 8. Watches

A watch delivers every change to a model's rows, in log order, from the next slot
applied. Make the watch *before* reading what it shows, so nothing falls between the two.
(A live page seldom needs one: haplak's `ctx.watch` has its `refresh` run when what it shows has
changed. Code that isn't a page has the same in [`db.stale()`](#knowing-only-that-something-has-changed).)

```rust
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
```

Output: `loan 4 made in slot 24`, and Ann's watch saw the same slot.

- `watch::<M>(range)` filters by primary key range. `watch_by(index, range)` filters by
  secondary key, and sees a row both entering and leaving the range.
- Events are `Inserted { slot, new }`, `Updated { slot, old, new }`, `Deleted { slot, old }`
  and `Lagged`. `.slot()` gives the slot (`None` for `Lagged`).
- `Lagged` means the watch missed changes: it fell more than `WATCH_CAPACITY` events
  behind (one transaction may write that many rows), or the node caught up from a snapshot,
  skipping slots. It's the watch's last event, so read afresh and make a new watch.
- A watch also ends (`None`, not `Lagged`) when the database stops.
- `watch_query(&query)` watches the rows a `query!` of whole rows gives, testing its `WHERE`.
- To take events: `next().await` (async), `blocking_next()`, `try_next()`, or
  `forward(f)`, which runs `f` on a task until it returns `false`.

### Watching a view, or what belongs to a row

A page showing a talk needs to know when its free seats change, and that happens in another
table. Watch the view, and read it again when it says so:

```rust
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
```

Output: `4 seats free`, then `member 3 booked 2`.

- A view's events are `ViewEvent::Changed { slot, keys }` and `ViewEvent::Lagged`. `Changed`
  gives the keys of the view's rows that differ, because the row itself changed, or one of its
  totals did. It carries no rows. However many rows a slot changed, it's one event.
- The range is of the view's model's keys, so bookings for other talks aren't delivered.
- `watch_belonging_to::<B>(..)` delivers the rows `belonging_to` would read (Q8), as ordinary
  events. It needs only an `Id`, so it can be made before the row it names is read.

### In async code

(See [section 11](#11-async-code).)

```rust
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
```

Output: `renamed Bradford Central to Bradford City`, then `closed Bradford City`.

### Knowing only that something has changed

Most code that watches doesn't want the rows: it wants to know when to read again. `db.stale()`,
on an `Arc<Database>`, gives a `Stale`, which says just that, about as many things as you like:

```rust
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
```

Output: `(3, 6), then (3, 6); anything more: false`.

- However many changes there are, they're told of once, so a `Stale` can't fall behind, and has no
  `Lagged`. A snapshot, or a transaction of any size, is a change like any other.
- It has `watch`, `watch_by`, `watch_belonging_to` and `watch_query`, as the database has.
  `changed().await` waits for the next change, and fails once the database has stopped;
  `try_changed()` doesn't wait.
- `stale.read(freshness, |tx| ..)`, or `read_async`, reads, and then watches whatever it read:
  joins, counts and totals too, and a "first N" only as far as it went. Each read takes the place
  of the one before. haplak's `ctx.select` is this, for a page.

## 9. Deadlines

A `#[deadline]` field makes a time something the database acts on. Give a handler for
the field's index. When the time passes, some node runs it in a write transaction:

```rust
db.on_deadline(LoanIndex::due_at, |tx, loan: Loan, now| {
    let late = now.since(loan.due_at.expect("due"));
    let days = late.as_secs() / 86_400;
    tx.insert_serial(|id| Fine { id, member: loan.member, loan: Id::of(&loan), pence: 20 * days as i64, issued_on: now.date(), paid_at: None, late_ms: late.as_millis() as u64 })?;
    tx.update(Loan { due_at: None, ..loan })?; // or it would run for ever
    Ok(())
})?;
```

Bob's loan was three days overdue, so it became a 60p fine within a moment.

The rules:

- `on_deadline` takes `&Arc<Database>`. Every node registers the same handlers as it starts.
- The handler must delete the row, or move the field later than `now` or to `None`.
  Otherwise its transaction is refused, as it would run for ever.
- Like any write closure, it may run more than once, so it must have no effects outside
  the database. Queue emails in a table, rather than sending them from a handler.
- Changing the field moves the deadline; deleting the row cancels it.
- One node runs each deadline. If that node dies, another does. While a majority is
  down, deadlines wait, then each runs once, however late.
- A failing handler is tried again after 1 s, then 2 s, and so on, up to an hour. Other
  rows don't wait for it.
- The cluster's `timing.floor_margin_ms` must be above 0 (it is by default). Otherwise
  agreed time stands still while nothing is written.

```rust
println!("failing: {:?}", db.failing_deadlines());
let held = db.hold_deadlines(); // none run until it's dropped: for an import in batches
drop(held);
```

## 10. Blobs

Files (photos, attachments) are kept beside the log, not in rows. A `#[blob]` field
holds a `Blob`: a content hash and a length.

```rust
let photo = db.upload(&b"\x89PNG...a small picture"[..])?; // a quorum holds it on return
db.write(|tx| {
    let ann: Member = tx.get(&1)?.ok_or(refused("no-such-member"))?;
    tx.update(Member { photo: Some(photo.clone()), ..ann }).map(|_| ())
})?;
let (len, mut file) = db.open_blob(&photo)?; // to stream
let mut bytes = Vec::new();
std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| Error::Storage(e.to_string()))?;
```

- `upload` takes any `Read`, and returns once a quorum of nodes holds the file.
- A blob that no committed row names is deleted after a while (the node's
  `blobs.incoming_hours`). One a row stops naming is deleted after `blobs.orphan_grace_minutes`.
- `open_blob` waits up to `BLOB_WAIT` for a blob this node doesn't hold yet. If it still
  hasn't arrived, the result is `Error::BlobMissing`.

## 11. Async code

`read` and `write` block. In async code (a web handler), use the `_async` versions on an
`Arc<Database>`. They run the closure on a blocking thread:

```rust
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
```

`read_blob_async` reads the whole blob into memory, so it suits small files. Stream large
ones with `open_blob` on a blocking thread.

## 12. Changing models: versions and migrations

The library's first release had a `Branch` without `town`, and a `Book` without
`subtitle` or the two extra indexes. Keep the old structs, under their old version
numbers, in a module of their own:

```rust
pub mod v1 {
    #[haplak_db::model(table_id = 1, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Branch {
        #[primary_key]
        pub code: String,
        pub name: String,
        pub opened_on: Date,
    }

    #[haplak_db::model(table_id = 2, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Book {
        #[primary_key]
        pub isbn: String,
        pub title: String,
        pub author: String,
        #[index]
        pub published: Date,
        pub pages: u32,
    }
}
```

The new code must say how it reads older rows (the `models()` function in
[section 3](#3-the-demonstration-schema)):

- `.upgrade::<v1::Branch, Branch>(town_of)?` gives a function from the old struct to
  the new one. Here, the town is the first word of the branch's name:

  ```rust
  fn town_of(old: v1::Branch) -> Branch {
      let town = old.name.split_whitespace().next().unwrap_or_default().to_string();
      Branch { code: old.code, name: old.name, opened_on: old.opened_on, town }
  }
  ```

- `.reads_older::<Book>()` says the new struct reads old rows as they are, because each
  new field has `#[serde(default)]`, or only the indexes changed.

Without one of these, `open` refuses a database that holds version 1 rows
(`Error::NoUpgrade`), so the problem shows as the node starts.

Old rows are upgraded as they're read. To rewrite them in the new format, and build the
new indexes, migrate after opening:

```rust
let db = Database::open(node(&dir, port), models()?, config.clone())?;
let branches = db.migrate_from::<v1::Branch, Branch>(town_of)?;
let books = db.migrate::<Book>()?;
println!("migrated {} branches and {} books", branches.rows, books.rows);
```

Output: `migrated 3 branches and 7 books`.

Until a new index has been built, queries on it return `Error::IndexBuilding`. Version
numbers only go up, and a table id is never reused.

A `#[sum]` is added in the same way: raise the version, and migrate. Until then, reading it
returns `Error::SumBuilding`. A new version can't change what an existing sum adds up, or how
it's grouped: give the changed one a new `name`. A bound added to a model doesn't hold for its
older rows until they have been migrated. A view stores nothing, so it can change at any time.

> **From haplak-db 0.4 to 0.5,** totals became wider ([section 3](#what-the-attributes-mean)).
> Writes also expire ([section 6](#when-the-majority-is-gone)), which the log records. Stored
> data and logs are read as they are, but stop every node and upgrade them together: an older
> node stops at the first write that a newer one makes.

## 13. Looking inside

### The data console

`Console` answers short text commands against a snapshot. It's useful for an admin page
or a REPL. It hides `#[secret]` fields always, and `#[export(skip)]` fields unless
`.show_hidden(true)` is set.

```rust
let snapshot = db.snapshot()?;
let console = Console::new(db.models(), &snapshot); // .show_hidden(true) for #[export(skip)]
for line in ["tables", "describe Member", "get Member 1", "last 2 Loan", "follow Loan 1 item", "belonging_to Book 978-0-14-000001 Item", "count Review stars 3", "describe TalkSeats", "get TalkSeats 1"] {
    let command = parse(line).map_err(Error::Invalid)?.expect("a command");
    println!("> {line}\n{}", console.answer(&command).map_err(Error::Invalid)?);
}
```

Part of the output:

```text
> describe Member
Member (table 3, version 1), 4 rows

field          type
-------------  ----------------------  -------------------
id             u64                     primary key, serial
email          String
name           String
card           Option<String>
home           names a Branch
referred_by    Option<names a Member>
phone          String                  left out of exports
password_hash  String                  secret
joined_at      AgreedTime
photo          Option<Blob>

index        over
-----------  ------------  ----------------------------------
email        lower(email)  unique
card         card          unique
home         home          names a Branch, on_delete restrict
referred_by  referred_by   names a Member, on_delete set_null
> get Member 1
id             1
email          ann@example.com
name           Ann Smith-Jones
card           C-0001
home           LDS-C  -> Branch LDS-C
referred_by    none
phone          (hidden)
password_hash  (secret)
...
> describe TalkSeats
TalkSeats (a view of Talk), 2 rows

field      type
---------  --------------  ----------------------------
id         u64             primary key, serial
branch     names a Branch
title      String
starts_at  ClusterTime
seats      u32
booked     u32             the total of Booking's seats
free       u32             worked out
...
```

The commands are `tables`, `describe`, `count`, `get`, `all`, `first`, `last`, `follow` and
`belonging_to`. (`tables` also lists `Sequence`, the internal table of serial counters.)
Three more take a query in `query!`'s language, with values written out rather than holes:
`select` shows the rows, `explain` says how they're read, and `rust` writes the `Tx` calls
that read them, with a parameter for each `{hole}` (`.crate_path("haplak::db")` makes it
name the crate as an app on haplak does).

The console knows only the views that `Models::view` has named (in `models()`,
[section 3](#3-the-demonstration-schema)). It lists, describes and queries them among the
tables. Nothing else needs `Models::view`: your code can read and watch any view.

### State and housekeeping

```rust
let file = std::fs::File::create(dump_to).map_err(|e| Error::Storage(e.to_string()))?;
let dumped = db.dump(file)?; // every row, and a hash of the whole state
let space = db.file_space()?; // whether compacting the file is worth it
let inventory = db.inventory()?; // formats, models, row counts: nothing from any row
```

| method | gives |
|---|---|
| `db.now()` | the cluster's time |
| `db.applied()` | the next slot and index this node will apply |
| `db.last_committed()` | the last slot committed |
| `db.stopped()` | why the applier stopped, if it has |
| `db.snapshot()` | a raw snapshot, for the console and the raw layer |
| `db.models()`, `db.schema()` | the models this code defined, and their schema |
| `db.inventory()` | what the file holds: formats, models and row counts |
| `db.dump(out)` | every row, with a header and a hash of the whole state |
| `db.file_space()` | the file's size, and how much of it is used |
| `db.node()` | the haplak-consensus node beneath |

Offline tools, for files whose node is stopped:

- `haplak_db::verify(&[files])` gives each file's position and full-state hash, and
  whether they agree. Run it across a cluster's nodes after stopping them.
- `haplak_db::dump::import_dump(dump, new_file)` builds a database file from a dump.
- `haplak_db::dump::state_hash` and `write_dump` work on a redb file directly.
- `haplak_db::file::compact_file` rewrites a file without its free pages.
- The `haplak-db` binary offers `haplak-db verify FILE...` and `haplak-db compact-file FILE...`.

## 14. The raw layer

Below the typed API is a byte-level one, for tools that work with rows as JSON
(exporters, importers, admin tools). `Models::row_json` reads any stored row as the
current version's JSON, but with each `u128` and `i128` as a string of digits (a
`serde_json::Value` holds no integer beyond 64 bits), as `ModelCodec::put_json` reads them
back. `RawTx` builds a transaction from raw keys and values, and
`submit` sends it under a key of your choosing:

```rust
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
```

haplak-consensus never applies one key twice, so submitting the same envelope again
under the same key learns the first attempt's outcome. Unlike a `write`, a submitted envelope
never expires, so one sent without a majority may still commit once there is one, unless
you give it a time with `envelope.until(ms)`. You must supply the index keys
yourself, and for a model with sums, each row's value for them (`raw.declare_sums(..)`). The
typed API does both for you.

## 15. Stopping

```rust
db.stop()?; // from any shared handle: deadlines, then the applier; reads still work
let db = Arc::into_inner(db).expect("the last handle");
db.shutdown()?; // a last durable commit, then the node stops
let copy = dir.join("copy.redb");
haplak_db::dump::import_dump(&dir.join("library.dump"), &copy).map_err(|e| Error::Storage(e.to_string()))?;
let verified = haplak_db::verify(&[dir.join("db.redb"), copy]).map_err(Error::Storage)?;
println!("{}", verified.report());
```

Output: `agree: all 2 databases are at slot 33 with identical contents`.

- `stop()` works through a shared handle, for a server whose handlers still hold the
  database. Stopping twice is harmless.
- `close()` stops the applier and returns the node, still running. The migration
  example uses it to reopen with new models.
- `shutdown()` stops both.

## 16. Errors

| variant | when |
|---|---|
| `Refused(message)` | your closure returned `refused(..)` |
| `AlreadyExists` | `insert` of a key that exists |
| `NotFound` | `update` or `delete` of a key that doesn't exist |
| `UniqueViolation` | a unique index would hold two rows with one key |
| `ForeignKeyViolation` | a `Ref` names a row that doesn't exist |
| `Referenced` | a delete is refused by a restricting reference |
| `BelowSum` | the write would leave a row below its bound (`#[at_least(..)]`) |
| `AboveSum` | the write would leave a row above its bound (`#[at_most(..)]`) |
| `SumOverflow` | a total would be more than its type can hold: not before 2^48 rows ([section 3](#what-the-attributes-mean)) |
| `Conflict` | the write still conflicted after `max_retries` runs |
| `NoMajority` | this node can't reach most of the others: nothing was saved ([section 6](#when-the-majority-is-gone)) |
| `OutcomeUnknown { key }` | the majority was lost while the write was being decided, or it took longer than `write_timeout_ms`: look before trying again |
| `TooLarge(bytes)` | a transaction over `MAX_COMMAND_BYTES` |
| `IndexBuilding`, `SumBuilding` | a query on an index, or a sum, still being built |
| `NoUpgrade`, `SchemaMismatch` | at `open`: rows this code can't read, or a model that changed without a new version |
| `UnknownModel`, `TableIdClash`, `UndefinedReference`, `AmbiguousReference`, `Unresolved` | models defined wrongly, or a `belonging_to` that can't tell which field |
| `ReadOnly` | a write inside a `read` |
| `BlobMissing` | `open_blob` timed out |
| `Encode`, `Decode`, `Invalid`, `Storage`, `Format`, `LogFormat`, `Node`, `Stopped` | lower-level failures |

`Error::message()` returns `Some(Message)` for the errors a person's action can cause:
`Refused`, `ForeignKeyViolation`, `Referenced` and `BelowSum`. It returns `None` for the
others.

## 17. What can't be done efficiently yet, and recommendations

haplak-db is honest about cost: every query names an index, and reads what it returns.
The flip side is that anything the indexes can't answer becomes a loop in your code.
These are the patterns from this guide that cost more than they should, roughly most
costly first, each with a suggested API.

### 17.1 Joins are N+1 lookups

Q34 reads each loan, then follows its item, then the item's book: 1 + 2N point reads.
Each is a B-tree lookup, which is fast locally. But within a write, each one adds to the
read set, and the code has no way to say "these together".

`query!`'s `JOIN` (Q40) writes the same loop, one lookup per row, so it costs the same.

*Recommendation:* a batch get, `tx.get_many::<M>(keys) -> Vec<Option<M>>`, and
`tx.follow_all(&[Ref<M>]) -> Vec<M>`, sorted by key so the reads are sequential. Later,
`tx.all_by_with(index, key, |row| &row.item)` could return `(row, followed)` pairs.

### 17.2 Totals must be declared, and are only sums

`sum_by`, `count_by` and `min_by` read one number (Q21, Q27, Q30), but only what a `#[sum]` or
an index already keeps. A total you didn't foresee reads every row it adds up, until you add
the sum in a new version. An average is a sum over a count.

A view shows only sums, and only those grouped by a reference to its model. To show a count,
keep a sum of a function that returns 1. A view's own fields aren't indexed, so "the talks
with a free seat" (Q41) tests each talk in turn.

*Recommendation:* `#[count(..)]` on a view's field, from the count that the reference's index
already keeps.

### 17.3 `OR` and `IN` sort in memory, and indexes don't intersect

Q35 runs two ranges and merges them by hand, sorting in memory. `query!`'s `IN` (Q40) on an
indexed field reads each key's range for you, but with an `ORDER BY` it still sorts them in
memory, reading every row before giving the first. An `OR` is only a filter: it never chooses what's read.
Filtering on two separately indexed fields (overdue *and* at Leeds Central) needs a
multi-field index made ahead of time, or a scan of one index with a filter.

*Recommendation:* `tx.range_by_any(index, [range1, range2])`, which merges results in
index order, so paging still works. Longer term, an intersection of two `only(..)` sets
over their shared primary-key order: `tx.both(LoanIndex::member.only(&m), LoanIndex::item.only(&i))`.

### 17.4 Filters on fields that aren't indexed read whole ranges

`paid_at.is_none()` in Q36 is checked in Rust after reading every row. An optional index
leaves out `None`, so "fines not yet paid" can't be indexed directly, and there's no
"rows where this is `None`" query.

*Recommendation:* let `optional` indexes choose to keep `None` (`index(optional = "keep_none")`)
so that `all_by(FineIndex::paid_at, &None)` works. Also document the computed-index idiom
(`by = Fine::unpaid -> Option<()>`) as the standard way to make a "filtered index".

### 17.5 `DISTINCT` needs an index on the field alone

Q37 reads every book to find four authors. `count_each` (Q29) gives the distinct keys of an
index with their counts, without reading a row, but `author` is indexed only together with
`published`, so its groups are pairs.

*Recommendation:* `tx.distinct_by(index, range) -> Vec<I::Key>`, which would also take the
first field of a multi-field index, skipping from one author to the next.

### 17.6 Whole rows, always

Every query decodes whole rows, including long text and the postcard-or-JSON decode
cost, even when only a title is wanted. A list page of 50 reviews decodes 50 review
texts. A `query!` that selects fields decodes whole rows too, and picks the fields from them.

*Recommendation:* covering indexes (`index(fields(author), include(title, published))`)
with `tx.keys_by(index, range) -> Vec<(I::Key, M::Key)>` and
`tx.covered_by(index, range) -> Vec<Covered>`. Even `keys_by` alone would make
existence checks and `distinct` cheaper.

### 17.7 Results are `Vec`s, and there's no offset

`all`, `range` and `range_by` load the whole result into memory. A large export must
page by hand with `after`. "Page 7 of 20" isn't possible without reading the first six
pages, though `after`/`before` (Q19, Q20) is the better UI pattern anyway.

*Recommendation:* `tx.iter_by(index, range) -> impl Iterator<Item = Result<M>>` for reads,
with `take_while` stopping the read early. In writes it would record only the range
actually consumed, which also narrows conflicts (17.8).

### 17.8 Long range reads in writes conflict broadly

A page of at most 100 rows conflicts only if the rows it returned would change, and so do the
rows with one key ([section 5](#5-queries)). Anything longer (`all`, `range`, `range_by`)
conflicts with any write to its model, wherever the row is. So does a page of a model that the
same write has already changed.

*Recommendation:* let `range` and `range_by` record the rows they found when there are few, as
`all_by` does. Add a `tx.peek(..)` family of reads that aren't recorded, for writes that
accept a stale answer, clearly named as unsafe for invariants.

### 17.9 No bulk update or delete

Deleting every returned loan older than a year means reading them all, then deleting
each, in batches under 1 MiB, with `hold_deadlines` held if deadlines are involved.

*Recommendation:* `tx.delete_range::<M>(range)` and `tx.delete_by(index, range)`, applied
by every node from the range alone (so the command stays small), with references
handled as single deletes are. And a helper on `Database` that runs a closure over
pages of a range, one write each: `db.write_in_batches(range, page, |tx, rows| ..)`.

### 17.10 References inside a list can't be queried directly

If a row holds a `Vec` of `#[haplak_db::embedded]` structs, the `Ref`s in them are checked,
and `belonging_to` finds the rows that hold them. But there is no index constant for a nested
path, so those rows can't be counted with `count_by`, or paged. A sum can't add up a field
inside a list, except through a function of the whole row. And each change to the list
rewrites the row, so two writers changing different entries conflict.

A table for the list, as `ReadingListEntry` is, has none of these limits, which is why this
guide [recommends it](#one-value-in-each-field).

### 17.11 Small ergonomic gaps

- **Read, change, write** is three lines with a `refused("no-such-..")`:
  `tx.update_with::<M>(key, |row| ..)` would return `NotFound` itself.
- **Making a `Ref` from a key** needs a read (`Ref::of(&tx.get(..)?)`). That's right for
  safety, but a `tx.reference::<M>(key) -> Result<Ref<M>>` would read and check in one
  call, and the seed code would lose a dozen closures.
- **String-prefix ranges** (Q10) need the successor trick. A `prefix("978-0-14-")` range
  helper for `String` keys would avoid it.
- **`AgreedTime` in a returned row** says "not agreed yet" (section 6). `insert` and
  `insert_serial` could return the row with the commit's time filled in.
- **Changing an index** needs a new model version and a migration, even though no row's
  bytes change. A "re-index only" path that doesn't bump the row version would make
  adding indexes in production cheaper.

### Summary

| need | today | suggested |
|---|---|---|
| join | N+1 `follow`s, or a `query!` `JOIN` | `get_many`, `follow_all` |
| sum, average | `#[sum]`, declared beforehand; an average is a sum over a count | done |
| count in a view | a sum of a function that returns 1 | `#[count(..)]` |
| `OR` / `IN` | several ranges, merged by hand; `query!`'s `IN` sorts them in memory | `range_by_any` |
| filter on an unindexed field | read and filter | keep-`None` optional indexes; documented filtered indexes |
| `GROUP BY` | `tx.count_each`, `tx.sum_each`, or `query!`'s `GROUP BY` | done |
| `DISTINCT` | `tx.count_each`, over an index on the field alone | `distinct_by` |
| projections | decode whole rows | `keys_by`, covering indexes |
| large results | `Vec`, page by hand | iterators |
| narrow conflicts | pages, and rows with one key; longer ranges conflict with any write | record short ranges as rows |
| bulk changes | loop in batches | `delete_range`, `write_in_batches` |
| references in lists | a table for the list | done |
