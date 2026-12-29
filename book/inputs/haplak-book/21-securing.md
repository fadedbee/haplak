# Securing the Cluster

Kettle & Crumb has been careful from the start. Its templates escape everything they show
(Chapter 2), its forms carry tokens against forgery (Chapter 6), its cookies are signed and
its passwords hashed (Chapter 7), its logins, sign-ups and API are rate-limited (Chapters 7
and 15), and its customers' personal data is deleted when they ask (Chapter 13). Those
protect the shop's pages. Now that it runs on the internet, four more things need
protecting: what the nodes say to each other, what browsers may do with the shop's pages,
the hosts themselves, and the admins' accounts, which can change everything. This chapter
takes them in turn, and ends with what the cluster trusts, and so what you must guard
most.

## Signed Peer Traffic

Every message one node sends another, over UDP or TCP, is a *frame*. Each is
signed with the `node-secret` of Chapter 19: an HMAC-SHA256 of its contents, with the
secret as the key, in the form of a JSON Web Signature. In development, where frames are
signed but not encrypted, one looks like this:

```text
eyJhbGciOiJIUzI1NiIsImI2NCI6ZmFsc2UsImNyaXQiOlsiYjY0Il19..SIGNATURE
{"qpx":10,"cluster":"shop","from":0,"to":2,"inc":1,"stream":"udp","ctr":1,
"ts":1097459952,"echo":1096958952,"held":500000,"clock":1764000000000,
"msg":{"Status":{"len":0}}}
```

The first line is the signature (43 characters where it says `SIGNATURE`); the second, the
message, as readable JSON (wrapped here).
A node drops a frame, silently, as if it were lost, unless:

- its signature is right, so it came from a node with the secret;
- it names this cluster and this node, so a frame can't be moved to another cluster, or
  another node of this one;
- it comes from the address configured for the node it claims to be from;
- it hasn't been seen before: each node counts the frames it sends each peer, and each peer
  remembers which counts it has had, so a recorded frame sent again is dropped.

So a machine without the secret can't take part, can't vote, and can't replay what a node
said earlier. The consensus protocol already survives lost messages, so dropping a bad frame
costs nothing but the frame.

Large messages go over TCP, and a node closes a connection from any address but its peers' at
once, so strangers can't take up the places its peers need.

## Encryption with Forward Secrecy

A signed frame can't be forged, but anyone on the path between two nodes can read it, and
the nodes say everything: every change, so every order, address and password hash. Between
data centres, that path is the internet. So the deployed configs say `"encrypt": true`
(Chapter 20), and each node encrypts what it sends.

The scheme is WireGuard's. Each pair of nodes agrees fresh keys in a *Noise* handshake: new
X25519 key pairs on both sides, authenticated by a key derived from the node secret. Frames
are then encrypted with AES-256-GCM under the agreed key. Every two minutes, the nodes agree
new keys, and each key is erased within three minutes of being agreed. That gives *forward
secrecy*: traffic recorded today can't be decrypted tomorrow, even by someone who steals the
node secret, because the keys it was encrypted with no longer exist anywhere.

Encryption can be turned on one node at a time: every node accepts both
encrypted and signed frames, and `encrypt` only decides what a node sends. So an existing
cluster changes over with a rolling deployment, as in Chapter 20.

What encryption doesn't hide is that the nodes are talking, how much, and when. And the
secret is still the whole of the nodes' trust in each other: anyone who has it can take part
in handshakes as any node, and read and send traffic from then on. The last section comes
back to that.

## Security Headers and a Strict Content Security Policy

Every answer the shop gives, page or file, carries headers telling the browser what it may do
with it:

| Header | Says |
|---|---|
| `Content-Security-Policy` | which scripts, styles, pictures and connections the page may use (below) |
| `X-Content-Type-Options: nosniff` | treat a file as the type it's served as, never guess |
| `X-Frame-Options: DENY` | never show this page inside another site's frame |
| `Referrer-Policy: strict-origin-when-cross-origin` | tell other sites only the shop's address, not the page's |
| `Cross-Origin-Opener-Policy: same-origin` | a window this page opens can't reach back into it |
| `Strict-Transport-Security: max-age=31536000` | over HTTPS only: use HTTPS for this site for a year, whatever the link says |

They come from `haplak::App`, so the shop's code doesn't mention them, and a test checks
every kind of answer has them:

```{.rust include="ch21/tests/security.rs" anchor="headers"}
```

Not being framed stops *clickjacking*, where another site shows the shop's checkout in an
invisible frame and tricks a customer into clicking its button. `Strict-Transport-Security`
stops a network attacker from steering a customer to the plain HTTP address, since the
browser never asks for it again.

### The Content Security Policy

The policy is the strongest of them:

```text
default-src 'self'; script-src 'self'; style-src 'self';
img-src 'self' data: blob:; font-src 'self'; connect-src 'self';
object-src 'none'; base-uri 'self'; form-action 'self';
frame-ancestors 'none'
```

It says the page may run scripts only from the shop's own files, never from anywhere else,
and never from inside the page itself (an inline `<script>`, an `onclick` attribute). That's
what makes it a defence against *cross-site scripting*. Haplak's templates escape every
value they show, so a product named `<script>steal()</script>` is shown as text. If some
day a value slipped through unescaped, the policy would still stop the browser running it:
an injected script is inline, or from another site, and the policy allows neither.

The shop can live with so strict a policy because nothing in it is inline: its stylesheet
and LiveView's scripts are files, served from the shop itself (Chapter 2), and no template
has a `style` or `onclick` attribute. Pictures may also be `data:` URLs (small images in a
stylesheet), or `blob:` ones, which are how an upload's preview (Chapter 12) shows a file
before it's sent. Connections, the live pages' WebSockets included, go only to the shop: to
its own name, and to the names a live page moves by when its node goes (Chapter 20), which
haplak adds.

A shop that needs more says so, a source at a time. Here, pictures from a server of its own:

```{.rust include="ch21/tests/security.rs" anchor="looser"}
```

`Security` also has `allow_framing` (for a page meant to be embedded), `hsts_secs` (a
shorter promise while you try HTTPS), and `off` (for a shop behind a proxy that sets the
headers itself).

::: tip
**Developer experience:** when the browser's console says the policy blocked something,
resist `'unsafe-inline'`. Move the inline script or style into a file under `assets/`
instead (Chapter 2's `haplak::asset!` gives it a name that changes with its contents), and
the policy keeps protecting you.
:::

## What to Firewall, and Why

Chapter 20's firewall lets in five things:

```{.text include="ch21/firewall.ufw" from="allow 22/tcp" to="allow proto udp from 192.0.2.10 to any port 20410"}
```

- **ssh (22),** from anywhere, so you can reach your hosts. If you can, limit it to your own
  addresses, or use a VPN, and allow only keys, never passwords.
- **DNS (53),** from anywhere: the nodes are the domain's name servers, so every resolver on
  the internet must reach them.
- **HTTP and HTTPS (80, 443),** from anywhere: the shop, through haplak-mux. Port 80 only
  sends visitors to 443.
- **Each app's peer port** (the shop's 20410, its staging cluster's 43330), from that app's
  own nodes only. The node drops what anyone else sends, but over UDP a sender's address can
  be forged, and then the node must read and check each frame, and an encrypted handshake
  costs real work: the firewall stops a flood before it reaches the node.
- **ICMP,** which networks need to work well (IPv6's neighbour discovery, and discovering how
  large a packet a path takes). ufw lets in the kinds that matter by itself (its
  `before.rules`), so it isn't among the rules above.

Everything else arriving is dropped, by ufw's default. Nothing else needs to be reached:
each node's pages and DNS are on loopback ports, which only haplak-mux reaches. The health
check every node serves, `/up`, which `run.sh status` and `deploy.sh check` read (Chapter 22
has more), answers anyone with only its status code (200 or 503), and gives its figures only
to the host itself. What the nodes send out isn't limited, since they reach Let's Encrypt,
your mail server, and each other.

## Two-Factor Login for Admins

An admin's password is worth more than a customer's: with it, someone can change prices,
empty the stock, or make themselves an admin and lock the real ones out. Passwords get
phished, reused and guessed, so the shop makes its admins log in with a second thing too: a
code from an authenticator app on their phone (Google Authenticator, Microsoft
Authenticator, Aegis, 1Password, and others), which changes every 30 seconds.\index{two-factor
login} haplak's `auth-totp` feature brings it, and one setting requires it of admins:

```rust
let users = AuthConfig {
    // ...
    admins_need_2fa: true,
    ..AuthConfig::default()
};
```

The shop's admin pages must check it, beside whether the user is an admin. Chapter 8 wrote
that check by hand; now haplak's own, which knows about codes too, takes its place:

```{.rust include="ch21/src/lib.rs" anchor="admin"}
```

An admin who doesn't yet log in with a code is sent to set it up, at `/account/2fa`. haplak's
own admin pages, `/users` and `/invite`, do the same, and so does the export download, since
Chapter 15's `check_admin` follows the same rule.

Setting it up takes their password again; the page then shows a QR code (inline SVG, which
the strict Content Security Policy above allows) to scan with the app, and the first code the
app shows turns it on. They're given ten recovery codes, shown once, each of which logs them
in once without their phone. From then on, logging in is two steps: the password, which puts
the session in a login waiting for a code (not a login: no page counts it), then the code.

```{.rust include="ch21/tests/two_factor.rs" anchor="admins"}
```

1. An admin without a code yet: sent to set one up.
2. Setting it up, as an admin would on the account page, with their authenticator app.
3. Logging in again: the password alone isn't enough.

What makes it work on a cluster is that checking a code is a transaction. Each user's
`TwoFactor` row records the last time step a code was accepted for, so a code works once on
any node: one phished and replayed within its 30 seconds, to another node, is refused there.
Wrong codes are counted in the same row, so five, on any nodes, lock that user's code step for
15 minutes everywhere (someone at that step already has the password, and may be trying from
many networks). A lost phone is what the recovery codes are for, and if those are lost too,
another admin's "remove two-factor login" button on `/users` takes it off, and emails the
user. A password reset by email never removes it.

Customers may turn it on too, from their account page; the shop just doesn't insist.

While you're developing, a code at each login is a nuisance. `"admins_need_2fa": false` in
`dev.json` switches the rule off for the cluster on your machine, without touching the code
(the next `run.sh` adds it to the nodes' configs). A node refuses to start with
that setting anywhere but there, or on a domain that begins `staging-`, so it can't reach
production by mistake.

::: warning
The secrets the authenticator apps share are stored sealed, under a key derived from the
app's secret, so a stolen data directory or backup alone gives no codes. But changing the
app's secret (Chapter 19) makes every sealed secret unreadable, and every user with
two-factor login would need an admin to remove it. Nothing rotates the app's secret today.
:::

## One Secret, Trusted Nodes

The cluster's security rests on two secrets, and on the hosts that hold them:

- **The node secret** makes a machine a node. A node is trusted completely: the consensus
  protocol survives nodes that crash, stop or lose messages, but not one that lies. A host
  broken into can make up changes, and every other node will apply them.
- **The app secret** signs session cookies. Whoever has it can make a cookie for any user, an
  admin included, without a password.

So guard the hosts as you'd guard the database itself, because each of them *is* the
database. The deployment helps: each node runs as its own user, which can read its secrets
(owned by root, readable by the node's group) and write only its data; the unit takes away
every privilege (behind haplak-mux the node binds only high ports, so it needs none), and
makes the rest of the system read-only to it. haplak-mux, too, runs as a user of its own
with no privileges (systemd opens its ports for it), reads only the apps' routes, never
their configs or secrets, and never decrypts what it passes on.
What's left is yours: keep the hosts up to date, let as few people log in to them as
possible, with keys, and keep the `deploy/` secrets off shared drives and out of the
repository (each package's `.gitignore` keeps them out of git).

The nodes do watch each other for *mistakes*: Chapter 22's state digests notice a node whose
database differs from the others', and stop it. That catches a bug, or a damaged disk. It
can't stop a node that has been taken over, since that node's secret is as good as any
other's.

::: note
Why not certificates for each node, so that one stolen key compromises one node? Because one
compromised node already compromises the cluster, as above: the protocol trusts it. Per-node
keys would let a cluster *remove* a node whose key was stolen, which needs changing the
cluster's membership while it runs, which Haplak can't yet do (Chapter 20). Until it can, a
stolen secret means new secrets for every node, as in Chapter 19.
:::

## Summary

The nodes sign every frame with the node secret, and drop any frame that's forged, misdirected
or replayed; in production they also encrypt, with keys agreed every two minutes and then
erased, so recorded traffic stays secret even if the node secret is later stolen. Every answer
carries security headers, including a Content Security Policy strict enough to stop injected
scripts, which the shop can loosen a source at a time. The firewall lets in ssh, DNS and the
pages from anyone, and each app's peer port from that app's nodes alone. Admins log in with
a code from an authenticator app as well as their password, checked in a transaction so a
code works once on any node. And the cluster trusts every node completely, so its security
comes down to its secrets and its hosts.

In the next chapter, you'll watch the cluster run: its status, its logs, its health checks,
and what happens when a node disagrees with the others.
