```{=latex}
\appendix
```

# Rust for Web Developers

This appendix is for readers who know web development and a little Rust. It covers the Rust
the book uses, in the order you'll meet it, each with the chapter where it first matters. It
isn't a course in Rust: *The Rust Programming Language* ("the Book", free online) is that,
and its chapters 4 to 10, 13 and 16 cover everything here in depth.

## Ownership, Borrowing and Sharing

Every value in Rust has one *owner*, the variable or field holding it, and is freed when its
owner goes away. Passing a value to a function *moves* it: the caller can't use it again.
To let a function look at a value without taking it, you lend it: `&product` is a shared
*borrow* (read only, and any number may exist at once), `&mut product` an exclusive one (it
may change the value, and nothing else may touch it meanwhile). The compiler checks every
borrow, which is what makes Rust programs free of data races without a garbage collector.

You see this in every live view (Chapter 2): `render(&self, ..)` borrows the page to read it,
while `handle_event(&mut self, ..)` borrows it exclusively, because an event changes it. A
template can't change the page it's drawing; the compiler won't let it.

Some values must be shared by many owners at once: the shop's database, used by every page
and every request on every thread. `Arc<T>` (an *atomically reference-counted* pointer) does
that: `Arc::clone(&db)` makes another handle to the same database, cheaply, and it's freed
when the last handle goes. The shop's state is an `Arc<App>` (from Chapter 3), and every
page reaches the database through it.

`.clone()` elsewhere makes a full copy. In handler code it's usually the simplest way out of
a borrowing error, and for a string or a small struct it costs almost nothing.

## Structs, Enums, `Option` and `Result`

A `struct` is a record, and the shop's models are structs (Chapter 3). An `enum` is a value
that is one of several variants, each with its own data: `Freshness::Local` or
`Freshness::Latest` (Chapter 4), a refusal or a redirect.

Rust has no `null`. A value that may be missing is an `Option<T>`: `Some(value)` or `None`.
An operation that may fail returns `Result<T, E>`: `Ok(value)` or `Err(error)`. The compiler
makes you handle both cases, which is why so much of the shop's code is about them:

- `?` after an expression returns the error to the caller at once, if there is one, and
  otherwise unwraps the value;
- `let Some(x) = .. else { .. };` unwraps an `Option`, or runs the `else` block (which must
  leave the function);
- `.unwrap_or(default)`, `.map(..)` and their kin transform them without a `match`.

Here are several of them in the shop's basket (Chapter 6):

```{.rust include="ch22/src/baskets.rs" anchor="add"}
```

1. Made before the closure, which captures `basket` (below).
2. `&product` and `&basket` lend, to `Id::of` and `Ref::of`; `basket.clone()` gives a copy
   away, and `?` passes on any error from the database.
3. `found` is an `Option`: the line already there, or `None`. `one_more` takes either, and
   gives the line to write.
4. `.await` waits for the write, without blocking the thread (below).

The `return Err(..)` in the middle is a refusal: the transaction returns an error, and
nothing is written.

## Traits and Generics

A *trait* is a set of methods a type promises to have, as an interface or a protocol is in
other languages. `LiveView<App>` is a trait: a page is any struct that implements `mount`,
`render` and, if it wants, `handle_event` and the rest (Chapter 2). `Model` is another: what
`#[haplak::model]` implements for a struct (Chapter 3).

A *generic* function or type works for any type with the traits it names. haplak-auth's pages
are `impl<S: HasAuth> LiveView<S>`: they work in any app whose state can say where its users
are (Chapter 7), and the shop's `App` implements `HasAuth` with one method. The compiler makes
a copy of the generic code for each type it's used with, so generics cost nothing at run
time.

## Closures, and Why a Transaction's May Run Twice

A *closure* is an anonymous function that can use the variables around it: `|tx| { .. }`. A
closure *captures* what it uses, by borrowing it or, with `move`, by taking it. The traits a
closure implements say how often it may be called:

- `FnOnce`: at most once (it may give away what it captured);
- `FnMut`: any number of times, one at a time (it may change what it captured);
- `Fn`: any number of times, even at once.

`db.read` takes an `FnOnce`: a read runs once. `db.write` takes an `FnMut`, because a
transaction that conflicts with another is run again on fresh data (Chapter 6). That's why
the basket's closure above writes `basket.clone()`: it may run twice, so it mustn't give
away the `basket` it captured. And it's why a transaction's closure must have no side effects
(Chapter 3): sending an email from inside it might send two.

## `async` and `.await`

A web server waits most of the time: for the network, the disk, other nodes. Rust's `async`
lets one thread juggle thousands of such waits. An `async fn` returns a *future*, a task that
does nothing until it's awaited; `.await` waits for it, letting the thread run other tasks
meanwhile. *Tokio*, the runtime haplak uses, runs the futures on a few threads.

The rule that matters: never block inside `async` code. Haplak's database calls come in two
kinds for that reason. `db.read` and `db.write` block their thread until the cluster
answers, which is right in a test, or as the router fills the catalogue (Chapter 3). In a
page or a handler, use `db.read_async` and `db.write_async`, which run the blocking work
elsewhere and give back a future. A live view's callbacks are `async fn`s, behind the
`#[haplak::async_trait]` macro, because Rust's traits couldn't always have async methods.

## Macros: Code That Writes Code

A *macro* runs at compile time and writes Rust for you. Haplak's do the repetitive and the
checkable:

- `#[haplak::model(table_id = 1, version = 1)]` (an *attribute macro*) writes a struct's
  `Model` implementation: its table, keys and indexes (Chapter 3).
  `#[haplak::db_view(of = Product)]` writes how to read a product with its totals beside it
  (Chapter 6).
- `#[derive(haplak::Template)]` (a *derive macro*) compiles a `.heex` template into Rust
  that renders it, checking each expression's type and each field's name (Chapter 2).
- `haplak::msg!("app-sold-out")` and `t("..")` in templates check that the message exists
  in every language, with the arguments given (Chapter 2, Chapter 17).
- `haplak::routes!` checks every path, and gives each route a function for its links
  (Chapter 2).
- `#[derive(Serialize, Deserialize)]` (serde) and `#[derive(clap::Args)]` write JSON and
  command-line parsing (Chapters 3 and 19).

So a misspelt message, a missing template field or a route with the wrong arguments is a
build error, with the file and line, rather than a blank on a page in production.

## Modules, Crates and Cargo

A *crate* is a library or a program; the shop's is both: `src/lib.rs` is the library (its
models, pages and router), and `src/main.rs` a five-line program running it, so the tests in
`tests/` can start the library too (Chapter 2). A *module* is a file or a `mod` block;
`pub` makes an item visible outside its module. Cargo builds, tests and fetches dependencies,
from `Cargo.toml`, where *features* turn optional parts on (`tls`, `export`; Chapters 15 and
20).

The shop keeps its pure rules in `src/pure/` (Chapter 3): functions of their arguments,
tested in microseconds. The compiler doesn't enforce that, but Clippy and `haplak check-pure`
do, because it's what makes a transaction safe to run twice and a rule cheap to test.

## Where Each First Matters

| Rust | First matters in |
|---|---|
| `&self`, `&mut self`, borrowing | Chapter 2 (a live view) |
| `#[derive]`, attribute macros | Chapter 2 (templates), Chapter 3 (models) |
| `Option`, `Result`, `?` | Chapter 3 (reading and writing) |
| Closures, `FnOnce` and `FnMut` | Chapter 3 (transactions), Chapter 6 (retries) |
| `Arc`, shared state | Chapter 3 (the shop's state) |
| `async`, `.await`, blocking | Chapter 2 (a live view's callbacks), Chapter 3 (filling the catalogue) |
| Traits and generics | Chapter 7 (`HasAuth`) |
| Modules, `pub`, features | Chapter 2, Chapter 15 |
| Enums | Chapter 3 (`Freshness`), Chapter 6 (a page's `Refusal`) |
