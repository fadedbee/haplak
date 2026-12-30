# haplak-consensus

A Rust implementation of **QuePaxa** (Tennage et al., *QuePaxa: Escaping the Tyranny of Timeouts in Consensus*, SOSP 2023), replicating a log of strings across a cluster of nodes.

QuePaxa is a crash-fault-tolerant consensus protocol that stays live under arbitrary network asynchrony (it never relies on timeouts for safety *or* for liveness), yet commits in a single round trip in the normal case, just like an established Multi-Paxos or Raft leader. It does this in three ways:

- it pairs a randomised asynchronous consensus core with a Paxos-like leader fast path;
- it lets several proposers work at once without interfering destructively;
- it replaces failure-detecting timeouts with *hedging delays*.

This crate provides:

- a node (`haplak-consensus node`) that talks to its peers over UDP and persistent TCP connections, with frames signed by a shared secret or, optionally, [encrypted with forward secrecy](#encryption);
- a client (`haplak-consensus submit`) that appends a string, through a node on the same host, and waits for it to be committed;
- a deterministic discrete-event simulator (`haplak-consensus sim`, in `src/sim/`), whose harness other crates reuse with an application of their own;
- a library API, so a node can be embedded in another executable and configured with a struct;
- optionally, [authoritative DNS](#dns-the-dns-feature) for the cluster, so users can reach it, a node or the leader by name (the `dns` feature, on by default; served only when configured);
- the command line (the `cli` feature, on by default: the `haplak-consensus` binary, the simulator and the clap derives on the config structs). A program that embeds a node and builds its config in code can turn it off (`default-features = false`, adding `dns` back if wanted), and then needs no clap;
- `demo.sh`, which runs five real nodes, kills and restarts them, and verifies the logs afterwards, and `demo-dns.sh`, which does the same with DNS and checks the DNS answers along the way.

## Quick start

```sh
cargo build --release
./demo.sh                                   # 5 real nodes, about 19 s, verifies the logs at the end
./demo-dns.sh                               # the same with DNS, checking DNS answers throughout (needs dig)
../target/release/haplak-consensus sim --seed 42     # the same scenario, simulated, with packet loss
cargo test                                  # unit tests, plus simulations over several seeds
cargo run --release --example embedded      # 3 nodes embedded in one process
```

A cluster by hand, using the default peers (5 nodes on 127.0.0.1 ports 7000 to 7004), each taking clients on its own port. Its nodes share a secret, which their messages to each other are signed with:

```sh
(umask 077; openssl rand -hex 32 > node-secret)
for i in 0 1 2 3 4; do haplak-consensus node --id $i --secret-file node-secret --client-port $((8000 + i)) & done
haplak-consensus submit --to 127.0.0.1:8002 "hello"        # prints: committed slot 0 id 2.1.0
```

A cluster must have an odd number of nodes: 1, 3, 5 and so on. An even cluster survives no more failures than one node fewer (four nodes, like three, survive one failure), so it is refused. A single node is allowed for local development. It decides everything on its own, but survives no failures at all:

```sh
haplak-consensus node --id 0 --peer 0=127.0.0.1:7000 --secret-file node-secret --client-port 8000 &
haplak-consensus submit --to 127.0.0.1:8000 "hello"        # prints: committed slot 0 id 0.1.0
```

## How it works

### Roles

Every node plays three roles at once:

| Role | State | Purpose |
|---|---|---|
| **Recorder** | one *interval summary register* (ISR) per undecided slot | passive storage that proposers drive through logical time |
| **Proposer** | one proposal per slot it is working on, up to `PIPELINE` (8) slots beyond its log | actively drives consensus on a slot |
| **Learner** | the log, a `Vec` of decided entries | applies decisions in slot order, and catches up from peers |

Each slot of the log is decided by one consensus instance, and holds a batch of commands (possibly none). Several slots can be decided concurrently, but they are applied strictly in slot order; a decision that arrives early waits for the gap below it to close.

### Steps, rounds and phases

Each slot runs in *rounds* numbered from 1, each made up of four *phases*. A single logical clock counts them: `step = 4 × round + phase`, so proposing starts at step 4 (round 1, phase 0). A proposal is the triple `⟨priority, proposer, command⟩`, ordered lexicographically. "Best" always means maximum.

### The interval summary register (paper, Algorithm 3)

A recorder's ISR for a slot holds `S` (current step), `F` (first value recorded in step `S`), `A_c` (maximum value in step `S`) and `A_p` (maximum value in step `S − 1`). The proposer calls `record(s, v)` on it:

- if `s = S`, then `A_c ← max(A_c, v)`;
- if `s > S`, then `A_p ← A_c` when `s = S + 1` (otherwise `nil`), followed by `S ← s; F ← v; A_c ← v`;
- if `s < S`, the value is stale and is discarded;
- in every case the ISR returns `(S, F, A_p)`.

See [`src/pure/isr.rs`](src/pure/isr.rs).

### The proposer (paper, Algorithm 4)

The proposer starts with `p = ⟨H, me, command⟩` at step 4, where `H = u64::MAX` is the leader's reserved priority. For each step it sends `record(step, p_j)` to every recorder `j` and waits for replies from a majority quorum (`n/2 + 1`) answering *that* step:

| Phase | What the proposer does with the quorum's replies |
|---|---|
| 0, propose | Before sending, every `p_j` gets an independent random priority in `1..H−1`, except for the round-1 leader, which keeps `H`. **Fast path:** if every first value `f'` is the same `H`-priority proposal, decide it (one round trip). Otherwise `p ← best f'`. |
| 1, spread E | Nothing: this step spreads `p` to a quorum. |
| 2, gather E / spread C | If `p = best a'` (best prior-step aggregate), **decide** `p`. |
| 3, gather C | `p ← best a'`; this becomes the proposal for the next round. |

In any phase, a reply whose step `s'` is higher than the proposer's means another proposer is further ahead. The proposer then **catches up**, setting `s, p ← s', f'`. This is why several concurrent proposers help each other instead of fighting as competing Paxos proposers do. Each round decides with probability at least 1/2, so slots take fewer than two rounds in expectation, whatever the network does. See [`src/pure/proposer.rs`](src/pure/proposer.rs).

### Leaders and hedging

The leader of slot `k` is the `proposer` field of the proposal that won slot `k − PIPELINE` (node 0 leads the first `PIPELINE` slots). Every node agrees on this because it follows from the decided log, so the leaders of the next `PIPELINE` slots are always known. A leader therefore holds an *epoch* of up to eight slots at once (`src/pure/hedging.rs`, `PIPELINE` in `src/pure/types.rs`):

- it proposes in the first undecided slot as soon as it has commands, and opens a further slot of the window only for a batch at least half full, so that pipelining does not defeat batching under moderate load;
- a slot below one that is already decided, or that its recorder has seen, must not stay empty or the log could never advance, so the leader fills such a gap at once with an empty entry if it has nothing else;
- leadership is really per *lane* (`slot mod PIPELINE`), and a lane changes hands only when another node wins one of its slots, so faults leave the lanes split between nodes; a minority leader then puts its commands up to eight slots ahead, and every slot below must be filled with an empty entry. So a leader filling a gap names as `proposer` the node leading most of the window (if heard from within `PIPELINE` hedge delays), which takes over the lane (`NodeCore::lane_heir`): after a fault the lanes gather back onto one node as soon as their leaders are idle. A hedger proposing its own commands names that node too, if it heard from it within its own hedging wait (`r × δ`), so a hedge against a live leader does not split the lanes either; if it did not, the leader may be dead, and the hedger takes the lane. This is safe because only the slot's leader sends at priority `H`, and proposals are totally ordered whatever their `proposer` field;
- it does not put a command into a new slot while that command is in flight in another of its slots, or already decided in a slot waiting to be applied.

Instead of a leader-failure timeout, the other nodes follow a hedging schedule (paper, section 5.2). The node at rank `r` after a slot's leader, `r = (id − leader) mod n`, may start proposing for that slot once it has been *quiet* (no decision here, no step progress seen by its own recorder for that slot, and not newly become a gap) for `r × δ`. The last condition matters on a lightly loaded cluster: a slot that becomes a gap after an idle spell longer than `r × δ` would otherwise find every hedger already due, racing its leader for it, which pushes most slots onto the slow path and scatters leadership. A hedger proposes its own pending commands (in the first undecided slot only, so hedgers do not scatter one command over several slots, and only once `retry_ms + δ` have passed since it first forwarded them, so that a single lost forward, which is resent after `retry_ms`, does not make it take the slot from a live leader), or the value its recorder already holds for the slot, so a slot abandoned by a dead proposer still gets finished, or an empty entry for a gap. An early hedge is harmless, since it only adds a cooperating proposer. The winner of a hedged slot leads the slot `PIPELINE` later, so leadership moves away from dead nodes automatically.

**Adaptive hedging.** With `timing.adaptive_hedging` (the default), `δ` follows the cluster: each proposer measures how long a step takes to gather its quorum, a smoothed round-trip time is kept, and `δ` is four of those, kept between a tenth of `hedge_delay_ms` and `hedge_delay_ms`. On a fast network hedgers step in sooner after a leader dies; on a slow one they never step in sooner than the configured delay allows.

A command can sit in two slots: a node forwards it to the leader and later hedges with it, or a restarted leader proposes it again. It is still **applied** at most once: the deduplication table below is consulted when a slot is applied, and a command already applied is marked a duplicate in the later slot, identically on every node (the flags are stored with the log entry, so replay agrees). To make this rare, a leader leaves commands it forwarded recently to their recipient for one hedge delay, and a node that leads any slot of the window does not forward at all.

The fast path is only safe while a slot has at most one `H`-priority proposal. A leader that crashes just after proposing and restarts quickly has lost its pending commands, and could otherwise propose a *different* batch at `H` for the same slot: a hedger could then decide the old one on the fast path while the restarted leader decided the new one on the slow path. So a node writes a **lead mark** (`{"led":N}` in `recorder.wal`) to disk before sending a leader-priority proposal for slot `N`, and never uses `H` for a slot it has marked, in this incarnation or a later one; that slot takes the slow path instead. Marks for decided slots are forgotten. `restarted_leader_cannot_break_the_fast_path` in [`src/pure/node.rs`](src/pure/node.rs) reproduces the scenario, and the simulator checks the invariant on every run.

### Commands, forwarding and deduplication

A client submits a string to any node over TCP. That node gives it a unique id `(node, incarnation, sequence)`, keeps it pending and forwards it to the current leader. If the leader does not get it decided, the receiving node hedges and proposes it itself.

**Batching.** A slot decides a batch of commands, not one. When a proposer starts a slot it takes as many of its pending commands as fit (`MAX_BATCH_CMDS`, 32, or `MAX_BATCH_BYTES`, 32 KiB, in `src/pure/types.rs`); a hedger finishing someone else's slot proposes the batch its recorder holds. Commands keep their order within a batch, and every command also has a global *index*, its position in the sequence of all decided commands, which the log tracks per slot. Forwarded commands travel in batches too. Under load this means one consensus instance, and one group commit, for many commands.

A command can therefore be proposed by several nodes, but it is decided at most once. This holds because proposers only ever work on the next slot after the log they already know, and nodes discard any command whose id they know to be decided. That knowledge is kept in a bounded table rather than in the log itself (`src/pure/dedupe.rs`): for each origin (a node incarnation) it holds a floor below which every sequence number is decided, plus the decided numbers above it. The table is rebuilt from the log on start-up. The client gets its reply once the entry reaches the log of the node it submitted to.

**Idempotency keys.** A client may attach a key to a submission (`--key` on the command line, `key` in the `Submit` message, `submit_keyed` in the library). A key that is still pending at that node is answered with the pending command, and a key that was already decided, anywhere, is answered with the original slot. Two keyed commands can still race into the log (the same key submitted at two nodes at once), so keys are also checked when entries are applied: an entry repeating an earlier key is kept in the log but **never applied** (the runtime flags it in the `duplicates` of its `LogEvent`, and clients waiting for it get the original slot). Keys are remembered in the same table as command ids, the oldest being forgotten after 100 000. A retry after a timeout is therefore safe when it uses the same key.

A client waiting for a command that is dropped as a repeat of an earlier one without ever being applied (one in a gap of its origin's numbering that has been forgotten, see [the limitations](#differences-from-the-paper-and-limitations)) is told so with an error, never that it committed.

**Limits.** A command may have at most 1 MiB of text and key (`MAX_COMMAND_BYTES`); a larger one is refused when submitted. A node holds at most 100 000 pending commands, or 256 MiB of them, and refuses further submissions (and drops further forwarded commands, which their senders forward again) until some are decided. One `Forward` or `Entries` message carries at most 4 MiB of commands (`MAX_MESSAGE_BYTES`, counting 128 bytes of overhead for each), and always at least one.

### Learning and catch-up

The deciding proposer broadcasts `Decided`. A recorder asked to record a slot it already knows is decided replies with the decision instead. A node that learns of a decision beyond the end of its log (a gap, because it missed a `Decided`), or that is asked to record a slot far beyond it, asks that peer for the missing entries with `Fetch`, and gets them back in an `Entries` message. A node whose own command is still pending proposes it again after its hedging delay, and the recorders answer with the decision, so a missed decision for a node's own command is recovered within a second or so.

Every node also sends a small `Status { len }` **heartbeat**, but only to a peer it has sent nothing else for `heartbeat_ms` (1 s by default); any message shows a peer that the sender is alive, so a busy cluster sends almost no heartbeats. The first `Status` a node sends each peer after starting is a **hello** (`"hello": true`), which the peer always answers with its own `Status`, so a node that starts or restarts hears from every peer at once and, if it is behind, starts fetching at once. A node also answers an ordinary heartbeat from a peer whose log is shorter than its own, and a node whose read index points beyond its log fetches at once. The heartbeat's remaining job is to keep an idle cluster's liveness (`last_heard`, and with it DNS) fresh, and to catch up a peer that missed the very last decision before the cluster went idle, which waits for up to one heartbeat. While it is still behind, each reply prompts the next `Fetch` to the same peer at once, so catching up does not wait for heartbeats. A reply holds at most the replying node's own `fetch_batch` entries, and at most `MAX_MESSAGE_BYTES` of commands, whatever was asked for. This is how a restarted node, which reloads its own log from disk, fetches only the missing tail.

A node that is stopped (`shutdown()` or `stop()`, not a crash, nor `crash()`, which is for tests) says **goodbye** once it votes for nothing more: a last heartbeat to each peer, marked as its last frame, and sent three times, 10 ms apart, as a datagram may be lost. Its peers stop counting it as functioning at once, rather than after `alive_ms`, until they hear from it in a later incarnation. That is all it changes: consensus doesn't depend on it, and if it is lost the silence tells, as after a crash. It is a mark on a frame, not a message, so it needed no new frame format: a node of haplak-consensus 0.5 drops it.

### Read index (linearisable reads)

A node's log can lag the cluster. To read linearisably without adding anything to the log, a node asks every peer for its *high-water mark*: one more than the highest slot it has recorded a value for, or knows to be decided (in its log, or waiting for a gap to close). Once a quorum has answered (the asking node included), the maximum is the *read index*. Any slot decided before the request was recorded by a quorum of recorders, and any two quorums share a node, so the read index covers it; once the node's log reaches it, a read reflects every write acknowledged before the request.

The request (`ReadIndex { nonce }`) is retransmitted to peers that have not answered every `retry_ms`, and given up after 60 s. Its nonce includes the node's incarnation, so a delayed reply to a request from before a restart cannot be mistaken for a fresh one. A single node is its own quorum and answers at once.

### The log, and compacting it

Once a slot is decided, its entry is never replaced or rewritten, in memory or on disk. The log is kept in **segments** (`log/<first slot>.jsonl`, each closed at `compaction.segment_bytes`), and haplak-consensus never drops one on its own: without an application that compacts, every node keeps the whole log from slot 0 on disk, and a node that has fallen behind (or lost its data) fetches every entry it is missing from its peers, `fetch_batch` entries at a time.

Only the **hot window**, the last two segments, is held in memory (`Status::log_hot` is where it starts); older slots are *cold*, read from disk when a peer fetches them or a subscriber is behind them. Each segment has a **checkpoint**, `log/<first slot>.base.json` (the same record as `base.json`, at its first slot), written as it opens, and an **index**, `log/<first slot>.idx` (each line's offset, global index and effective time), written as it closes. So a restart reads the base, the window's checkpoint and the window's two segments, whatever the length of the log: memory and start-up time are bounded by `segment_bytes`. A directory without checkpoints or indexes (from before them) has them written on its first start, by reading the log through once.

An application whose state stands on its own (a database's tables, say, rather than the log itself) can **compact** the log: `NodeHandle::compact_log(upto)` says that its state after every slot below `upto` is durable (and agreed with its peers'), so it will never ask for those slots again. The node keeps a tail below `upto` (at least `keep_slots` slots and `keep_minutes` of log, but at most `keep_bytes`, and never slots more than `keep_max_minutes` older than now), writes `base.json`, and deletes the segments wholly below the new **base** (copying them to `archive_dir` first, if set). `base.json` holds what consensus still needs from the dropped slots (`src/pure/base.rs`): the global index and effective time they reached, the winners of the last eight (who lead the next slots), the deduplication table, and the blobs they named (none once the application tracks its live items itself, `SnapshotSource::tracks_items`: a billion items would make every base and checkpoint far too large). Every field but the items is a function of the log alone, so every node with the same base agrees on it. A crash at any point leaves a usable directory: lines below the base in a segment that starts below it are skipped on reading, and leftover segments are deleted on the next start.

A peer asking for a dropped slot is answered `Compacted { base, len }`, and tries another peer that has reported a longer log. A node that every such peer has compacted past can't catch up from the log: it **needs a snapshot** of the application's state (`Status::needs_snapshot`), and asks for one; so can an application that has lost its state (`request_snapshot`, after its subscription got `Feed::Compacted { base }`).

**Snapshots** (`src/pure/snapshot.rs`, `src/snapshots.rs`) travel on the bulk stream. The node asked has its application write a **dump** (a `SnapshotSource`, given with `serve_snapshots`; in a thread of its own, since a large one takes minutes), or reuses one written recently (kept `snapshot_keep_minutes` after its last use, so several lagging peers share it). It offers the dump's slot `A` (the next slot its application would apply), its length and its own base at `A`, then streams the SHA-256 of every 64 MiB piece (a terabyte is about 16 000 hashes, in messages of 4096). The receiver asks for the bytes sixteen 1 MiB chunks at a time, writes them to `snapshot/incoming.data`, checks each piece as it completes (asking again for one that doesn't match), and notes the pieces checked in `snapshot/incoming.json`, so a transfer of the same dump resumes after a lost peer or a restart. Once complete, the file becomes `snapshot/in-<A>.data` and the application's subscription gets `Feed::Snapshot { slot, file }`. The application installs it (durably), then calls `snapshot_installed(A)`: if the log was behind `A`, it now starts at `A` with the sender's base, and fetches what follows as usual; the file is deleted, and the subscription carries on from `A`.

**How long the log keeps a slot.** An application deletes a value by writing over it; the old value stays in the log's slot until compaction drops it. So the tail never reaches back more than `keep_max_minutes` (a day, by default), and a segment is closed once it has been open `segment_max_minutes` (an hour), however small, so that compaction, which deletes only whole segments, can reach it; a compaction closes an open segment that old before it starts. With an application that compacts at least hourly (as haplak-db does), a slot leaves every running node's log within about a day and two hours. Archives (`archive_dir`) keep what they're given.

Files too large for a command are kept beside the log, as **blobs**, which the log names only by a commitment ([below](#blobs)).

### Blobs

A command may refer to **blobs** (`src/pure/blob.rs`): files kept in the node's `blobs/` directory, named in the log by a **commitment**, the SHA-256 of the blob's **manifest** (16 random bytes, the content's length, and the SHA-256 of each 1 MiB piece). The random bytes mean a commitment (in a log, or an export) can't be used to test guesses at the content. A receiver checks the manifest against the commitment and each piece against the manifest, so no peer can substitute content.

- **Uploads** come first (`NodeHandle::receive`, an `Incoming`): the node writes the file to `incoming/` while hashing it, and forwards each piece to every peer on the **bulk stream** (a TCP connection of its own per peer, with its own queue and replay window, so files never queue behind or ahead of consensus messages). `Incoming::finish` sends the manifest; each peer checks every piece, holds the blob durably and answers `Held` (or asks again for pieces it lacks), and `finish` returns once a quorum holds it. Only then does the application submit the command naming it (`{"c":".."}`), which carries no content; deciding it moves the blob to `blobs/` on every node. An upload no decided slot names is deleted after `blobs.incoming_hours`.
- **Missing blobs** (named by a decided slot but not held, after a crash, or a catch-up from a peer that lacked them) are fetched from peers in the background, a piece at a time from where the last attempt stopped, each piece checked as it arrives. A few are fetched at once, the next as soon as one has arrived, and only from peers that are up: one that stops is given up at once for another.
- **At start-up** the store deletes partial transfers and uploads older than `incoming_hours`; promotes uploads a decided slot (in the log's hot window) names; and notes the named blobs it lacks, to fetch them. It never lists `blobs/`, and keeps no list of held blobs in memory (the files are the record), so a billion blobs cost no start-up time or memory. A data directory an older version wrote (with `erased.jsonl` or `sealed/`) is refused.
- **A background sweep** (a thread of its own, paced at about 50 000 files a second, a pass every ten minutes, or at once with `NodeHandle::sweep_blobs_now` and after installing a snapshot) walks `blobs/` a shard at a time, comparing what is held with what is **live**: the blobs the application's state references (`SnapshotSource::live_items`, per shard; haplak-db counts them in its `blob_refs` table), or, for an application that doesn't track them, the blobs the log names. It deletes damaged blobs (they are fetched again), and blobs no longer live once it has found them so for `blobs.orphan_grace_minutes` and their files are at least that old: the only way a blob goes. Live blobs not held are noted missing, to fetch. When liveness is unknown (`live_items` says `None`), it deletes nothing for being unreferenced. `Blobs::counts` gives the blobs and bytes held (complete once a pass has finished), passes finished and blobs deleted.

`Status::blobs` counts the blobs held, uploads waiting and blobs missing.

### Persistence

Each node keeps its state in its `data_dir`:

| File | Contents |
|---|---|
| `log/<slot>.jsonl` | The log's segments, each holding one JSON line per decided slot from the slot in its name, `{"slot":N,"by":<proposer>,"at":<stamp>,"cmds":[{"id":{"node":..,"inc":..,"seq":..},"key":"..","text":"..","items":[{"c":".."}]},..]}` (`at` is the slot's stamp, cluster time in ms, see [Cluster time](#cluster-time), and reads as 0 in lines written before stamps existed; `key` only when the client gave one; a command whose text is exactly one JSON value has `"json":<that value>` in place of `"text"`, so that a JSON command (a haplak-db transaction, say) reads as it means, and is read back as exactly the text written; `items` only when the command refers to [blobs](#blobs), by commitment; `"dup":[..]` only when some command repeated an earlier one and was not applied), appended as slots are decided. A segment is closed (synced) at `compaction.segment_bytes`, or once it is `compaction.segment_max_minutes` old, and the next begins. No line is ever rewritten; whole segments are deleted only by [compaction](#the-log-and-compacting-it). The only thing ever cut off is a torn final line of the last segment from a crash (one without its newline), which was never complete. Any other line that cannot be read, a torn line in another segment it reads, or a gap in the slot numbers (a cold segment's index must reach the next segment) stops the node from starting rather than cutting the log short. A data directory from before segments has its `log.jsonl` moved to `log/0.jsonl` on start. |
| `log/<slot>.base.json`, `log/<slot>.idx` | A segment's checkpoint (the base at its first slot, as `base.json`) and its index (24 bytes per line: offset, global index and effective time, little-endian), so a start reads only the last two segments and cold slots are found without reading a segment from the start. Rebuilt from the log if missing; deleted with their segment. |
| `snapshot/` | Dumps this node serves to peers (deleted on start, and after `snapshot_keep_minutes` unused), a snapshot being received (`incoming.data`, with `incoming.json`, kept across restarts to resume), and one received but not yet installed (`in-<slot>.data`). |
| `base.json` | Once the log has been compacted: what the dropped slots left behind (see [above](#the-log-and-compacting-it)). Written atomically and always synced. A `base.json` of another format (an older version's has none) stops the node from starting. |
| `recorder.wal` | One JSON line per change to a recorder register, `{"slot":N,"isr":{..}}`, and one per lead mark, `{"led":N}`, appended; the last line for a slot wins, and a torn final line is discarded. Any other line that cannot be read stops the node from starting, as in the log, rather than cutting the file short. A slot's register and lead mark are dropped only once its log line is durable (at the next flush), and the file is rewritten from the live state (atomically) once it holds many stale lines. A recorder must not forget what it has told proposers, or two different values could both reach a quorum, so the line is on disk **before** the corresponding reply is sent. |
| `incarnation.json` | A counter bumped on every start. It keeps command ids unique across restarts and varies the random stream. |
| `blobs/<ab>/<c>.data`, `.manifest` | [Blobs](#blobs) a decided slot names, in 256 subdirectories by the commitment's first two hex digits, so no directory holds millions of files. |
| `incoming/<c>.data`, `.manifest` | Uploads a quorum holds, waiting for their command; `incoming/part-<node>-<id>.data` are uploads still arriving. |
| `fetch/<c>.data` | A missing blob being fetched from a peer. |

Writes are buffered and committed in groups. The protocol loop takes every event already queued (up to 256), runs them all through the core, performs every resulting disk write, flushes once (and, with `"fsync": true`, syncs once per file), and only then sends the messages and client replies that depend on those writes. Moving a write earlier than the core asked for never breaks the rule that persistence precedes the message that depends on it. Under load this turns many small writes and syncs into one per batch.

By default the files are written without `fsync`, so they survive the process being killed (which is what the demo does) but not a power cut. Set `"fsync": true` for full durability. `examples/consensus-bench.rs` measures the cost: `cargo run --release -p haplak-consensus --example consensus-bench -- --fsync --data-dir some/real/disk`.

### Transport

Peer messages are **JSON** (`src/pure/codec.rs`), carried in a signed frame that is plain text apart from one constant line (below), so they can be read in a packet capture (`tcpdump -A`, or Wireshark's "Follow UDP/TCP stream"). This favours debugging over size: a frame carrying a `Record` with one 32-byte command is 452 bytes. Encrypted frames ([below](#encryption)) can't be read anyway, so they are binary and compressed instead: the same `Record` is 124 bytes. A peer frame **shorter than 1232 bytes** (`udp_limit`; the IPv6 minimum MTU less headers, so it is never fragmented) goes as a single UDP datagram. That holds a `Record` with about ten small commands. UDP may lose it, and the protocol copes by retransmitting unanswered `Record`s every `retry_ms`, re-forwarding, heartbeating and fetching. A longer frame, such as one carrying a large batch or fetched entries, goes over a **persistent TCP connection** to the peer, with a 4-byte big-endian length in front. Each peer has a sender thread with a bounded queue (256 frames); while the peer is unreachable the queue fills and further large messages are dropped, just as UDP would drop small ones, and the protocol's retries recover. A node's UDP socket and peer TCP listener share the same `host:port` (its `addr` in `peers`), which carries only peer frames. Its TCP connections to peers leave from that address's IP too, not the host's default, because peers check frames against the sender's address: on a host with several addresses (a demo on loopback addresses such as `127.0.0.2`, or a multi-homed server), frames over TCP were otherwise refused, and with them anything too large for a datagram. The peer listener closes a connection from any address but the peers' at once (unless a peer's address is unspecified, such as `0.0.0.0`), so strangers can't take the peers' places, and the node says so once. It holds at most `4n + 16` connections (for `n` nodes), and closes one that has not delivered a valid frame within 5 s of opening (a real peer connects only to send one). A node about to send a frame of more than 64 KiB on a new connection sends a heartbeat first, so that a later release can refuse a large frame from a connection that has yet to prove itself. A frame larger than 32 MiB (`MAX_FRAME`, above the largest legitimate frame: 4 MiB of commands whose text is all control characters, which JSON writes six bytes each) closes its connection.

**Clients** submit over TCP to a separate port, `client_port`, which the node binds on `127.0.0.1` and `::1` only (`::1` is skipped on a host without IPv6). Binding to loopback means the kernel refuses connections from other hosts, so only clients on the same host can submit, and at most 1024 client connections are served at once. Requests and replies are JSON (`Wire` in `src/pure/msg.rs`), length-prefixed like peer frames. Without `client_port` there is no client listener, which suits programs that embed the node and submit through its handle. A client that connects to the peer port gets an error saying so.

### Peer frames

Every peer frame, over UDP or TCP, is a JWS (RFC 7515) with a **detached, unencoded payload** (RFC 7515 appendix F and RFC 7797): two lines of text, the second being the message as JSON (`src/pure/frame.rs`).

```
eyJhbGciOiJIUzI1NiIsImI2NCI6ZmFsc2UsImNyaXQiOlsiYjY0Il19..kYhhqsi5n566Y5bueB_G_AEUTnvqkIxWLmDuXnGOiZ8
{"qpx":10,"cluster":"demo","from":0,"to":2,"inc":1,"stream":"udp","ctr":1,"ts":1097459952,"echo":1096958952,"held":500000,"clock":1764000000000,"msg":{"Status":{"len":0}}}
```

**Line 1** is a compact JWS whose payload part is empty: BASE64URL(protected header), two dots, BASE64URL(signature). The protected header is a constant, so line 1 always starts with the same string (this example's signature is made with `TEST_SECRET`):

| Protected header | Line 1 starts | Signature |
|---|---|---|
| `{"alg":"HS256","b64":false,"crit":["b64"]}` | `eyJhbGciOiJIUzI1NiIsImI2NCI6ZmFsc2UsImNyaXQiOlsiYjY0Il19..` | HMAC-SHA256(`secret`, the header part ++ `.` ++ line 2), base64url |

**Line 2**, the JWS payload, is the envelope. JSON never contains a raw newline (newlines in strings are escaped), so the first newline always ends line 1; over TCP each frame also has a 4-byte big-endian length in front.

| Field | Meaning |
|---|---|
| `qpx` | the frame format, `10` (nodes of different formats ignore each other, so upgrade a cluster all at once) |
| `cluster` | the cluster's name; frames from another cluster are dropped |
| `from`, `to` | the sender's and the receiver's node ids |
| `inc` | the sender's incarnation |
| `stream`, `ctr` | `udp`, `tcp` or `bulk` (files), and the sender's count of its frames to `to` on that stream, from 0 in each incarnation |
| `ts`, `echo`, `held` | the round-trip timestamps, in µs: the sender's clock, the newest `ts` it has had from `to` (0: none), and how long ago that arrived ([Round trips](#round-trips)) |
| `clock` | the sender's clock in full, in ms since the Unix epoch, for [cluster time](#cluster-time) |
| `last` | `true` in the frames that say the sender has stopped; otherwise left out |
| `promises` | the sender's [floor promises](#floor-promises-and-agreed-time) in force, `[[floor,from],..]`; left out when there are none |
| `digests` | the sender's last few [state digests](#state-digests), `[[slots,"16 hex digits"],..]`; left out when there are none |
| `msg` | the message: an object with one key, its name (`Record`, `Recorded`, `Decided`, `Forward`, `Status`, `Fetch`, `Entries`, `ReadIndex`, `ReadIndexReply`, `Txt`, `TxtAck`, `Bulk`, files on the bulk stream: `Begin`, `Piece`, `Finish`, `Held`, `Want`, `Refused`, `Abort`, `Wanted`, `ItemPiece`, `NoItem`) |

In messages, a **priority** is `"H"` for the leader's reserved priority and otherwise 16 hex digits, and a read-index **nonce** is `"INC.N"`, because `jq` and JavaScript round 64-bit numbers. In a `Recorded` reply, a value without `cmds` has the commands of the request it answers, and an absent `first` or `agg` is the register's `nil`. A `Record` names its proposer with a random **`pid`** (16 hex digits, new for every proposer a node starts), which the `Recorded` answer echoes: a proposer ignores an answer for another `pid`, as if lost. Without it, a reply held for a node while it restarted (an encrypting node holds messages for a peer until it has a session with it) could reach that node's next proposer for the slot, which would count it as an answer to its own request and fill in its omitted commands wrongly. The model check of floor promises (below) found this. Commands and entries look as they do in `log.jsonl`. For example:

```json
{"Record":{"slot":5,"step":4,"p":{"priority":"H","proposer":0,"cmds":[{"id":{"node":0,"inc":1,"seq":5},"text":"hello"}]}}}
{"Recorded":{"slot":5,"req":4,"step":4,"first":{"priority":"H","proposer":0}}}
```

A node accepts only this header with a valid signature (so `alg` cannot be swapped for `none`). It also drops a frame with another `qpx`, another cluster, another receiver, an unknown field, or one that does not come from the address configured for `from` (for UDP, the port too). The signature covers the whole envelope, so a frame cannot be moved to another cluster or another receiver. Signatures can be checked with standard tools: HMAC-SHA256 over line 1's first part, a dot and line 2. With `encrypt`, a node sends encrypted binary frames instead ([Encryption](#encryption)); every node accepts both kinds.

**Replay window.** Each node keeps, for each peer, the newest incarnation it has accepted and, for each of the two streams, a 4096-counter window like IPsec's (`src/pure/replay.rs`). It drops a frame from an older incarnation, from below the window, or with a counter it has already seen; a newer incarnation starts a fresh window. Only frames that pass every other check reach the window, so forgeries cannot move it. The two streams keep frames queued behind a slow TCP connection from falling out of the window that busy UDP traffic moves along. A dropped frame looks like a lost datagram, which the protocol survives. Counters need not be persisted, because the incarnation is bumped on every start.

**Threads.** One loop owns the core, the storage, the UDP socket, the peer and client listeners and every inbound connection (peers' and clients'), multiplexed with `poll(2)` (a small FFI binding in `src/poll.rs`). A client waiting for its command is a little connection state, not a blocked thread, and is answered when its command is applied, or with an error after 60 s. The only other threads are the per-peer senders. Library callers reach the loop through a channel and a wake-up datagram. `subscribe` returns a bounded channel (1024 events): a subscriber that falls that far behind makes the node wait for it rather than letting memory grow without limit.

A recorder's `Recorded` reply gives its first and aggregate values relative to the request: when a value's commands equal the request's (always the case on the fast path), they are omitted and the proposer fills them in from what it sent at that step. This halves the bytes of a normal round trip.

### Round trips

Each node measures the round trip to each peer without sending anything extra, as TCP's timestamps option does (RFC 7323; `src/pure/rtt.rs`). Every frame carries the sender's clock (`ts`, in µs, modulo 2^32), the newest `ts` it has received from the receiver (`echo`) and how long ago that arrived (`held`). A frame that echoes one of this node's `ts` gives a round trip of `now − echo − held`, all on this node's own clock, so the two clocks need not agree. Every frame is a sample, so an idle pair measures once a heartbeat, and a busy pair constantly.

- **Datagrams only.** A TCP frame may have queued behind large ones, so only frames that came by UDP are echoed and measured.
- **Restarts.** The clock is the wall-clock time when the node started plus the time since, so it carries on across restarts, and an echo of a `ts` from before this incarnation first sent to the peer is ignored.
- **What is kept.** A smoothed round trip (each sample weighs 1/8, as TCP's SRTT), and the lowest sample of the last minute (the path's own delay, without queueing). `NodeStatus::snapshot` publishes both (`rtt_us`, `rtt_min_us`), and the simulator reports them.
- **Cost.** 12 bytes in an encrypted frame, and about 50 in a signed one.

### Cluster time

Each decided slot carries an agreed time, its **stamp**, so that applications can depend on time as they depend on facts (`src/pure/clock.rs`).

- **Clocks in frames.** Every frame also carries its sender's clock in full (`clock`, in ms: `ts` wraps every 71 minutes). It is the system clock, read again as the node runs, so a node follows a time service that sets its host's clock right (or wrong); the round-trip timestamps count time passing, and never jump. From every frame, a node estimates how far each peer's clock is from its own: the peer's clock, plus half the smoothed round trip (measured over UDP), minus its own clock on arrival. Offsets older than a minute are forgotten.
- **Cluster time** is this node's clock plus the median of those offsets, its own (0) included, so with three nodes one wrong clock is outvoted. It is unknown until the node has heard the clocks of enough peers to make a quorum with itself (a single node knows it at once).
- **Stamps.** A proposer stamps its proposal with cluster time when it makes it. The stamp travels with the value, is decided with it, and is written to `log.jsonl` (`at`). Values compare by priority, proposer, commands, then stamp. A `Recorded` reply always carries the stamp, even when it leaves out the commands.
- **The guard.** A node that doesn't yet know cluster time, or whose clock is more than a minute from it (`clock::GUARD_MS`), proposes nothing: a node two minutes fast can't push the cluster's time ahead. Its log says so when it goes out of step and when it comes back, and `NodeStatus::snapshot` reports `clock_offset_ms` and `clock_in_step`.
- **Effective time.** A slot's effective time is the larger of its stamp and the previous slot's effective time, so it never goes back. It depends only on the log, so it is the same on every node and on replay; `subscribe` delivers it with each slot (`LogEvent::time`).
- **Cost.** 8 bytes more in an encrypted frame's header, a field of about 22 bytes in a signed one, and a stamp in every proposal, reply and log line.

### Floor promises and agreed time

Slot stamps give time to slots; floor promises give it to the gaps between them, so that time is agreed while nothing is being appended (`src/pure/floor.rs`). The argument that they are safe is written up separately, not yet published; a model check in the simulator found four errors in the rules as first written, now corrected.

- **A promise** `(floor, from)` says that for slots from `from` this recorder records only values stamped `floor` or later. A recorder makes one, `timing.floor_margin_ms` (default 1 s) below cluster time, whenever that has moved on by half the margin, with `from` beyond every slot it holds a register for, and no lower than the latest `from` heard from any peer (a peer may hold a register anywhere below its own, and a floor that refused a value a peer holds could, with the other nodes down, stop the slot: neither decided nor stale). It is written to `recorder.wal` before any frame carries it (and counts towards the node's own quorum floors only then), and a new promise with the same `from` replaces the last.
- **Every frame carries** the sender's promises in force (those from the log's length on, and the latest before it: usually one or two), in the envelope's `promises`, or before the message in an encrypted frame's plaintext. So they cost no messages, and a lost one is repaired by the next frame.
- **Recorders ignore** a request at slot `s` stamped below their floor at `s` (that of their latest promise whose `from` is at or below `s`): as if it were lost.
- **Stale values.** The *quorum floor* at `s` is the highest floor a quorum of nodes have each promised for `s`, as far as this node has heard. A value stamped below it was never decided and never can be. A proposer completing phase 0 adopts the highest first value that isn't stale (or keeps its own, at the priority it sent it with); it ignores a catch-up to a stale value; and it abandons its own value if that goes stale, so hedging proposes again, freshly stamped.
- **Agreed time** after a log of `len` slots is the later of the last slot's effective time and the quorum floor at slot `len`, in whole seconds (`floor::AGREED_TIME_UNIT_MS`): every later slot's effective time is at least that. It lags cluster time by about the margin while busy; while idle it moves on only as heartbeats bring promises, so it lags by up to about a heartbeat more. Without a quorum it stops. `subscribe` delivers it between slots (`Feed::AgreedTime`, see [Agreed time in the feed](#agreed-time-in-the-feed)).
- **The margin** must comfortably exceed the time a slot takes to decide: a proposal stamped longer ago than that goes unrecorded (and is proposed again, freshly stamped). 0 switches floors off.

### Agreed time in the feed

Agreed time reaches an application as `Feed::AgreedTime` events, so that it can act on time passing (expire a lease, fire a timer) while nothing is being appended, and do so the same way on every node (`Feed::AgreedTime` in `src/runtime.rs`, `NodeCore::agreed_ms`, `Floors::agreed` in `src/pure/floor.rs`).

- **The unit** is `floor::AGREED_TIME_UNIT_MS` (1 s), a protocol constant: the same on every node, and not configurable. Agreed time is rounded down to a whole unit, so an event's `time` is always a whole number of seconds since the Unix epoch, in ms. It has nothing to do with `timing.tick_ms`, which is how often a node checks its retries, heartbeats and hedging.
- **What an event says.** `Feed::AgreedTime { next, time }` says that every slot from `next` on has an effective time of at least `time`. It is a bound on the log's future, not an entry in it: nothing is decided, nothing is written to `log.jsonl`, and nothing is replayed.
- **What moves it on.** Under load, the slots' own stamps carry agreed time forward. While idle, only floor promises do, and they travel only on frames, so an idle cluster's agreed time moves on only as heartbeats arrive (`timing.heartbeat_ms`, 1 s by default). It lags cluster time by about `floor_margin_ms` while busy, and by up to about a heartbeat more while idle. So events are not one unit apart: agreed time can jump by several seconds at once, and a subscriber is sent only the latest agreed time, not each second in between. Lower `heartbeat_ms` for finer steps on an idle cluster.
- **When it is delivered.** On every pass of its event loop, the node feeds each subscriber the slots it has not had yet; then, if the subscriber is caught up with the log, one `Feed::AgreedTime` when agreed time has passed the last one sent to it. So these events only increase, a subscriber that is behind gets none until it has caught up (`subscribe(0)` replays the history without them, then sends the current agreed time), and a full channel holds one back just as it does a slot.
- **When it stops.** Without a quorum, a node cannot rule out a slot being decided at an earlier time, so agreed time stops, and so do the events. With `floor_margin_ms` set to 0 there are no floors, `agreed_ms` is `None` and no `Feed::AgreedTime` is sent; slots still carry their effective times.
- **Using agreed time deterministically.** Where an agreed-time event falls between slots differs from node to node (each has heard different promises, at different moments), so an application must not let an event's position, or its time, change its state. Two things are the same everywhere (the plan's "Proof sketch"):
  - **The bound (P1).** If any node delivers an agreed time of `T` before slot `next`, every node sees slot `next` at an effective time of `T` or later.
  - **Deadlines don't depend on the path.** Suppose state changes with time only through *deadlines*: one due at `D` is processed at the first agreed time of `D` or later, or before applying the first slot whose effective time is `D` or later, whichever comes first. It is processed with its own time, `D`, never the agreed time's, and a deadline scheduled while processing one falls after it. Then processing deadlines up to `t₁` and then up to `t₂` gives the same state as processing them up to `t₂` at once (the plan's lemma). So every node, whichever agreed times it saw, and a replay, which sees none, reaches the same state at every slot (P2 and P3).

  Figures that change continually (an amount divided by the time since something) are better as *read functions* of agreed time: they change no state, so they can't make nodes diverge. An application can offer both: deadlines in its state, and reads that take the agreed time.
- **Checks.** The simulator checks that no slot decided after a node reached an agreed time has an effective time before it (the bound P1, above), and that by the end of a run every node's agreed time lags true time by between the margin and the margin plus 2 s (`agreed_time_keeps_up`). `subscribers_hear_agreed_time_while_idle` in `tests/runtime.rs` checks, over real sockets, that agreed times arrive in whole seconds, increase, and are never ahead of true time.

### State digests

Consensus makes every node's log the same; state digests check that every node's *application* did the same with it, so a bug in determinism (a handler that reads a clock, a rule applied differently) is a loud stop, not silent divergence (`src/pure/digest.rs`).

- **The application publishes** an opaque digest of what it did with the log so far: `NodeHandle::publish_digest(slots, digest)`, or a `DigestHandle` (`NodeHandle::digest_handle`) from another thread (an applier's: it also has `agreed_through`, `compact_log`, `request_snapshot` and `snapshot_installed`). haplak-db publishes every 16 slots.
- **Every frame carries** the sender's last four digests (the envelope's `digests`, or after the promises in an encrypted frame's plaintext), so this costs no messages, and nodes publishing at different paces still meet at the same slots. Each node keeps the last four of every peer's.
- **The verdict** (`NodeHandle::digest_verdict`, `Status::digests`): a node is `Outvoted` at a slot where a quorum of its peers agree on a digest that differs from its own (it is the one that diverged, and haplak-db halts it); otherwise `Disagree` where any peer differs (reported; it carries on, since the other node is likely the wrong one); otherwise `Agree`. Changes are printed unless `quiet`.

### Encryption

With `encrypt` (`--encrypt`), a node encrypts its peer frames, with **forward secrecy**, in the style of WireGuard (`src/pure/session.rs` and `src/pure/link.rs`):

- **Short-lived keys.** Each node agrees fresh keys with each peer in a [Noise](https://noiseprotocol.org/noise.html) handshake, `Noise_NNpsk0_25519_AESGCM_SHA256` (the `snow` crate): fresh X25519 keys on both sides, authenticated by a pre-shared key derived from the secret, `HKDF-SHA256(secret, "haplak-consensus noise psk")`. It agrees new ones every two minutes and erases each key at most three minutes after agreeing it. So traffic recorded today can't be decrypted later, even by someone who steals the secret.
- **One session per direction.** A starts the sessions that carry A's frames to B, and B those for B to A, so two nodes never race. A handshake is one round trip. Until it completes, messages for that peer wait, up to 256 of them for at most 5 s, and are then dropped, as lost datagrams are.
- **No replays, and restarts noticed.** Handshake ids count up within each incarnation, and each handshake message carries its sender's incarnation, authenticated. A node refuses an `init` unless its (incarnation, id) is newer than the newest it has accepted from that peer, and checks that before any Diffie-Hellman work, so a replayed one costs it almost nothing. A handshake carrying a peer's new incarnation means the peer restarted and lost its sessions, so the node starts a new one to it at once.
- **Nothing on disk.** Sessions live only in memory, so crashes, restores and wiped directories can't leave two nodes out of step: at worst they shake hands again.

| Constant | Value | Meaning |
|---|---|---|
| `REKEY_AFTER_MS` | 120 s (or 2^24 frames) | A sender starts a new handshake once its session is this old |
| `REJECT_AFTER_MS` | 180 s | A session is not used, or accepted, after this; its keys are then erased |
| `HANDSHAKE_RETRY_MS` | 1 s, plus up to 250 ms | An unanswered handshake is replaced by a new one, while it is still needed |

**Binary frames.** These start with a type byte, so they are never mistaken for a signed frame (which starts with `ey`). Integers are little-endian.

| Frame | Bytes |
|---|---|
| handshake, 72 bytes | type (1 `init`, 2 `reply`), version (`5`), two zero bytes, `from` (2), `to` (2), the initiator's incarnation (4) and handshake id (8) (a reply copies both), then the Noise message (52: a public key, the sender's incarnation, encrypted, and a tag). The Noise prologue binds the version, the cluster's name, `from`, `to`, the incarnation and the id |
| data, 52 bytes plus the payload | type (4), version, flags (bit 0: compressed, bit 1: the sender has stopped, and this is its last), stream (0 UDP, 1 TCP, 2 bulk), session id (12, the start of the handshake hash), counter (8), the [round-trip](#round-trips) timestamps `ts`, `echo` and `held` (4 each), the ciphertext, and a 16-byte tag. AES-256-GCM, with the 36-byte header as additional data and a nonce of three zero bytes, the stream and the counter (big-endian), so no key and nonce pair is ever used twice. The session stands for the cluster, the sender and receiver, and the sender's incarnation |

The **payload** is the message as [postcard](https://postcard.jamesmunns.com/) (`src/pure/codec.rs`: mirror types of `Msg` with every field always present), compressed with zstd when it is 128 bytes or more and that makes it smaller. Heartbeats and acknowledgements are a few bytes, which zstd would only make longer, while a batch of 16 small commands shrinks to under a third. Decompression is capped at 32 MiB, and happens only after the tag is checked. postcard has no field names, so any change to the messages needs a new format version (a test pins their bytes); nodes of different versions drop each other's frames and log it once, as signed frames of different `qpx` are dropped.

**Turning it on.** Every node answers handshakes and accepts encrypted and signed frames alike: `encrypt` decides only what it sends. So upgrade every node first, then turn `encrypt` on one node at a time. A node that encrypts logs once about each peer that still only signs, and says `encrypting peer frames` when it starts. To read a node's traffic in `tcpdump` while debugging, turn `encrypt` off on that node.

**Checked against other implementations.** `interop/check.py` implements the handshake from the Noise specification on Python's `cryptography` package, and reproduces haplak-consensus's handshake messages byte for byte from a test vector (`cargo test --test interop_vector -- --ignored --nocapture`). It then decrypts a data frame and decompresses it with the `zstd` command.

**What it does not do.**

- The secret is still the whole of authentication: anyone who has it can take part in handshakes as any node, and so read and send traffic from then on. What they can't do is decrypt traffic recorded before.
- Traffic analysis still works: sizes, timing and session ids are visible.
- Compression leaks a little through sizes. A `Record` batches several clients' commands, compressed together, so someone who can both submit commands and watch the peer links could in principle learn about other clients' commands from how well a batch compresses, as the CRIME attack did to TLS.
- A one-way partition stops traffic both ways once a session has to be renewed, because handshakes need replies. haplak-consensus copes with pairs of nodes that can't talk.
- The peer ports still need a firewall that admits only the other nodes.

### Randomness

All pseudo-random numbers come from the crate's own xoshiro256\*\* generator ([`src/pure/rng.rs`](src/pure/rng.rs)). A node keys it on `(seed, node id, incarnation)`, and the simulator keys its own on `seed`. The only OS entropy used is for encryption's handshakes (their fresh X25519 keys), and the simulator gives those its seeded generator instead, so a given `seed` always gives the same simulation.

## Configuration

`haplak-consensus node --config FILE` reads a JSON file. **Every field is optional**, and the defaults below apply to any field you leave out. Fields not listed are rejected, to catch typos.

```json
{
  "id": 2,
  "data_dir": "demo-run/data/n2",
  "seed": 1,
  "peers": [
    {"id": 0, "addr": "127.0.0.1:7100"},
    {"id": 1, "addr": "127.0.0.1:7101"},
    {"id": 2, "addr": "127.0.0.1:7102"},
    {"id": 3, "addr": "127.0.0.1:7103", "name": "f00"},
    {"id": 4, "addr": "127.0.0.1:7104"}
  ],
  "udp_limit": 1232,
  "fsync": false,
  "quiet": false,
  "cluster": "demo",
  "secret_file": "node-secret",
  "encrypt": false,
  "client_port": 7202,
  "timing": {
    "tick_ms": 5,
    "retry_ms": 50,
    "heartbeat_ms": 1000,
    "hedge_delay_ms": 100,
    "fetch_batch": 64,
    "adaptive_hedging": true
  }
}
```

| Field | Default | Meaning |
|---|---|---|
| `id` | `0` | This node's id. It must be one of the ids in `peers`. |
| `data_dir` | `haplak-consensus-data/n<id>` | Where the log, recorder state and incarnation number live, relative to the working directory. It must be different for every node. |
| `seed` | `1` | Key for the in-module PRNG. |
| `peers` | 5 nodes, `127.0.0.1:7000` to `7004` | **Every** cluster member, including this node. Ids must be `0..n−1` with no gaps, `n` must be odd (1, 3, 5, …; 1 is for local development only), and every node must have the same list. `addr` is used for both UDP and TCP, so on a single box each node needs its own port. A peer may have a `name` (one label of letters, digits and `-`, unique, compared without case): it is served in DNS beside `nodeN`, put on the node's certificate by haplak-tls, and shown in logs (`[n3 f00]`). |
| `udp_limit` | `1232` | Peer frames shorter than this many bytes use UDP; longer ones use TCP. At 512, any batch of three or more commands went by TCP; `examples/consensus-bench.rs --udp-limit` compares values. |
| `fsync` | `false` | Whether to `fsync` the log and recorder state on every write (and the data directory after every file replacement). |
| `quiet` | `false` | Whether to suppress the per-event output on stdout. |
| `cluster` | `"haplak-consensus"` | The cluster's name; every peer frame carries it, and frames from another cluster are dropped. Every node must use the same value. Give clusters on the same network different names, especially if they share a secret. |
| `secret` | none: this or `secret_file` is needed | A shared secret of at least 32 bytes, the same for every node: a node without one does not start. Every peer frame is signed with it, with HMAC-SHA256 (see [Peer frames](#peer-frames)), and unsigned or badly signed frames are dropped. A frame is also dropped unless it comes from the address configured for the node it claims to be from (for UDP the port too), and repeats are dropped by the replay window. With `encrypt`, frames are encrypted instead. Given as `--secret` it can be seen by other users of the host (in `ps`); prefer `secret_file`. |
| `secret_file` | none: this or `secret` is needed | A file holding the shared secret instead (its contents, less one trailing newline), read when the node starts, so the secret appears neither in the config nor on the command line. Not together with `secret`. |
| `encrypt` | `false` | Encrypt this node's peer frames, with keys agreed every two minutes and erased soon after; see [Encryption](#encryption). Every node accepts encrypted and signed frames, so it can be turned on one node at a time. |
| `client_port` | none | Accept client submissions over TCP on this port, on `127.0.0.1` and `::1` only. Without it there is no client listener. On a single box each node needs its own. |
| `dns` | none | Serve DNS for the cluster; see [DNS](#dns-the-dns-feature). Without it no DNS is served. `"dns": {}` serves it with every default. |
| `blobs.max_bytes` | `104857600` (100 MiB) | The largest file a node accepts. |
| `blobs.incoming_hours` | `24` | An upload no decided slot names is deleted after this many hours. |
| `blobs.orphan_grace_minutes` | `60` | The background sweep deletes a blob no longer live once it has been so (and its file this old) for this long. |
| `blobs.min_free_bytes` | `1073741824` (1 GiB) | A node refuses a file (or a peer's) that would leave less free space than this on its data directory's disk. |
| `compaction.segment_bytes` | `67108864` (64 MiB) | A log segment is closed, and the next begun, at this size. The last two are held in memory. |
| `compaction.segment_max_minutes` | `60` | Or once it has been open this long, however small, so that compaction can delete it. |
| `compaction.keep_slots` | `10000` | When the application compacts, keep at least this many slots below the point it covers. |
| `compaction.keep_minutes` | `60` | And at least this many minutes of log (by the slots' effective times), if more. |
| `compaction.keep_bytes` | `34359738368` (32 GiB) | But never more than this much log (whole segments). |
| `compaction.keep_max_minutes` | `1440` | And never a slot more than this many minutes older than now, so a deleted value leaves the log within a known time. |
| `compaction.archive_dir` | none | Copy each segment here before deleting it. Off by default: an archive keeps what compaction would otherwise forget, personal data included. |
| `compaction.snapshot_keep_minutes` | `10` | Keep a snapshot written for a peer this long after its last use, so several lagging peers share one. |
| `timing.tick_ms` | `5` | How often retries, heartbeats and hedging are checked. |
| `timing.retry_ms` | `50` | When to retransmit unanswered `Record` requests and re-forward commands. |
| `timing.heartbeat_ms` | `1000` | A `Status` heartbeat goes to a peer that has been sent nothing else for this long. Lower it for faster liveness on an idle cluster: DNS's `alive_ms` defaults to 2.5 times this. |
| `timing.hedge_delay_ms` | `100` | The base hedging delay `δ`; rank `r` waits `r × δ`. With adaptive hedging it is the upper bound. |
| `timing.fetch_batch` | `64` | The maximum number of entries per catch-up reply. |
| `timing.adaptive_hedging` | `true` | Derive `δ` from the measured round-trip time (four of them, between a tenth of `hedge_delay_ms` and `hedge_delay_ms`). |
| `timing.floor_margin_ms` | `1000` | How far below cluster time this node's [floor promises](#floor-promises-and-agreed-time) are; agreed time lags cluster time by about this much. 0 switches floor promises off. |

The same fields are available as command-line flags (`--id`, `--data-dir`, `--seed`, `--peer ID=HOST:PORT` or `--peer ID=HOST:PORT,NAME` (repeated), `--udp-limit`, `--fsync`, `--quiet`, `--cluster`, `--secret`, `--secret-file`, `--encrypt`, `--client-port`, `--tick-ms`, …, `--keep-slots`, `--archive-dir`, …, and `--dns` with the `--dns-*` options), because the file and the flags are parsed into one shared struct, `NodeConfig`. `--config` cannot be combined with the other flags. The `Timing` struct is also shared with `haplak-consensus sim`. `haplak-consensus config [flags]` prints the resulting JSON, which is a convenient starting point for a config file.

## Command line

| Command | Purpose |
|---|---|
| `haplak-consensus node --config n0.json` | Runs a replica until it is killed. |
| `haplak-consensus node --id 3 --client-port 8003` | Runs a replica with defaults (5-node localhost cluster), taking clients on port 8003. |
| `haplak-consensus submit --to HOST:PORT [--timeout-ms 5000] [--key KEY] TEXT` | Appends `TEXT` through the node whose client address (`127.0.0.1` or `[::1]` and its `client_port`) is `--to`, and waits for the commit. It prints `committed slot N id X`, or exits 1. A timed-out string may still be committed later; resubmitting it with the same `--key` never commits it twice. |
| `haplak-consensus sim [--seed N] [--loss 0.05] [--verbose] …` | Runs the simulation; see `haplak-consensus sim --help`. |
| `haplak-consensus config [flags or --config FILE]` | Prints the effective configuration. |

## Using it as a library

```rust
use haplak_consensus::{NodeConfig, Peer, Timing};

let node = haplak_consensus::spawn(NodeConfig {
    id: 0,
    peers: vec![/* Peer::new(id, addr), … for every node */],
    data_dir: Some("state/n0".into()),
    secret_file: Some("node-secret".into()), // the same for every node
    timing: Timing { hedge_delay_ms: 50, ..Timing::default() },
    ..NodeConfig::default()
})?;
let (slot, _id) = node.submit_wait("hello", std::time::Duration::from_secs(5))?;
let log: Vec<String> = node.log();
node.shutdown()?;
```

`spawn` starts the node's threads (and its DNS server, when `dns` is set) and returns a `NodeHandle`, which provides `submit` (returning a channel), `submit_wait`, `submit_keyed` and `submit_wait_keyed` (with an idempotency key), `log`, `entries`, `subscribe(from)`, `read_index(timeout)`, `set_txt(records)`, `txt_handle()`, `set_records(records)`, `set_serving(serves)`, `status()`, `client_addrs()`, `dns_addrs()`, `shutdown`, `request_stop` (a shutdown without waiting, from a shared `&self`: for a program whose database still holds the handle) and `join`:

- The submit methods fail with "node has stopped" once the node has stopped, "timed out" when the wait runs out (the command may still commit later), or a refusal (a command over 1 MiB, or too many pending).
- `subscribe(from)` returns a channel of `Feed`s: a `Feed::Slot(LogEvent { slot, index, entry, time, duplicates })` for each decided slot from `from` onwards, past and future, in slot order, and, between them, a `Feed::AgreedTime { next, time }` whenever [agreed time](#floor-promises-and-agreed-time) moves on while the subscriber is caught up (`entry.cmds` are the slot's commands, `index` is the global index of the first of them, `time` is the slot's effective time ([Cluster time](#cluster-time)), and `duplicates[i]` marks a command that repeats an earlier one and must not be applied). Unless the application compacts the log, `subscribe(0)` replays the whole history; a subscription from a slot compacted away gets `Feed::Compacted { base }`, and slots again once a snapshot is installed. A subscription behind a snapshot that has arrived gets `Feed::Snapshot { slot, file }`. This is how a replicated state machine consumes the log. A subscription is a position in the node's log: when a subscriber has 1024 events unread, the node simply sends it nothing more until it reads some, so a slow (or stalled) subscriber never holds the node up.
- `submit_with(text, items)` (or `submit_with_keyed(text, key, items)`, and `submit_wait_with_keyed`, with an idempotency key) submits a command referring to [blobs](#blobs) a quorum already holds. `receive()` starts an upload (an `Incoming`: `write`, then `finish(timeout)`, which returns the commitment once a quorum holds it). `blobs()` reads blobs (`read`, `open_file`, `state`, `counts`).
- `compact_log(upto)` [compacts](#the-log-and-compacting-it) the log below `upto`, less the tail `compaction` keeps, and returns the new base (`None`: nothing to drop). Call it only once your state after every slot below `upto` is durable, and confirmed: `digest_agreed_through()` is the highest slot count at which a quorum (this node included) published the same [state digest](#state-digests). `entries()` and `log()` return what the log still holds.
- `serve_snapshots(source)` lets peers fetch [snapshots](#the-log-and-compacting-it) of your state: `source` is a `SnapshotSource`, whose `write_dump(dir)` writes a dump file in `dir` and returns its slot and path. `request_snapshot()` asks for one (after `Feed::Compacted`); `Feed::Snapshot { slot, file }` brings it, and `snapshot_installed(slot)` says it is installed. Its optional `tracks_items()` and `live_items(shard)` say which blobs your state still references (see the background sweep, under [Blobs](#blobs)); `sweep_blobs_now()` starts a sweep at once. A `DigestHandle` (`digest_handle()`) does `compact_log`, `request_snapshot` and `snapshot_installed` from another thread, and reads `agreed_through` and `log_bytes`.
- `read_index(timeout)` returns the [read index](#read-index-linearisable-reads): every slot decided before the call is below it. Wait until your applied state reaches it to read linearisably.
- `set_txt(records)` replaces this node's [short-lived TXT records](#short-lived-txt-records), which every node's DNS then serves, and returns their generation; `txt_handle()` gives a cloneable `TxtHandle` that does the same from other threads.
- `set_serving(serves)` says whether the application can serve on this node, or is stopping: while it can't, the node's DNS lists it last rather than first ([the order](#what-it-answers)); `status().serves()` reads it back. A node serves until told otherwise.
- `status()` returns a `NodeStatus`, a cheap cloneable reader of the node's view of the cluster, for any thread, which does not keep the node running (the DNS server uses it):
  - `known_decided()`: the longest log length this node has heard of (its own, or a peer's from heartbeats and other messages). Before that slot, everything has been decided.
  - `leader()`: the current leader as this node sees it: the leader of its first undecided slot, which is where it forwards submissions. It may be a node that has died (leadership only moves as slots are decided).
  - `last_heard()`: for every node, how long ago this node last received any message from it (a working peer sends something at least every `heartbeat_ms`), or `None` if it has not since starting; `functioning(window)` turns that into "heard within `window`, and not stopped". The node itself always counts as functioning.
  - `dropped_large()`: large frames dropped because a peer's TCP queue was full (the peer was unreachable or slow).
  - `txt_acked(generation)`: for every node, whether it holds that generation of this node's TXT records (so that its DNS serves them); `txt_records()`: the TXT records this node serves now.
  - `snapshot()`: all of it at one moment, as a `Status` (which serialises to JSON), for status pages and monitoring: this node's id, name, cluster, incarnation and uptime; the leader; its own log's length and the longest it knows of; its log's base, bytes on disk and compactions, `needs_snapshot`, snapshots served and installed, and a snapshot wanted, arriving or waiting (`snapshot`); dropped frames; its clock's offset from cluster time and whether it is in step ([Cluster time](#cluster-time)); what its [state digests](#state-digests) say (`digests`); and for every node (a `PeerStatus`) its id, name, address, how long since it was last heard from, whether that is within `alive_ms` (the DNS `alive_ms`, or 2.5 heartbeats), whether it has said that it was stopping (`stopped`; such a node isn't `functioning`), and the [round trip](#round-trips) to it (`rtt_us` smoothed, `rtt_min_us` the lowest in the last minute). `Status::quorum()` says whether a majority is functioning.

A node stops on its own, with an error that `join` (or `shutdown`) returns, if its storage fails or if it ever sees a decision that disagrees with its log (a safety violation: it stops at once rather than carry on with a log that may differ). [`examples/embedded.rs`](examples/embedded.rs) runs three nodes in one process.

To drive the protocol yourself, use `pure::node::NodeCore`, a sans-IO state machine. You call `submit`, `on_message` and `on_tick` with the current time in milliseconds, and carry out the returned `Output`s (`Send`, `SaveRecorder`, `SaveLead`, `Applied`, `ReadIndex`, `NeedSnapshot` and `Note`) in order, and call `compact` with a `Base` (from `Log::base_at`) to drop the log's prefix; `Applied` is both "append this entry to the log durably" and "apply it". `read_index` starts a read-index request; `leader` and `last_heard` give the node's view of the cluster. `pure::durable` holds the on-disk formats and the rules for keeping them, and `pure::link::Link` the sealing of outbound messages and the checks on inbound frames (with encryption's sessions), for a runtime of your own.

## DNS (the `dns` feature)

A node can serve authoritative DNS for the zone delegated to its cluster, so that users can find the cluster, any one node, or the current leader by name. This is the `dns` Cargo feature, **on by default**; `cargo build --no-default-features` leaves it out. Even when built in, a node serves DNS **only when its configuration has a `dns` object** (`--dns` on the command line); without one it does exactly what it does without the feature. A build without the feature refuses to start from a config file that has a `dns` object, rather than silently running without the DNS it was configured for.

- **An application reachable by name.** Production applications embed haplak-consensus as a library: each node runs the application, with haplak-consensus replicating its state, and users (browsers, through `www`, for example) reach it by name. Only functioning nodes are served, so users are steered away from dead ones.
- **No external infrastructure.** The cluster needs no load balancer and no health-checking DNS provider, only the parent zone's delegation. It stays reachable for as long as it stays available, through the same failures.
- **Operator visibility.** `nodeN` and `leader` let operators, monitoring and scripts find a particular node, or the one currently leading, without consulting the config.

The client port (`client_port`, and `haplak-consensus submit`) is for tests and the demo, not for production. DNS is not how remote haplak-consensus clients find a node to submit to.

DNS steers users rather than failing them over: answers carry a short TTL (`ttl`, 5 s by default), but resolvers and browsers may cache them for longer, so the application must still cope with a node that dies while users are connected to it.

### What it answers

With the default names, in the zone `cluster.example.com`:

| Query | Answer |
|---|---|
| `cluster.example.com` A/AAAA | the addresses of every **functioning** node, the answering node's first (below) |
| `www.cluster.example.com` A/AAAA | the same (an alias of the zone) |
| `t1734459.live.cluster.example.com` A/AAAA: any one label under `live`, but `_acme-challenge` | the same: a live page moving to another node (haplak-view) asks for a name never asked for, which no browser or resolver can hold an old answer for |
| `live.cluster.example.com` | an empty answer (NODATA): it exists, so that no resolver concludes that nothing lies below it. `live` is reserved, like the leader's name |
| `nodeN.cluster.example.com` A/AAAA | node N's addresses, **whether functioning or not** |
| `NAME.cluster.example.com` A/AAAA | the same, for a node whose peer has a `name` |
| `leader.cluster.example.com` | a CNAME to the leader's `nodeN` name, with its A/AAAA in the same answer; **SERVFAIL** while the leader is not functioning |
| `cluster.example.com` NS | every node's `nodeN` name (functioning or not), with glue |
| `cluster.example.com` SOA | the zone's SOA, naming the answering node as primary and `hostmaster.cluster.example.com` as the mailbox |
| a name with the [application's records](#an-applications-own-records), e.g. the zone's MX | those records |
| a name with [short-lived TXT records](#short-lived-txt-records), e.g. `_acme-challenge.www.cluster.example.com` TXT | every node's records for it |
| any other name in the zone | NXDOMAIN, with the SOA (NODATA if a TXT record lies below it, since the name then exists) |
| a known name, another type (for example `node1` MX) | an empty answer (NODATA), with the SOA |
| a name outside the zone, a zone transfer, a class other than IN | REFUSED |

Answers are authoritative (AA). Both IPv4 and IPv6 work throughout: a node may have any number of addresses of either family, A queries return its IPv4 ones and AAAA its IPv6 ones, and the server can listen on IPv4 and IPv6 addresses. Every name is configurable; the behaviour is not.

**Functioning** means the answering node has received a message (any message, heartbeats included) from that node within `alive_ms` (by default 2.5 times `heartbeat_ms`, so 2.5 s), and that the node hasn't said since that it was stopping. An idle peer sends a heartbeat every `heartbeat_ms` (1 s by default), so one lost datagram does not count against it; a busy one is heard from far more often. With the defaults, a node that dies stays in the answers for up to 2.5 s (one that is stopped leaves them at once); for faster detection, lower `heartbeat_ms` (`alive_ms` follows it), as `demo-dns.sh` does (100 ms). The answering node always counts itself. Each node answers from its own view, so for a moment after a failure, or in a partition, different nodes can give different answers.

**The order** of the zone's (and its aliases' and `*.live`'s) addresses puts the answering node first: a resolver often asks the name server nearest it, so the answering node is likely the nearest to the visitor too, where answering in order of id would send everyone to node 0. The other functioning nodes follow, by the lowest round trip this node measured to each in the last minute (those not yet measured last, by id). Resolvers may reorder an answer (Unbound rotates them), so this makes the nearest node likelier, no more. A node whose application says it can't serve, or is stopping (`NodeHandle::set_serving(false)`), lists itself last; haplak says so while its `/up` would answer 503. A node without a majority (it hears too few) lists every node, those it can't hear first, since those it hears are cut off with it, and itself last. It never answers with an error, so a cluster that is wholly down still resolves, and visitors return as it does.

**The leader** is the leader of the answering node's first undecided slot, which is the node it forwards client submissions to. Leadership follows the decided log (the winner of slot `k − 8` leads slot `k`), so it only moves as slots are decided: in an idle cluster whose leader has died, `leader` stays SERVFAIL until something is submitted, hedging gets slots decided by another node, and that node leads eight slots later.

### Delegation

The parent zone must delegate the cluster's zone to every node, with glue, for example in `example.com`:

```
cluster.example.com.        IN NS   node0.cluster.example.com.
cluster.example.com.        IN NS   node1.cluster.example.com.
cluster.example.com.        IN NS   node2.cluster.example.com.
node0.cluster.example.com.  IN A    192.0.2.10
node0.cluster.example.com.  IN AAAA 2001:db8::10
...
```

The nodes' own NS answers list the same names, so the delegation and the zone agree. Resolvers reach whichever nodes are up, and any of them answers.

### Running it

```sh
haplak-consensus node --id 0 --peer 0=192.0.2.10:7000 --peer 1=192.0.2.11:7000 --peer 2=192.0.2.12:7000 \
    --dns --dns-addr 0=192.0.2.10 --dns-addr 0=2001:db8::10    # and so on for nodes 1 and 2
dig @192.0.2.10 leader.cluster.example.com
```

`--dns` turns DNS on with every default; the other `--dns-*` options need it. Port 53 needs privilege. Rather than running as root, grant the binary that one capability: `sudo setcap cap_net_bind_service=+ep target/release/haplak-consensus`. For development, listen on a high port instead (`--dns-listen 127.0.0.1:5300`, then `dig @127.0.0.1 -p 5300 …`). The DNS sockets are bound before anything else starts, so a node that cannot bind them does not start at all.

### DNS configuration

The `dns` object of a config file (`haplak_consensus::dns::DnsConfig` in the library) has these fields, every one optional; unknown fields are rejected:

```json
"dns": {
  "zone": "cluster.example.com",
  "aliases": ["www"],
  "node_name": "node{id}",
  "leader_name": "leader",
  "hostmaster": "hostmaster",
  "addrs": [
    {"id": 0, "ip": "192.0.2.10"}, {"id": 0, "ip": "2001:db8::10"},
    {"id": 1, "ip": "192.0.2.11"}, {"id": 1, "ip": "2001:db8::11"},
    {"id": 2, "ip": "192.0.2.12"}, {"id": 2, "ip": "2001:db8::12"}
  ],
  "port": 53,
  "listen": [],
  "ttl": 5,
  "node_ttl": 300,
  "alive_ms": 25000
}
```

| Field | Flag | Default | Meaning |
|---|---|---|---|
| (the object itself) | `--dns` | absent: no DNS | Serve DNS. |
| `zone` | `--dns-zone` | `cluster.example.com` | The zone delegated to the cluster. |
| `aliases` | `--dns-alias` (repeatable) | `["www"]` | Names, relative to the zone, answered like the zone itself (not `live`, nor under it: those are reserved). |
| `node_name` | `--dns-node-name` | `node{id}` | The label naming each node; `{id}` is replaced by the node id. |
| `leader_name` | `--dns-leader-name` | `leader` | The name, relative to the zone, that is a CNAME for the leader. |
| `hostmaster` | `--dns-hostmaster` | `hostmaster` | The SOA's mailbox, relative to the zone. |
| `addrs` | `--dns-addr ID=IP` (repeatable) | each node's peer IP | The addresses served for each node. A node not listed gets the IP of its peer address. |
| `port` | `--dns-port` | `53` | The port used when `listen` is empty. |
| `listen` | `--dns-listen HOST:PORT` (repeatable) | `port` on each of this node's `addrs` | Where this node serves DNS, over UDP and TCP. |
| `ttl` | `--dns-ttl` | `5` | TTL (s) of answers that follow the cluster's state (the zone, its aliases, the leader), of the SOA, and of negative answers. |
| `node_ttl` | `--dns-node-ttl` | `300` | TTL (s) of node names and NS records. |
| `alive_ms` | `--dns-alive-ms` | 2.5 × `heartbeat_ms` (2500) | A node is functioning if heard from within this many ms, and not stopped. |

The names must be distinct, and none of them may look like a node name (an alias `node2` is refused). Names are matched without regard to case.

In the library, set `dns: Some(haplak_consensus::dns::DnsConfig { zone: "db.example.net".into(), ..Default::default() })` in the `NodeConfig`; `NodeHandle::dns_addrs()` says where it is served.

### Short-lived TXT records

Any node can have every node's DNS serve TXT records for a while, without anything entering the log: `NodeHandle::set_txt` replaces the node's own set (at most 32 records, values of at most 255 bytes, each living at most an hour). The use in mind is the ACME DNS-01 challenge (see [`haplak-tls`](../haplak-tls/README.md)): Let's Encrypt may ask any of the cluster's name servers, so a node's challenge value must be served by all of them.

- **Shared by peer message.** A node announces its whole set, with a generation number (its incarnation in the top 32 bits), in a `Txt` message to every peer, which replaces whatever it held from that node with a newer generation and answers `TxtAck`. The announcement is resent, backing off from `retry_ms` to 5 s, to each peer that has not acknowledged it, for as long as any of the records could still be held. `NodeStatus::txt_acked` tells the owner when every node serves the set.
- **Nothing durable.** Records expire on their own (each carries the time it has left, so clocks need not agree). A peer that restarts says hello, is sent the set again, and drops what it held from a peer that says hello (that peer's new incarnation announces afresh).
- **Answers.** TXT answers carry the zone's `ttl`. The names between a record and the apex exist (they answer NODATA, not NXDOMAIN), so resolvers that minimise query names still find the record. Records outside the zone are never served, and the leader's name, being a CNAME, has none.

### An application's own records

`NodeHandle::set_records` gives a node's DNS server MX, TXT and SRV records of the application's, served beside the generated ones:

```rust
node.set_records(&[
    AppRecord::mx("", 300, 10, "mx.mail.example.com"),
    AppRecord::txt("_dmarc.example.org", 300, "v=DMARC1; p=none"),
])?;
```

- Each call replaces the whole set. Names are relative to the zone.
- They aren't sent to peers, and aren't kept over a restart. Derive them from replicated state, and call it on every node, at its start and whenever that state changes: then every node serves the same.
- A text may be up to 8192 bytes: it's cut into the 255-byte strings DNS allows. An answer too long for UDP is fetched over TCP, as any is.
- The `leader` name is a CNAME, so records given to it are never served.

### How DNS works

- **The view.** The core records when each peer was last heard from, and the runtime publishes that and the current leader through `NodeStatus` (atomics, so reading never waits for the protocol loop). Each query takes a fresh `View` from it.
- **Its own threads.** Each listening address has a UDP thread and a TCP thread beside the protocol loop, so DNS load never delays consensus. Over UDP a response is limited to 512 bytes, or to the client's EDNS size up to 1232. A response that does not fit is sent truncated (TC), and the client retries over TCP. A TCP connection may carry any number of queries (RFC 7766), is closed after 10 s without one, and at most 64 are served at once. `shutdown` stops the DNS server before the node.
- **Pure core.** The wire format (`src/pure/dns/wire.rs`) and the answer to every query (`src/pure/dns/zone.rs`) are pure code, tested without sockets. Parsing never panics on malformed input (tested on random bytes and every truncation); a malformed query gets FORMERR, an unknown opcode NOTIMP, an EDNS version other than 0 BADVERS, and a message that is itself a response gets nothing.
- **Limitations.** No DNSSEC, and no zone transfers (the zone's content is computed per query, so secondaries would serve stale data). The SOA serial is always 1, since there is no zone content to version. Liveness is each node's own view, not a cluster-wide agreement.

## The simulation (`src/sim/`)

The simulator runs the same `NodeCore` code as a real node, with simulated time, network and disks. Messages travel as real signed frames (or, with `--encrypt`, real encrypted ones after real handshakes, whose randomness comes from the seed), through each node's real `Link` (so repeats, and frames from an earlier incarnation of their sender, are dropped as a real node drops them). Each node's data directory is the bytes of its two files, written by the same policy as the real storage (`pure::durable::Wal`) and read back on restart by the same recovery code. A **min-heap** holds every future event:

- packets in flight;
- each node's next tick alarm;
- client submissions;
- scripted faults.

The root is always the earliest event. The simulator repeatedly pops the root, sets the clock to that event's time and handles it. Handling an event may push new events, for example the packets a node sends, each with a random latency. Ties are broken first in, first out, so a seed fully determines the run.

**The harness and the application.** `src/sim/harness.rs` is everything below the application: time, the network, disks, kills and restarts, the fault schedules, and the protocol's checks. It is generic over an `App` (hooks for a node starting, applying an entry, answering a read index, and crashing, plus the application's own events), and `harness::run_with(&cfg, &mut app)` runs it. `haplak-consensus sim` (`src/sim/mod.rs`) is one application: a toy whose state is the log itself, with clients that submit strings (some naming blobs, uploaded first) and make read-index requests. haplak-db's simulation (`haplak-db/tests/sim.rs`) is another, with a database on every node. Splitting the harness out left `haplak-consensus sim`'s output byte for byte as it was.

**Compaction and snapshots.** Every `--compact-every` slots (40) a node compacts its log, keeping `--keep-slots` (10), up to what its application's state covers (`App::covered`); 30% of compactions "crash" between writing the base and dropping the lines below it. A node that comes back after its peers have compacted past it needs a snapshot: the harness brings one from a live peer after a random delay (the node may die meanwhile, and ask again), installs the peer's state at its applied slot with the peer's base, and checks the node's history against every decision. An application that can't take snapshots (`App::snapshots`, false by default) is never compacted past any node's log. A restart recovers the application's state below the base from what it covered at the last compaction or snapshot.

**The hot window.** Each node holds only the last two stretches of `--cool-every` slots (15) of its log, as the runtime holds its last two segments; a fetch below that is answered "from disk" (`Output::ServeFetch`, the report's `cold fetches`), and a base below it is worked out from the checkpoint before it, as the runtime's storage does. A restart reads the whole log back, then cools again.

### Fault schedules

`--schedule fixed` (the default) follows `demo.sh` as closely as possible: the same five nodes, the same submission rate (every tenth string is 1500 bytes, forcing TCP) and the same fault schedule (`fixed_schedule()` in `src/sim/mod.rs`):

| Time | Event | Live nodes |
|---|---|---|
| 2.0 s | kill n0 (the initial leader) | 4 |
| 3.5 s | restart n0 | 5 |
| 5.0 s | kill n1, n2 | 3, exactly a quorum |
| 6.5 s | kill n3 | **2, below quorum: nothing can commit** |
| 9.0 s | restart n1 | 3, quorum restored |
| 10.0 s | restart n2, n3 | 5 |
| 11.5 s | kill the current leader | 4 |
| 13.0 s | restart every dead node | 5 |
| 13.0–28.0 s | stable operation: all five nodes up, clients still submitting | 5 |
| 28.0 s | clients stop; the run ends at 30 s | |

`--schedule random` generates a schedule from the seed instead, with every 150 to 1200 ms one of:

- a kill of a random node or of the current leader, with up to three nodes dead at once (so sometimes below quorum), restarted after a delay that is often only a few ms and never more than 3 s;
- a **leader flap**: the leader is killed and restarted within 0 to 3 ms, while the link from its first hedger to it is cut for a short time (the tightest form of the restarted-leader race described under hedging);
- a **partition**: one or two nodes cut off from the rest, symmetrically or one way, for 0.2 to 2.5 s.

Everything is back to normal by 13.5 s.

### Faults that need no schedule

- **Kills take effect part-way through a batch of outputs.** A node carries out each batch of outputs either in order, flushing its writes before anything leaves it (all the core relies on), or as the runtime does (every write, one flush, then the rest), at random. A killed node carries out a random prefix of the batch, so it can die after sending a message but before the next disk write. Writes not yet flushed are lost, except for some first part of each file's buffer, which may end in a torn line, just as a process killed with lines still in its write buffers. `--clean-kills` turns this off.
- **UDP datagrams are lost** with probability `--loss` (default 5%) and **duplicated** with probability `--dup` (default 2%), and latency varies between `--latency-min-ms` and `--latency-max-ms`, so messages are also reordered. **Clocks may be wrong:** `--clock-skew-ms 0,-20000,120000` sets how far each node's clock is from true time, by node id, and `--clocks-set-ms 4000` sets them all right at that moment, as a time service would. TCP is reliable but pays roughly three one-way trips for its handshake, and is refused by dead nodes.

Each simulated node also runs a toy application whose state is simply the full history of entries, checked against every decision. Nodes restarted after a long absence catch up by fetching every entry they missed.

### Checks

After the scenario, the simulator keeps running without faults or new submissions (for up to `--drain-ms`) until every node is idle with an identical log. Throughout the run and at the end it checks that:

- every decision any node applies, in any incarnation (including the history it reloads from disk on restart), agrees with every earlier decision for that slot;
- no command is decided twice;
- every acknowledged string was applied (not skipped as a repeat) at the slot it was acknowledged at;
- no node sends two different commands at leader priority for one slot, across its incarnations (the fast path is only safe if it never does);
- no disk ever loses a recorder register or lead mark for a slot whose decision is not yet durable in its log: checked at every WAL rewrite (which replaces the file at once) and on every restart;
- each restarted node's stored duplicate flags agree with a replay of its log;
- every read index (requested every 50 ms at a random live node) is at least one more than the highest slot acknowledged to a client before the request was made;
- with `--encrypt`, no (key, nonce) pair is ever used twice: no two data frames share a session, stream and counter;
- [blobs](#blobs) (every `--items-every`th submission names one, uploaded first): every decided blob is held by some node;
- [floor promises](#floor-promises-and-agreed-time) (on by default; `--floor-margin-ms` sets the margin, and 0 switches them off): no disk loses a node's latest promise; no decided slot is stamped below a floor that any quorum promised for it, as any node ever held it; and no slot after a node reached an agreed time has an effective time before it (the bound P1, above). The report counts how often each of the rules fired;
- [state digests](#state-digests) of the toy application (a hash chain over the entries each node applied, published every 16 slots): every node agrees at the end. `--corrupt-digests 2` makes node 2's wrong, and a test checks that it, and only it, is outvoted.

It exits 1 on any violation. Try `--hedge-delay-ms 0 --loss 0.3` to make all proposers contend, which exercises the randomised multi-round path.

## The demo (`demo.sh`)

`demo.sh` builds the release binary and writes five config files (`demo-run/n0.json` …, peer ports `BASE_PORT` to `BASE_PORT+4`, default 7100, and client ports `CLIENT_BASE_PORT` to `CLIENT_BASE_PORT+4`, default `BASE_PORT+100`). It then starts five nodes and runs the schedule above for about 30 seconds (the last 17 with every node up), submitting a string every 100 ms to a random live node. Finally it waits for the logs to converge, kills the nodes and runs the same checks as the simulator on the `log.jsonl` files. The node output is in `demo-run/n*.out`, and the timeline is in `demo-run/timeline.txt`. You can set `SEED`, `BASE_PORT`, `CLIENT_BASE_PORT`, `RUN` (the output directory), `HEARTBEAT_MS` (default: haplak-consensus's own), `ADAPTIVE_HEDGING` (`true` or `false`; default: haplak-consensus's own, `true`) and `ENCRYPT` (`1`: the nodes encrypt their frames) in the environment. The nodes share a secret made for the run.

`demo.sh` can be extended: `HOOKS` names a bash file, sourced at start-up, that may define `hook_config I` (extra JSON for node I's config), `hook_after_action LABEL` (after the start and after each scheduled action), `hook_converged` (before the nodes are killed) and `hook_verify` (a non-zero status fails the demo).

### The DNS demo (`demo-dns.sh`)

`./demo-dns.sh` runs `demo.sh` with those hooks: every node gets a `dns` object, and the DNS answers are checked along the way. It needs `dig`, and haplak-consensus built with the `dns` feature (the default).

A round of checks runs 0.8 s after the nodes start and after every scheduled action (in the background, so clients keep submitting), and once more when the logs have converged. Each round asks every live node:

| Query | Over | Expected |
|---|---|---|
| `cluster.example.com` A | UDP, IPv4 | the IPv4 addresses of exactly the live nodes |
| `www.cluster.example.com` AAAA | UDP, IPv6 | the IPv6 addresses of exactly the live nodes |
| `nodeN.cluster.example.com` A, every N | TCP, IPv4 | node N's address, dead or alive |
| `leader.cluster.example.com` A | TCP, IPv6 | CNAME `nodeL` and its address, L being the leader of that node's first undecided slot according to its `log.jsonl`; SERVFAIL if L is dead |

Because answers follow each node's own view, a check retries for up to 2 s; a check during which a node is killed or restarted is skipped rather than failed. Any failed check is reported at once (`DNS FAIL …` in the timeline) and fails the demo. The served addresses are documentation addresses (`192.0.2.1N`, `2001:db8::1N`), since they are only data here; the nodes serve DNS on `127.0.0.1` and `::1`, ports `DNS_BASE_PORT` (default `BASE_PORT + 50`, so 7150) to `DNS_BASE_PORT + 4`.

The output is in `demo-dns-run/` (`timeline.txt`, `n*.out`, and each round's results in `dns/`), so it does not replace the plain demo's `demo-run/`. The environment variables are those of `demo.sh`, plus `DNS_BASE_PORT` and `DNS_IPV6` (set it to 0 where `::1` is not available). It sets `HEARTBEAT_MS` to 100 and `alive_ms` to 500, so that a killed node drops out of the answers within its checks' time.

## Code layout

```
src/
  pure/            pure code: no IO, clocks or threads
    types.rs       NodeId, Slot, Step, CmdId, Command, Proposal, Entry
    rng.rs         seeded xoshiro256** PRNG
    isr.rs         interval summary register (Algorithm 3)
    log.rs         the decided log, from its base
    base.rs        what compacted slots leave behind (base.json)
    compaction.rs  where a new base goes: the tail to keep, in slots, time and bytes
    snapshot.rs    snapshots between nodes: pieces, the streamed manifest, chunks, resuming
    codec.rs       peer messages as JSON, and as postcard for encrypted frames
    frame.rs       peer frames: JWS with a detached, unencoded JSON payload (HS256 or none); binary handshakes and encrypted frames, and compression
    replay.rs      replay windows per sender and stream
    session.rs     encryption's sessions: Noise handshakes, keys, rekeying and expiry
    link.rs        a node's peer frames both ways: sealing (signed, or encrypted and held until a session exists) and every inbound check
    rtt.rs         round trips to each peer, from the timestamps every frame carries
    clock.rs       cluster time: how far each peer's clock is, the median, and the guard
    floor.rs       floor promises, staleness and agreed time
    digest.rs      state digests: what each node and its peers published, and the verdict
    durable.rs     on-disk line formats, recovery, and the WAL policy (when to append, rewrite, forget)
    dedupe.rs      bounded table of decided ids and idempotency keys (rebuilt from the log)
    mac.rs         SHA-256, HMAC-SHA256 and HKDF-SHA256
    recorder.rs    the recorder role: one ISR per undecided slot
    proposer.rs    single-slot proposer (Algorithm 4)
    learner.rs     the decided log, what is known decided, early decisions
    pending.rs     commands taken on but not yet decided
    hedging.rs     when this node proposes, and with which priority
    catchup.rs     noticing longer logs and pacing fetches
    node.rs        NodeCore: coordinates the components above, routes messages
    msg.rs         peer messages (Msg, Reply, ReadIndex) and client messages (Wire, JSON)
    params.rs      Timing (shared by config file, node flags and sim flags)
    txt.rs         short-lived TXT records every node's DNS serves, shared by peer messages
    blob.rs        blobs: commitments, manifests, pieces, references in commands
    bulk.rs        files between nodes: bulk messages, and the trackers of uploads and fetches
    dns/           (dns feature) wire.rs: DNS messages (RFC 1035, EDNS(0), TXT); zone.rs: the answer to every query
  config.rs        NodeConfig and Peer: JSON file, clap flags or struct
  dns/             (dns feature) mod.rs: DnsConfig; server.rs: the UDP and TCP DNS listeners
  storage.rs       log/ segments, checkpoints and indexes, base.json, recorder.wal, incarnation.json: the files, following pure/durable.rs; cold reads
  blobs.rs         the blob store: blobs/, incoming/ and fetch/
  snapshots.rs     snapshot/: dumps served (SnapshotSource, written in a thread), one being received
  disk.rs          free space on a disk (statvfs)
  net.rs           length-prefixed TCP frames
  runtime.rs       the poll loop and per-peer senders driving NodeCore, UDP-or-TCP sending, client listeners; spawn() and NodeHandle
  poll.rs          minimal poll(2) binding
  client.rs        submit client
  sim/             (cli feature) min-heap discrete-event simulation: harness.rs (generic over the application), mod.rs (haplak-consensus's own)
  main.rs          (cli feature) clap CLI: node, submit, sim, config
examples/embedded.rs   three nodes in one process
examples/consensus-bench.rs  (cli feature) throughput and CPU cost
tests/runtime.rs       socket-level tests (keys, secrets, encryption, clusters, client port, limits, subscribers, fail-stop)
tests/compaction.rs    compacting over sockets: the tail, restarting from a base, archives, a stale subscriber; snapshots for a node left behind and for an application that lost its state
tests/blobs.rs         blobs over sockets: uploads, fetching, quorum and size limits, the start-up sweep (the background sweep's unit tests are in src/blobs.rs)
interop/check.py       checks the encryption against an independent implementation (Python)
tests/dns.rs           (dns feature) a five-node cluster queried over real DNS sockets, TXT records included
demo.sh
demo-dns.sh            demo.sh with DNS, checking DNS answers throughout
```

## Differences from the paper, and limitations

- **Floor promises** ([above](#floor-promises-and-agreed-time)) change the protocol: recorders ignore values stamped below their floors, and proposers leave stale values out of phase 0, ignore catch-ups to them, and abandon their own when they go stale. Aggregates are never filtered, and a restarted proposer never uses `H`. The argument that agreement still holds is written up separately, not yet published; it is checked by the simulator, not proved formally.
- **Proposer ids.** A `Record` carries its proposer's random id and the answer echoes it, so a proposer counts only answers to its own requests, which the paper's model assumes.
- **Leader selection.** The paper picks leaders by multi-armed-bandit tuning over epochs. This implementation uses the simpler rule the paper allows ("this agreement may derive from a prior decision"): the winner of slot `k − PIPELINE` leads slot `k`, which gives a leader rolling epochs of eight slots. An idle leader hands its lane to the node leading most of the window, so leadership does not stay split after a fault. The hedging schedule is the paper's `r × δ`, with `δ` derived from measured round trips rather than tuned per leader.
- **Catch-up** happens as soon as one higher-step reply arrives, rather than after a full quorum. The paper describes catch-up this way in its prose, and it is equivalent.
- **Fast-path check.** The fast-path test also requires all quorum first values to be *the same* proposal, not just `H`-priority ones. This is redundant while leaders are agreed, but it is cheap insurance.
- **Priorities** are 64-bit rather than the paper's suggested 256-bit. Ties cannot break safety, because proposals are totally ordered by `(priority, proposer, command)`; they only make a round slightly less likely to decide.
- **The pipeline is fixed at eight slots.** `PIPELINE` is a constant, not configuration, because every node must agree on it: it decides who leads each slot.
- **Duplicates are filtered when applied, not prevented.** A command can occupy a slot more than once (it is applied once); under heavy hedging this wastes some log space.
- **Pending commands are not persisted.** If a node dies holding a command that it had not yet forwarded or got decided, the command is lost and the client sees an error or timeout. It is never committed twice.
- **No reconfiguration.** The peer list is fixed for the life of the cluster.
- **Authentication is a shared secret, not a PKI.** Any holder of the secret is a full peer and can sign frames as any node. Peer messages are signed, or with `encrypt` encrypted. Clients are not authenticated; they are only restricted to the node's own host (a local port forward, such as an SSH tunnel, defeats that).
- **Replay windows are not persisted.** A node that restarts accepts each peer's current incarnation from wherever it next hears it, so frames recorded before its restart can be replayed to it. They are genuine frames from that incarnation of the sender, so this is no worse than a network delaying them.
- **Deduplication is bounded.** After 1024 decided commands above a gap in one origin's numbering, the gap is treated as decided; after 100 000 keys, the oldest are forgotten. A lost command or an old key that reappears after that is dropped (and anyone still waiting for it is told so) or re-executed respectively, never committed twice within those bounds. Which commands were duplicates is stored with each log entry, so replaying the log always agrees with what was applied the first time. The two limits (`ABOVE_LIMIT` and `KEY_LIMIT` in `src/pure/dedupe.rs`) are therefore protocol constants, like `PIPELINE`: every node must use the same values, and a node whose replay of its log disagrees with the stored flags refuses to start.
- **A safety violation stops the node.** A decision that disagrees with a node's log can only mean that safety was lost somewhere (a bug, or damaged state). The node stops at once with an error, rather than carry on with a log that may differ from its peers'.
- **The log grows until the application compacts it.** Without `compact_log`, disk use and the time for a new or long-dead node to catch up (it fetches every entry) grow with the log's length (memory and start-up don't: only the last two segments are read and held). After compacting, they grow with the retained tail; a node further behind than every peer's tail needs a snapshot, which takes about as long as moving the application's state (the billion-row plan's physical copies, several connections and importing while receiving would shorten it).
