//! The demonstration schema: a small lending library.

use haplak_db::{AgreedTime, Blob, ClusterTime, Date, ExternalTime, Id, Ref};
use serde::{Deserialize, Serialize};

// ANCHOR: branch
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
// ANCHOR_END: branch

// ANCHOR: book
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
// ANCHOR_END: book

// ANCHOR: member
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
// ANCHOR_END: member

// ANCHOR: item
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
// ANCHOR_END: item

// ANCHOR: loan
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
// ANCHOR_END: loan

// ANCHOR: reading_list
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
// ANCHOR_END: reading_list

// ANCHOR: fine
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
// ANCHOR_END: fine

// ANCHOR: review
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
// ANCHOR_END: review

// ANCHOR: talk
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
// ANCHOR_END: talk

// ANCHOR: views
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
// ANCHOR_END: views

/// Version 1 of the models that changed, as the first release stored them.
pub mod v1 {
    use haplak_db::Date;
    use serde::{Deserialize, Serialize};

    // ANCHOR: v1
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
    // ANCHOR_END: v1
}
