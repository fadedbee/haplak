# haplak-jmap

JMAP for Rust servers (RFC 8620 and RFC 8621): letting mail apps and webmail read, file, search and send mail over HTTPS, with push over EventSource or a WebSocket (RFC 8887).

Requests are parsed, result references resolved, filters, sorts and patches applied, and messages built and taken apart, in `pure/`, which does no IO and reads no clock. A thin layer of axum routes serves it. Where the mail is kept, and who may log in, are left to you. It's part of [Haplak](https://github.com/fadedbee/haplak), but needs nothing else of it.

## Serving

Implement two traits. `Server` logs people in (with HTTP Basic authentication) and gives each request a `Store`; the `Store` lists mailboxes and emails, says what changed since a state, files, flags, imports and deletes, keeps uploads, and hands messages on to be sent.

```rust
let app = axum::Router::new().merge(haplak_jmap::routes(Arc::new(server), Config::default()));
```

The routes are `/.well-known/jmap`, `/jmap/session`, `/jmap/` (the API), `/jmap/upload/{account}/`, `/jmap/download/{account}/{blob}/{name}`, `/jmap/eventsource/` and `/jmap/ws`.

- **Serve it over HTTPS only.** Passwords come with every request. `Config::scheme` says how the session's URLs start.
- **Ids are yours,** as long as they're made of the characters RFC 8620 allows. The store decides what a blob id means, and must refuse one that isn't the account's.
- **One state string** covers every kind of object: a store with a single counter of changes (an IMAP modseq, say) needs nothing more. `/changes` is answered from the store's `changes`; give `Problem::CannotCalculateChanges` for a state too old to say.
- **`queryChanges` isn't offered.** Every `/queryChanges` call answers `cannotCalculateChanges`, and clients query again.
- **Each email is in one mailbox** (`maxMailboxesPerEmail` is 1), as in IMAP. Keywords are kept in lower case.
- **Drafts are built here** from `Email/set`'s properties (encoded words, quoted-printable, base64 attachments, and multipart/alternative, related and mixed), and handed to `Store::append` as a message.
- **`EmailSubmission/set`** passes the message (without its `Bcc`) and its envelope to `Store::submit`. Submissions aren't kept: `EmailSubmission/get` lists none, and `undoStatus` is always `final`. `onSuccessUpdateEmail` and `onSuccessDestroyEmail` work.
- **Push** waits on `Store::changed`, and asks `Store::still` every `Config::check_every`, so a password taken back ends the connection.
- **Limits** (sizes of requests and uploads, calls per request, objects per get and set) are in `Limits`, and in the session for clients to read.
- **Four requests and four uploads at once** are allowed for each account, over HTTP and WebSockets together (`max_concurrent_requests` and `max_concurrent_upload`). Another waits up to `Config::wait_for_turn` (5 seconds), then is refused with the `limit` error. A client that stops sending, or reading a long answer, is given up after `Config::stalled` (60 seconds).
- **A request's whole answer** may take 32 MiB (`Limits::max_response_bytes`), counted as it's made, with back references. A call that would go past that answers `requestTooLarge`, and the others are answered. A client asks for fewer emails, or gives `maxBodyValueBytes`.

## Capabilities

`core`, `mail`, `submission`, `quota`, `vacationresponse` and `websocket`. Other registered capabilities (`mdn`, `contacts`, `calendars`, `sieve` and the rest) may be named in a request's `using`, as some clients always name them, but their methods are unknown. Web push (`PushSubscription`) isn't offered: the server would have to fetch whatever URL a client gave it.

## Methods

`Core/echo`; `Mailbox/get`, `/query` (with `sortAsTree`), `/set` and `/changes`; `Thread/get` and `/changes`; `Email/get` (with header forms, body parts and values), `/query` (with filters, sorts and `collapseThreads`), `/set`, `/import` and `/changes`; `SearchSnippet/get`; `Identity/get` and `/changes`; `EmailSubmission/get`, `/query` and `/set`; `Quota/get`, `/query` and `/changes`; `VacationResponse/get` and `/set` (its one `singleton` can be updated, not made or destroyed).

## Testing

`cargo test` runs the pure code's unit tests, then requests against a store kept in memory: the session, refused requests, mailboxes, emails (queries, references, threads, snippets, downloads, patches and changes), imports, drafts and submissions, EventSource and WebSocket push, and [jmap-client](https://crates.io/crates/jmap-client) logging in and filing mail.

## Licence

MIT or Apache-2.0, at your choice.
