# haplak-tls

TLS for webservers that embed a [QuePaxa](../haplak-consensus/README.md) node. Each node of the cluster keeps its own certificate from Let's Encrypt (or any ACME server), proves control of its names through the cluster's own DNS, and serves HTTPS with it. It needs no certbot, no DNS provider credentials and no shared secret.

Haplak apps use it (the `tls` feature of `haplak`); any other webserver that embeds haplak-consensus can too.

## How it works

- **A certificate for each node.** Each node has its own ACME account key, certificate key and certificate. No key ever leaves its node, and nothing goes into the replicated log. Each certificate carries the shared names (such as `www.cluster.example.com`) and the node's own name (`node3.cluster.example.com`).
- **Distinct sets of names.** Including the node's own name gives every node a different set of names. Let's Encrypt limits certificates for the *same* set of names to 5 a week, so without it a cluster of more than five nodes could not all renew in the same week.
- **DNS-01 through the cluster's DNS.** Every node is an authoritative server for the cluster's zone, and the ACME server may ask any of them (Let's Encrypt asks from several places at once). So a node's challenge records must be served by every node.
  - The node hands its records to haplak-consensus ([`NodeHandle::set_txt`](../haplak-consensus/README.md#short-lived-txt-records)), which shares them with every peer in short-lived peer messages. No log entries are used.
  - The node asks the ACME server to validate only once every node holds them. After `dns_wait_ms`, every *functioning* node holding them is enough.
  - Afterwards it withdraws them, and in any case they expire on their own.
- **Renewal.** When the ACME server offers ACME Renewal Information (RFC 9773), the node renews at a random moment in the window the server suggests. It checks the window at least every 6 hours, so an early renewal the server asks for, say before a revocation, is noticed. Without ARI, it renews two thirds of the way through the certificate's lifetime, which keeps working as Let's Encrypt shortens lifetimes. A changed set of names, or a certificate from another ACME server (staging, before production was chosen, say), triggers a new order at once. The certificate held is served until the new one arrives.
- **Delivery.** A new certificate is used from the next TLS handshake, with no restart. It is also written to `fullchain.pem` and `privkey.pem` for other servers, and an optional deploy hook is run.
- **Failures.** A failed order is retried after `retry_ms` (10 minutes by default), with the wait doubling each time up to a day. Failed validations count against Let's Encrypt's limit of 5 an hour per name. The reason is logged with the ACME server's own explanation, for example `www.cluster.example.com: No TXT record found`.

## Requirements

- The node's config has a `dns` object, and the cluster's zone is delegated to its nodes (see haplak-consensus's [DNS delegation](../haplak-consensus/README.md#delegation)). The ACME server must be able to reach them on port 53.
- **Names inside the zone** (`www.cluster.example.com`, `*.cluster.example.com`) need nothing more.
- **Names outside the zone** (`www.example.org`) need one permanent record, added once by whoever runs that zone. It points the name's challenge into the cluster's zone, and the ACME server follows it:

  ```text
  _acme-challenge.www.example.org.  CNAME  _acme-challenge.www.example.org.cluster.example.com.
  ```

  Each node prints the record it needs when it starts. A wildcard `*.example.org` uses the record for `example.org`.

## Configuration

In a webserver's JSON config, the `"tls"` object (a Haplak app's config has it beside `"node"` and `"web"`). Only `agree_tos` is needed:

```json
"tls": {
  "names": ["www.cluster.example.com"],
  "directory": "https://acme-v02.api.letsencrypt.org/directory",
  "agree_tos": true,
  "contact": ["mailto:ops@example.com"],
  "deploy_hook": "systemctl reload nginx"
}
```

| Field | Command line | Default | Meaning |
|---|---|---|---|
| (the object) | `--tls` | absent: no HTTPS | Turns certificates on |
| `names` | `--tls-name NAME` (repeat) | none | Names every node's certificate carries |
| `node_name` | `--tls-no-node-name` (sets false) | `true` | Also put the node's own names (`node<ID>.<zone>`, and `<NAME>.<zone>` when its peer has a `name`) on its certificate |
| `directory` | `--tls-directory URL` | Let's Encrypt **staging** | The ACME server. Production (`https://acme-v02.api.letsencrypt.org/directory`) must be chosen deliberately; staging certificates are not trusted by browsers |
| `agree_tos` | `--tls-agree-tos` | `false` | Must be `true`: it accepts the ACME server's terms of service |
| `contact` | `--tls-contact URL` (repeat) | none | `mailto:` URLs for the account |
| `state_dir` | `--tls-state-dir DIR` | `tls/` in the node's data directory | Where the keys and certificate are kept |
| `deploy_hook` | `--tls-deploy-hook CMD` | none | A shell command run after each new certificate is written |
| `ca_file` | `--tls-ca-file PATH` | none | Extra roots to trust for the ACME server's own HTTPS (for a test server such as Pebble) |
| `dns_wait_ms` | `--tls-dns-wait-ms MS` | 30000 | How long to wait for every node to serve a challenge before going ahead with the functioning ones |
| `retry_ms` | `--tls-retry-ms MS` | 600000 | The wait after a failed order; it doubles with each further failure, up to a day |
| `names_delay_ms` | `--tls-names-delay-ms MS` | 600000 | The wait after the app changes the certificate's names (see below), so that several changes make one order |

The JSON object and the options are the same struct, `TlsConfig`. Unknown fields are refused.

### The state directory

| File | Contents |
|---|---|
| `account.pem` | the ACME account key (P-256, PKCS#8, mode 0600), made on first use |
| `privkey.pem` | the certificate's key (P-256, PKCS#8, mode 0600), new for every certificate |
| `fullchain.pem` | the certificate, then its issuers |
| `directory` | the ACME directory the certificate came from. A certificate without one (kept by an older release) counts as from another server, so it is replaced once |
| `extra-names.json` | names the app added while running, if any |

Each file is replaced atomically. On starting, a node serves the certificate it holds at once; if the key and chain do not match (a crash between writing the two), it orders a new one. The deploy hook runs with `RENEWED_LINEAGE` set to the state directory and `RENEWED_DOMAINS` to the names, as certbot's does, so an existing certbot hook may work as it is.

## Using it as a library

```rust
let node_cfg = node_cfg.normalise()?;            // a haplak-consensus NodeConfig with a dns object
let node = haplak_consensus::spawn(node_cfg.clone())?;
let tls = haplak_tls::start(tls_cfg, &node_cfg, &node)?;
let acceptor = tls.acceptor();                   // cloneable, for accept threads
for tcp in std::net::TcpListener::bind("0.0.0.0:443")?.incoming() {
    match acceptor.accept(tcp?) {                // fails while there is no certificate
        Ok(stream) => { /* read the request, write the response */ }
        Err(_) => {}
    }
}
```

- **`start`** serves any certificate already held and starts the renewal thread.
- **`Tls`** provides:
  - `has_certificate()`, `not_after()` (the expiry, in unix seconds), `names()` and `state_dir()`;
  - `accept(tcp)` and `acceptor()`, which complete the server's side of the handshake, offering HTTP/1.1 by ALPN;
  - `server_config()` and `resolver()`, for building on rustls directly (it is re-exported as `haplak_tls::rustls`);
  - `shutdown()`, which abandons any order in progress.
  - `handle()`, a cloneable `TlsHandle` for the rest of the program:
    - `stream_config()` is a rustls config for any protocol, including one that starts in plain text (STARTTLS);
    - `set_extra_names(names)` changes the names the certificate carries, besides the config's, while the program runs. A certificate with them is ordered after `names_delay_ms`. One name that can't be validated fails the whole order, renewals too, so add a name outside the zone only once its CNAME is in place.
- **Without a certificate**, the resolver has nothing to offer, so handshakes fail with a TLS alert. A webserver can answer plain HTTP with 503 until then, and redirect it to HTTPS afterwards.

The `cli` feature (on by default) adds the clap derives, so that a webserver's command line can flatten `TlsConfig` beside haplak-consensus's `NodeConfig`.

## Testing

- **Unit tests** cover the pure code in `src/core/`. The ACME order is a state machine fed scripted responses (a whole order, a failed validation explained, a refused replacement, rate limiting, a time-out); DER, dates, JOSE, HTTP parsing, names and renewal timing are tested separately.
- **`tests/pebble.rs`** runs [Pebble](https://github.com/letsencrypt/pebble), Let's Encrypt's test ACME server, against a three-node cluster:
  - every node gets its own certificate, with no key shared;
  - Pebble asks only node 0's DNS, so nodes 1 and 2 succeed only because their challenges reach node 0 by peer message;
  - real handshakes are checked against Pebble's root;
  - a restarted node serves what it holds without ordering;
  - a change of names gets a new certificate without a restart, whether in the config or by the app, whose changes are gathered into one order and kept over a restart;
  - a control test, with Pebble asking a DNS server that is not there, gets no certificate and keeps retrying.

  Pebble is looked for at `$PEBBLE`, then at `tools/bin/pebble` in the workspace (git-ignored). Without it, these tests say so and pass. `KEEP_TEST_DIR=1` keeps the first test's files, Pebble's log included.
- **`haplak/tests/https.rs`** runs a Haplak app's node serving HTTPS with a certificate it already holds, its plain address redirecting there (issuing is the Pebble tests' job, above).

## Limitations

- **A node cut off from its peers but reachable from the internet** holds no other node's challenges. If the ACME server asks it about another node's order, that validation fails, and the order is retried later.
- **ECDSA P-256 only**, for both the account and the certificate keys. Only DNS-01 is used (not HTTP-01 or TLS-ALPN-01).
- **Not implemented:** external account binding (for CAs that require it), revocation, and choosing an alternate chain or an issuance profile.
- **No retries within an order.** An ACME request is not retried after a network error: the whole order is retried later. Each failed validation counts against the rate limits, which is why the default directory is staging.

## Code layout

```
src/
  core/          pure code: no IO, clocks or randomness
    order.rs     one ACME order (RFC 8555) as a state machine
    renew.rs     when to renew (ARI window, or two thirds of the lifetime) and backoff
    names.rs     where each name's DNS-01 challenge lives, CNAMEs for other zones
    jose.rs      JWK, thumbprint, DNS-01 values, flattened JWS
    der.rs       just enough X.509 DER (serial, validity, key, names, AKI), and dates
    http.rs      URLs, HTTP/1.1 requests and responses
    b64.rs       base64url
  config.rs      TlsConfig: JSON object and clap options
  acme.rs        signs requests (ES256), keeps nonces, retries a bad nonce
  https.rs       HTTPS client (rustls, ring, Mozilla roots plus ca_file)
  store.rs       the state directory
  manager.rs     the renewal thread
  tls.rs         the live certificate resolver and the TLS acceptor
  testing.rs     running Pebble and HTTPS checks, for tests and demos
  lib.rs         start() and Tls
tests/pebble.rs  end to end against Pebble
```

The dependencies are rustls (with ring), webpki-roots, rcgen (keys and CSRs), ring (ES256 signing and SHA-256), serde and serde_json, plus haplak-consensus and, with the `cli` feature, clap.
