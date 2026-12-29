# haplak-imap

IMAP for Rust servers: letting people's mail apps read, flag, file and search their mail, and hear at once when it changes.

The session's bookkeeping (sequence numbers, what the client has been told, searching, and each message's structure) is in `pure/`, which does no IO and reads no clock. A thin driver runs it over tokio. Where the mail is kept, and who may log in, are left to you. It's part of [Haplak](https://github.com/fadedbee/haplak), but needs nothing else of it.

## Serving

Implement two traits. `Server` logs people in and gives each connection a `Store`; the `Store` lists mailboxes, gives messages and their flags, and makes the changes asked for.

```rust
let config = Config { append_limit: 50 << 20, plain_login: false };
haplak_imap::serve(stream, client_ip, Tls::Implicit(rustls_config), &config, Timeouts::default(), &server).await?;
```

- **`Tls::Implicit`** is for port 993, **`Tls::Starttls`** for 143. Nobody can log in before TLS: `LOGIN` and `AUTHENTICATE PLAIN` are refused, and `LOGINDISABLED` is advertised.
- **Mailbox names** reach the store in UTF-8, with `/` between their parts, whether the client sent modified UTF-7 or (after `ENABLE UTF8=ACCEPT`) UTF-8.
- **Mailboxes are known by their UIDVALIDITY** once open, so a store should never give two mailboxes the same one.
- **`Store::room`** is asked before a client is told to send a large literal (a message to append). Return something that gives the room back when it's dropped, or `None` to refuse. It always has room unless you implement it, so a public server should.
- **`Store::changed`** resolves when the account may have changed. `IDLE` waits on it, and every command asks `Store::changes` what happened since the client last heard, so changes made by other connections, or other programs, are told as RFC 3501 asks (never an expunge during `FETCH`, `STORE` or `SEARCH`).
- **`Store::still`** is asked before each command. Say no when a password has been taken back, and the connection ends.
- **Modseqs** are the store's: one number that grows with every change will do. `CONDSTORE` and `QRESYNC` are built on them.

## Extensions

`IMAP4rev1` with `LITERAL-`, `SASL-IR`, `ID`, `ENABLE`, `IDLE`, `NAMESPACE`, `UNSELECT`, `CHILDREN`, `SPECIAL-USE`, `UIDPLUS`, `MOVE`, `CONDSTORE`, `QRESYNC`, `QUOTA`, `APPENDLIMIT` and `UTF8=ACCEPT`. `SORT`, `THREAD`, `ESEARCH`, `BINARY` and `COMPRESS` aren't offered yet; neither is IMAP4rev2, which needs some of them.

## Limits

- Answers are sent as they're made, so a large `FETCH` holds little more than one message at a time. A client that stops reading is sent away after 60 seconds without progress (`Timeouts::write`).
- A literal larger than the append limit is refused with `[TOOBIG]` before the client sends it. A non-synchronising literal (`LITERAL-`) may be 4096 bytes at most; a client that sends a larger one is sent away, as it can't be stopped.
- A command may be 64 KiB long, and one literal in it longer than that if there's room (`Store::room`). Without room it's refused with `[LIMIT]`, before the client sends it.
- Before anyone has logged in, a command may be 8 KiB, literals included, and logging in may take 60 seconds in all (`Timeouts::login`).
- A client that stops in the middle of a command is sent away after 60 seconds (`Timeouts::command`).
- A LIST pattern may be 1024 bytes long.
- Three wrong passwords end a connection. The store decides on lockouts, and says so with `Refused::LockedOut`.

## Testing

`cargo test` runs the pure code's unit tests, then a client written by hand against an account kept in memory, over plain TCP, STARTTLS and TLS. With Python 3 installed, Python's `imaplib` reads, files and searches mail through it too.

Commands are parsed, and responses written, by [imap-codec](https://crates.io/crates/imap-codec), by Damian Poddebniak. Messages are read by [mail-parser](https://crates.io/crates/mail-parser), from Stalwart Labs.

## Licence

MIT or Apache-2.0, at your choice.
