# haplak-pop3

POP3 for Rust servers (RFC 1939): letting older mail apps fetch the inbox, and delete what they have fetched.

Commands are parsed, and each session's list of messages is kept, in `pure/`, which does no IO and reads no clock. A thin driver runs it over tokio. Where the mail is kept, and who may log in, are left to you. It's part of [Haplak](https://github.com/fadedbee/haplak), but needs nothing else of it.

## Serving

Implement two traits. `Server` logs people in and gives each connection a `Maildrop`; the `Maildrop` lists the inbox's messages, gives each one's bytes, and at `QUIT` deletes those marked, and marks read those fetched.

```rust
haplak_pop3::serve(stream, client_ip, Tls::Implicit(rustls_config), &Config::default(), Timeouts::default(), &server).await?;
```

- **`Tls::Implicit`** is for port 995, **`Tls::Starttls`** for 110. `USER`, `PASS` and `AUTH` are refused before TLS, and neither `USER` nor `SASL` is advertised.
- **Each message needs a UID** that no other message will ever have (up to 70 printable ASCII characters): mail apps remember which they have fetched by it.
- **A session's list is fixed when it begins.** Messages that arrive later wait for the next session; one deleted elsewhere is answered with an error.
- **Nothing is deleted** unless the client says `QUIT`. A connection that drops deletes nothing.
- **`Maildrop::still`** is asked before each command. Say no when a password has been taken back, and the connection ends.

## Commands

`USER`, `PASS`, `AUTH PLAIN` (with or without an initial response), `STAT`, `LIST`, `RETR`, `DELE`, `NOOP`, `RSET`, `TOP`, `UIDL`, `CAPA`, `STLS`, `UTF8` and `QUIT`, with response codes (RFC 2449's `AUTH`, `SYS/TEMP` and `SYS/PERM`). `APOP` isn't offered: it needs passwords kept in a form that can be read back.

## Testing

`cargo test` runs the pure code's unit tests, then a client written by hand against an inbox kept in memory, over plain TCP, STLS (with a command sent before the handshake, which must be ignored) and TLS. With Python 3 installed, Python's `poplib` fetches and deletes through it too.

## Licence

MIT or Apache-2.0, at your choice.
