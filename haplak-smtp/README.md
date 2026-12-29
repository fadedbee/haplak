# haplak-smtp

SMTP for Rust servers and clients: receiving mail from other servers and from mail apps, and sending it to a domain's own servers or through a relay.

The protocol is in `pure/`, as state machines that do no IO and read no clock. Thin drivers run them over tokio. What to accept, where to keep it, how to look up DNS and when to try again are left to you. It's part of [Haplak](https://github.com/fadedbee/haplak), but needs nothing else of it.

## Receiving

Implement `server::Handler`, whose methods say yes, or no with any reply, to each sender, recipient and message. One handler serves one connection.

```rust
let config = Config { hostname: "mx.example.com".into(), kind: Kind::Relay, max_size: 50 << 20, max_recipients: 100, starttls: false };
haplak_smtp::server::serve(stream, Tls::Starttls(rustls_config), config, Timeouts::default(), &mut handler).await?;
```

- **`Kind::Relay`** is for other mail servers (port 25): nobody can log in.
- **`Kind::Submission`** is for people's mail apps (465 and 587): they must log in, over TLS, before anything else.
- **Extensions:** `PIPELINING`, `SIZE`, `8BITMIME`, `SMTPUTF8`, `ENHANCEDSTATUSCODES`, `DSN`, `CHUNKING`, `STARTTLS`, and `AUTH` with `PLAIN` and `LOGIN` (which some versions of Outlook need).

Whatever your handler does:

- `AUTH` is neither offered nor taken before TLS, or on a relay port.
- Nothing sent in plain text before a STARTTLS handshake has any effect after it.
- A message ends only at `CRLF . CRLF`, and one with a bare `CR` or `LF` is refused, so a second message can't be smuggled in the first.
- Clients that make too many errors, or guess at too many recipients, are sent away.

## Sending

```rust
let client = Client::new("node1.mail.example.com");
let sent = client::deliver(&client, &hosts, policy.as_ref(), &Envelope::new(from, to, &message), &[&message]).await;
```

- **`deliver`** tries each of a domain's servers in turn. `pure::route::servers` puts MX records in order, and knows about domains that have none and those that refuse all mail. With an MTA-STS policy to enforce, only the servers it names are used, over TLS, with a good certificate. **Without one, neither secrecy nor the server's identity is assured:** TLS is used if offered, whatever the certificate, and the message goes in plain text if there's no TLS or it fails, as is usual between mail servers. For domains that must have TLS and publish no policy, write a `Policy` yourself and pass that.
- **`relay`** sends through a mail provider, checking its certificate and logging in.
- Both give a reply for each recipient. `Reply::is_permanent` says whether trying again could help.

## Also in `pure/`

| Module | What |
|---|---|
| `address` | Addresses. An odd local part is quoted when written, so it can't add to a command |
| `dsn` | Bounces and delay notices (RFC 3464) |
| `srs` | Forwarding addresses that lead bounces back (SRS) |
| `mta_sts` | MTA-STS records and policies (RFC 8461) |

## Testing

- `cargo test` runs the state machines against scripts and nonsense, and our client against our server. With [swaks](https://www.jetmore.org/john/code/swaks/) installed, it sends to our server in nine ways.
- `cargo test --test interop -- --ignored` needs Docker. It runs Postfix in a container, sends mail to it and through it, and receives mail from it.

Commands are parsed by [smtp-proto](https://crates.io/crates/smtp-proto), from Stalwart Labs.
