# Changelog

What changed in each release of Haplak, for people who use it. Each section is a release of `haplak`,
with the other crates released beside it, which have version numbers of their own.

**Until 1.0.0, any minor release (0.6 to 0.7) may break apps, configs and data.** Read "Upgrading" first.

The sections for 0.5.0 and earlier were written afterwards, from the differences between the releases, and
hold only highlights.

## 0.10.0 (2027-01-02)

### Upgrading

- **Data:** data from 0.9.1 opens as it is. Upgrade one node at a time.
- **Breaking, `haplak-db`:** three of a transaction's methods have new names, as their "s" looked like a verb's ending. Nothing
  else about them has changed, and the compiler suggests the new name for an old one:

  | Was | Now |
  |---|---|
  | `tx.groups_by(index, range, limit)` | `tx.count_each(index, range, limit)` |
  | `tx.sums_by(sum, range, limit)` | `tx.sum_each(sum, range, limit)` |
  | `tx.views::<View>(rows)` | `tx.view_each::<View>(rows)` |

- **Breaking, `haplak-db`:** the database console's command `sums_by` is now `sum_each`.
- **Breaking, `haplak-db`:** for tools, `Database::holds` is now `Database::inventory`, `console::file_holds` is
  `console::file_inventory`, and `Holds` is `Inventory`.
- **Breaking, `haplak`, `haplak-auth`, `haplak-export`, `haplak-mail`:** they need `haplak-db` 0.10.0, as an app that names it in its
  own `Cargo.toml` then must too.

No visible change: `haplak-db-macros` and `haplak-db-query` (their documentation and an error use the new names).

| Crate | Version | Was |
|---|---|---|
| haplak, haplak-cli | 0.10.0 | 0.9.1 |
| haplak-auth | 0.10.0 | 0.9.0 |
| haplak-db | 0.10.0 | 0.9.0 |
| haplak-db-macros | 0.5.1 | 0.5.0 |
| haplak-db-query | 0.2.1 | 0.2.0 |
| haplak-export | 0.10.0 | 0.9.0 |
| haplak-mail | 0.10.0 | 0.9.0 |

## 0.9.1 (2027-01-02)

### Upgrading

- **Data:** data from 0.9.0 opens as it is. Upgrade one node at a time.
- **`haplak-cli`:** a deployment you already have keeps its old `host.sh`. To have it wait for certificates (below),
  delete `deploy.sh` and `host.sh` in `deploy/production/`, and run `haplak deploy init` again with the same options.

### Added

- **`haplak-mux`:** `restart_wait_ms` (`--restart-wait-ms`), how long it goes on trying an app that refuses a connection.
  The default is 1.5 s.

### Fixed

- **`haplak-cli`:** `haplak package --mux` (and so `deploy.sh`) failed for an app whose haplak is from crates.io: it asked
  for a haplak-mux with haplak's version number, which there isn't.
- **`haplak-cli`:** a new app couldn't be deployed with HTTPS (``unknown field `https` ``) until `tls` was added to
  haplak's features in its `Cargo.toml`. `haplak package` now turns it on if the deployment has certificates.
- **`haplak-cli`:** `deploy.sh` said "done" before a new node had its certificate. It now waits for it, for a minute and a
  half at most, and `deploy.sh check` says if a node has none.
- **`haplak-mux`:** while an app restarted, as for an upgrade, its visitors' new connections were closed. They now wait
  for it.
- **`haplak-mux`:** DNS queries for an app that was stopped had no answer, so resolvers waited before they tried another
  node. They're now told at once.

| Crate | Version | Was |
|---|---|---|
| haplak, haplak-cli | 0.9.1 | 0.9.0 |
| haplak-mux | 0.5.2 | 0.5.1 |

## 0.9.0 (2027-01-01)

### Upgrading

- **Data:** data from 0.8.0 opens as it is. Upgrade one node at a time.
- **Pages that watch the database** should use `ctx.watch` and `refresh` (below) in place of a mailbox and
  `handle_info`. The old way still compiles, but such a page stops updating after its first `Lagged`, unless
  it makes a new watch. Say once where the database is, as new apps do:

      impl HasDb for App {
          fn db(&self) -> &Arc<Database> {
              &self.db
          }
      }

- **Breaking, `haplak-db`:** `ViewEvent` is now `ViewEvent<K>`, and its `Changed { slot, keys }` gives the keys of
  the view's rows that changed. There's one event for a slot, however many rows changed in it.
- **Breaking, `haplak`, `haplak-auth`, `haplak-export`, `haplak-mail`:** they need `haplak-db` 0.9.0, as an app that names it in its
  own `Cargo.toml` then must too. `haplak` and `haplak-auth` need `haplak-view` 0.8.0 in the same way.
- **Breaking, `haplak-view`, `haplak-view-macros`:** `:animate` now only moves. For the colours it had, add `:highlight`
  beside it, or, for a whole app, `.highlight(Highlight::Always)` to its `Live`. **Without either, rows lose their
  colours, and nothing says so.**
- **Breaking, `haplak-view`, `haplak-view-macros`:** `:animate` on an element without `:for` or `:if` (a number, say)
  doesn't compile: write `:highlight`.
- **Breaking, `haplak-view`:** six CSS properties have new names. The old ones do nothing, silently, so look for them in
  your stylesheets:

  | Was | Now |
  |---|---|
  | `--haplak-added-time`, `--haplak-changed-time` | `--haplak-highlight-time` |
  | `--haplak-open-time`, `--haplak-removed-time` | `--haplak-animate-time` |
  | `--haplak-added-effect` | `--haplak-animate-in` |
  | `--haplak-removed-effect` | `--haplak-animate-out` |

### Added

- **`haplak`:** `ctx.watch::<Product>(..)?` in a page's `mount` has its `refresh` run whenever a product changes, on
  any node. There are `ctx.watch_by`, `ctx.watch_belonging_to` and `ctx.watch_query` too. They need the app's
  state to have `HasDb`.
- **`haplak`:** `ctx.select(&query!(..))` runs a query and watches whatever it read, joins, counts and totals
  included, so a page that shows any query stays up to date. `ctx.select_one` and `ctx.select_value` do the same.
- **`haplak-view`, `haplak-view-macros`:** `:highlight` colours an element for a moment as it comes, changes or goes,
  with or without `:animate`.
- **`haplak-view`:** `Live::highlight` and `Live::animate` switch colours and movement for a whole app, whatever its
  templates say: `.highlight(Highlight::Never)` leaves only movement, and `.animate(false)` only colour.
- **`haplak-view`:** pages and stateful components can have a `refresh`, which `Mailbox::refresh()` runs. At most one
  waits, so a page whose data changes quickly doesn't fall behind.
- **`haplak-db`:** `db.stale()` watches as many things as you like, and says only that something has changed. It
  never lags, and goes on after a snapshot. Its `read` watches whatever the read covers.
- **`haplak-cli`:** new apps have `HasDb`, so `ctx.watch` works in them from the start.

### Changed

- **`haplak-db`:** a watch ends when the database stops, where it waited for ever.

### Fixed

- **`haplak-view`:** on a cluster on one machine, a page opened at `localhost:8080` moves to another node when its own
  stops or is killed, as one at `127.0.0.1:8080` did. It stayed on "Reconnecting…".
- **`haplak-view`:** a row with `:animate` and no colour keeps its own background as it folds away.
- **`haplak`, `haplak-db`:** an open page could stop updating, until reloaded, after its node caught up from a
  snapshot, or after one transaction changed over 1,024 of the rows it watched. Pages with `ctx.watch` don't.
- **`haplak-db`:** the first watch made on a node could miss a change that was being committed at that moment.
- **`haplak-cli`:** new apps no longer have two comments in `src/lib.rs` (`// ANCHOR: root`) that were meant for the book.
- **`haplak-mail`:** after a node caught up from a snapshot, each new email could wait a second before it was sent.

| Crate | Version | Was |
|---|---|---|
| haplak, haplak-cli | 0.9.0 | 0.8.0 |
| haplak-auth | 0.9.0 | 0.8.0 |
| haplak-db | 0.9.0 | 0.8.0 |
| haplak-export | 0.9.0 | 0.8.0 |
| haplak-mail | 0.9.0 | 0.8.0 |
| haplak-view | 0.8.0 | 0.7.0 |
| haplak-view-macros | 0.5.0 | 0.4.0 |

## 0.8.0 (2026-12-30)

### Upgrading

- **Data:** data from 0.7.0 opens as it is. Upgrade one node at a time.
- **Breaking, `haplak-consensus`:** upgrade to 0.7.0 first if you have an older release and want to upgrade
  one node at a time. A node now refuses a connection that opens with a frame over 64 KiB, as 0.6.0's nodes
  may do with a large change or file.
- **Breaking, `haplak-view`:** a component that implements `Template` by hand, in place of deriving it,
  must also have `#[derive(haplak::Component)]`, for its tag to work.
- **Breaking, `haplak-view`:** an attribute with a dash in a component's tag (`data-id="7"`) goes to the
  component's `rest: Attrs` field, and no longer to a field named with underscores (`data_id`).
- **Breaking, `haplak-view`:** plain text given to a component is now given as its text: `title="Q&amp;A"` is
  `Q&A`, and was `Q&amp;A`, which the page then showed escaped twice.
- **Breaking, `haplak-view`:** `pure::rendered::Dynamic` has new variants, and `Comprehension` a new field,
  `stream`. Only code that takes a render apart is affected.
- **Breaking, `haplak-view`:** `pure::leave::message_with` takes a third argument, how long the page should wait.
- **Breaking, `haplak-consensus`:** `PeerStatus` has a new field, `stopped`, and a frame's `Header` has `last`.
  Only code that makes one is affected.
- **Breaking, `haplak-auth`:** it needs `haplak-view` 0.7.0. An app that names `haplak-view` or
  `haplak-view-macros` in its own `Cargo.toml` must ask for the new versions too.
- **Breaking, `haplak`, `haplak-db`, `haplak-export`, `haplak-mail`, `haplak-tls`:** they need `haplak-consensus` 0.6.0, as an
  app that names it in its own `Cargo.toml` then must too.

### Security

- **`haplak-consensus`:** a connection to a node's peer port must open with a small frame, so that a node
  reads something large only from a peer that has shown it holds the cluster's secret.

### Added

- **`haplak-view`:** stateful components (LiveView's LiveComponent): parts of a page with a state and events
  of their own, of which a change sends only that part. Implement `LiveComponent`, and put one on a page
  with `<.live_component kind={QuickView} id={p.id} assigns={p.clone()}/>`. `ctx.send_page(message)` tells
  the page something, in its `handle_info`.
- **`haplak-view`:** streams: a `Stream<T>` is a list that the browser keeps, and the server forgets once it's
  sent, so a page's list can grow all day.
- **`haplak-view`:** loading beside the page: `ctx.load(future)` has the page show at once, and
  `<.async_result>` shows what was loaded, or why it couldn't be. `ctx.start_async` and `ctx.cancel_async`
  are for a page that wants to hear of it itself.
- **`haplak-view`:** commands that the browser runs by itself (LiveView's `JS`), for menus, dialogs, transitions
  and focus: `phx-click={js::toggle("#menu")}`.
- **`haplak-view`:** components can have slots (`<:col :let={row} label="Name">`), fields that may be left out
  (an `Option`, or `#[prop(default)]`), and a `rest: Attrs` field for any other attributes, which
  `{@rest}` puts on an element.
- **`haplak-view`:** `:animate`, one word on an element, has a page show what has just changed: a new row opens
  in green, one that goes folds away in red, and a changed value is green for a moment. The colours, effects
  and speeds are CSS properties that an app may set. Nothing animates unless it's asked to.
- **`haplak-view`:** a list in a form: `<.inputs_for>`, with `Form::add_item`, `remove_item` and `each_item`.
- **`haplak-view`:** `<.focus_wrap>` keeps the focus within a dialog, and `<.portal>` draws its insides
  elsewhere in the page.
- **`haplak-view`:** uploads that go straight from the browser to an object store:
  `ctx.allow_external_upload`, and `window.HaplakUploaders` in the app's JavaScript.
- **`haplak-view`:** `ctx.reply(json)` answers a hook's `pushEvent`.
- **`haplak-view`:** `ctx.user_agent()`, and `ctx.connect_params()`, which holds what the app's JavaScript gives in
  `window.HaplakParams`.
- **`haplak-view`:** the test client (`LiveClient`) sends events to components, and has `click_in`, `hook_in`,
  `take_reply`, `connect_with` and `upload_elsewhere`.
- **`haplak-consensus`:** `NodeHandle::crash`, for tests, stops a node without a word to the others.
- **`haplak`:** the prelude has `AsyncDone`, `AsyncResult`, `Attrs`, `LiveComponent`, `Slot`, `Stream` and `js`.

### Changed

- **`haplak`:** a node that's stopped (Ctrl-C, `systemctl stop`, a deploy, `run.sh stop N`) tells the other nodes
  as it goes. If they're left without a majority, their pages say "Changes can't be saved just now." at
  once, not about 5 s later, and a change is refused at once, where it could wait 5 s for an answer. A crash
  is noticed as before.
- **`haplak-consensus`:** `NodeHandle::shutdown` and `stop` say that goodbye. The others stop counting the node as
  functioning, so their DNS stops naming it, until it starts again. Nodes from 0.7.0 ignore it.
- **`haplak-view`:** pages whose node can't serve are all told at once, and are given different times to start asking
  the other nodes, where they were told over two seconds.
- **`haplak-view`:** fixed HTML that a message repeats is sent once, so pages with several lists drawn alike
  are smaller.
- **`haplak-view`:** a page connects once its deferred scripts have run, so an app's hooks are always there in
  time, whichever script comes first.

### Fixed

- **`haplak-consensus`:** a node that's back after a restart soon has the uploaded files that it missed. It fetched
  eight small ones a second, and could wait 5 s for each four if another node had stopped, so for
  a while pages there could fail to show an image.
- **`haplak-consensus`:** files that arrived just after a node started could be left out of its count of files, on the
  status page and in its metrics, for ten minutes.

No visible change: `haplak-cli`.

| Crate | Version | Was |
|---|---|---|
| haplak, haplak-cli | 0.8.0 | 0.7.0 |
| haplak-auth | 0.8.0 | 0.7.0 |
| haplak-consensus | 0.6.0 | 0.5.0 |
| haplak-db | 0.8.0 | 0.7.0 |
| haplak-export | 0.8.0 | 0.7.0 |
| haplak-mail | 0.8.0 | 0.7.0 |
| haplak-tls | 0.6.0 | 0.5.0 |
| haplak-view | 0.7.0 | 0.6.0 |
| haplak-view-macros | 0.4.0 | 0.3.0 |

## 0.7.0 (2026-12-29)

### Upgrading

- **Data:** data from 0.6.0 opens as it is. Upgrade one node at a time.
- **Breaking, `haplak`, `haplak-consensus`:** a node won't start without a node secret of at least 32 bytes, the
  same for every node: `node.secret_file` in its config (or `node.secret`). `run.sh` and `haplak deploy init`
  write one that is long enough, so only a config written by hand may lack it. If yours does, stop every node,
  give them all the same secret, and then start the new version, as nodes with a secret and nodes without
  one can't hear each other.
- **Breaking, `haplak-consensus`:** `Framer::new` and `LinkParams` take a secret in place of an `Option`,
  `NodeConfig::secret_bytes` returns one, and `UNSIGNED_HEADER` has gone. A test that makes a `NodeConfig`
  can use the new `haplak_consensus::TEST_SECRET`. Apps tested with `haplak::testing` need no change.
- **Breaking, `haplak-auth`, `haplak-db`, `haplak-export`, `haplak-mail`, `haplak-tls`:** they need `haplak-consensus` 0.5.0. An
  app that names `haplak-consensus` in its own `Cargo.toml` must ask for that version too.
- **`haplak-imap`:** 0.3.0 never reached crates.io. 0.3.1 takes its place, with all that 0.6.0's section
  says of `haplak-imap`.

### Security

- **`haplak-consensus`:** a stranger who could reach a node's peer port could keep the cluster's own nodes
  from connecting to it, and use up its memory. Now only the nodes' addresses may connect. Affected: clusters
  whose firewall lets others reach that port, which the firewall rules that Haplak writes don't.
- **`haplak-consensus`:** a cluster could run without a node secret, and nothing said so, though someone on its
  network could then take part in it. A node now refuses to start. Clusters set up by `run.sh` or
  `haplak deploy init` have always had one.

### Added

- **`haplak-consensus`:** `TEST_SECRET`, a node secret for tests on one machine.
- **`haplak-consensus`:** a node says once if it refuses a connection from an address that isn't a peer's, which may
  be a peer whose address is wrong in the config.

### Fixed

- **`haplak-imap`:** it compiles by itself. 0.3.0 needed another crate to turn on a feature of tokio's.
- **`haplak-export`:** it compiles with any of its formats alone (`postgres` without `mariadb` didn't), and
  without one it says that it needs one.
- **`haplak-export`:** it asks for `flate2` only if its `cli` or `view` feature is on.
- **`haplak-consensus`:** a peer with an IPv4 address is known by it on a node that listens on IPv6 too.

No visible change: `haplak-cli`, `haplak-mux`.

| Crate | Version | Was |
|---|---|---|
| haplak, haplak-cli | 0.7.0 | 0.6.0 |
| haplak-auth | 0.7.0 | 0.6.0 |
| haplak-consensus | 0.5.0 | 0.4.0 |
| haplak-db | 0.7.0 | 0.6.0 |
| haplak-export | 0.7.0 | 0.6.0 |
| haplak-imap | 0.3.1 | 0.3.0 |
| haplak-mail | 0.7.0 | 0.6.0 |
| haplak-mux | 0.5.1 | 0.5.0 |
| haplak-tls | 0.5.0 | 0.4.0 |

## 0.6.0 (2026-12-29)

### Upgrading

- **Data:** data from 0.5.0 opens as it is. Upgrade one node at a time. A busy cluster's 0.5.0 nodes
  may each take 90 seconds to stop (see "Fixed"), which loses nothing.
- **Breaking, `haplak-view`:** a page's `render` is now `ctx.render(self)`, and any other template is
  `ctx.render(&page)`. `Template::render` takes a `RenderContext` in place of a `Lang`:

  ```rust
  fn render(&self, ctx: &LiveContext<App>) -> Rendered {
      ctx.render(self) // was: Template::render(self, ctx.lang())
  }
  ```

- **Breaking, `haplak-view`:** an `error_page` closure is given a `RenderContext` too, in place of a
  `Lang`: `|status, cx| ErrorPage { status }.render(cx)`.
- **Breaking, `haplak-view`, `haplak-auth`:** a check given to `LiveSession::on_mount` is now an async function of the
  page's context: `async fn members_only(ctx: &mut LiveContext<App>) -> Result<(), Refusal>`, in place of
  `fn(&Session, &App)`. `.on_mount(haplak_auth::require_user)` is still written as it was, but a check of
  your own that calls `require_user` must now await it.
- **Breaking, `haplak-view`:** an app that sets its own Content-Security-Policy, and lets pages move to
  other nodes, must allow those nodes' names in `connect-src` with `https:` as well as `wss:`. The policy
  that `haplak` sets does so already.
- **Breaking, `haplak`:** a node won't start if its `secret_file` holds fewer than 32 bytes. Those that
  `run.sh` and `haplak deploy init` write are long enough.
- **Breaking, `haplak`:** a node won't start with `proxy_protocol` unless every address it serves on is a
  loopback one, as `haplak deploy init` writes for a node behind haplak-mux.
- **Breaking, `haplak-auth`:** without a `base_url`, links in emails and invitations can be made only for a
  browser on the node's own machine. Anyone else is told that links can't be made. Set `base_url` in the
  config, as `haplak deploy init` does. `Auth::base_url` returns an `Option`.
- **Breaking, `haplak-auth`:** changing or removing an email address asks for the current password.
  `Auth::set_email` and `Auth::remove_email` take the client's address and that password, as
  `Auth::set_recovery` does.
- **Breaking, `haplak-auth`:** `Auth::locked_out` and `Auth::note_login`, for an app that checks passwords
  itself, are given the name of the account too.
- **Breaking, `haplak-mail`:** without a mail server, a node's journal has one line for each email, and no
  longer its text. Set `mail.print_text` to see the text, which only a cluster on one machine, or on a
  domain that begins `staging-`, may do. `run.sh` sets it for you.
- **Breaking, `haplak-export`:** fields marked `#[secret]` are left out of exports, as those marked
  `#[export(skip)]` are. If a model's primary key is marked, the whole model is left out, and the export
  says so. A backup (`--backup`) still holds everything, so use one to restore users. If you keep an SQL
  copy up to date with exports of changes (`--since`), and it has such fields, start it again from a new
  snapshot.
- **Breaking, `haplak-view`:** a page may send at most 1 MiB in one message, which is also the most text a
  form with `phx-change` may hold. If yours may hold more, set `Live::socket_limits`.
- **Breaking, `haplak-jmap`:** `pure::email::get`, `pure::request::resolve` and `pure::request::pointer` are
  given the room left for the answer (`pure::size::Room`).
- **Breaking, `haplak`, `haplak-auth`:** `haplak::pure::open` is now `haplak_config::pure::network`, whose
  `Open::enter` says which limit was reached. `haplak_auth::pure::lockout::Lockout` counts failures by
  account as well as by network, so its functions are given both.
- **Breaking, `haplak`, `haplak-auth`, `haplak-config`, `haplak-export`, `haplak-imap`, `haplak-jmap`,
  `haplak-mail`, `haplak-mux`:** some public structs have new fields (`Config`; `AuthConfig`; `DevConfig`,
  `DeployConfig` and `Layout`; `Summary`; `Timeouts`; `Limits` and `Config`; `MailConfig` and `Journal`; `MuxConfig`).
  Code that lists every field must add them.
- **Breaking, `haplak-db`:** `Error` and `Outcome` have a new variant, `AboveSum`, and `SumDef` a new field,
  `at_most`. A `match` that lists every variant must add it.
- **`run.sh` is your app's own copy,** so an app made earlier keeps the old one. For the changes to it
  below, copy the one that `haplak new` writes now.

### Security

- **`haplak-imap`:** someone who hadn't logged in could make a server use a great deal of memory. Every
  server that uses `haplak-imap` 0.2.0 or earlier is affected: upgrade.
- **`haplak-imap`:** a client could keep a server's processor busy with one command. Every server that uses
  `haplak-imap` 0.2.0 or earlier is affected: upgrade.
- **`haplak`:** the status and data pages let in an admin who hadn't set up logging in with a code, though
  the app requires it of admins. Only apps that set `admins_need_2fa` are affected. If your app has
  admin routes of its own that aren't live pages, such as an export, check them with `Auth::check_admin`.
- **`haplak-auth`:** a page that was already open went on working after its user was disabled, logged out
  everywhere, changed their password or stopped being an admin. Such pages now close at once, on every
  node. Every app with users is affected.
- **`haplak-auth`:** without a `base_url`, the link in an email could lead to someone else's site. Affected:
  apps with email whose nodes have no `base_url`. Those set up by `haplak deploy init` have one.
- **`haplak-auth`:** an email address could be changed without the password, by someone at a computer that was
  left logged in, and the old address wasn't told. Every app with email is affected.
- **`haplak-auth`:** the limits on guessing passwords could be avoided. Now logging in to one account forgives
  no failures against another, and guesses at one account from many networks are slowed down
  (`AuthConfig::account_failures`). Every app with users is affected.
- **`haplak-auth`:** many logins at once could use up a node's memory. Now no more passwords are checked at
  once than the node has processors. Every app with users is affected.
- **`haplak-imap`:** someone logged in could make a server use a great deal of memory by fetching mail. Every
  server that uses `haplak-imap` 0.2.0 or earlier is affected: upgrade.
- **`haplak-jmap`:** someone logged in could make a server use a great deal of memory. Now the limits on
  simultaneous requests and uploads are kept to, and an answer's size is limited. Every server that uses
  `haplak-jmap` 0.2.0 or earlier is affected: upgrade.
- **`haplak-view`:** a visitor could make a node use a great deal of memory. Now what a page's socket may ask
  is limited, as is how many one network may open. Every app with live pages is affected.
- **`haplak-mux`:** a visitor could use up its connections, for every app on the host. Now it limits how many
  are open, in all and from one network. Every host with `haplak-mux` is affected.
- **`haplak-mail`:** a node without a mail server wrote whole emails to its journal, with any link for
  choosing a new password. Affected: apps that send such emails, where others can read the journal.
- **`haplak-export`:** exports held fields marked `#[secret]`, such as password hashes. Look after, or
  delete, any that you made with `haplak-export` 0.5.0 or earlier.
- **`haplak-export`:** other users of the machine could read an export's file and its blobs. Now only the
  user who made them can. Earlier ones keep the permissions they had.
- **`haplak`:** an empty or short secret was accepted, as was `proxy_protocol` on an address that strangers
  could reach, where they could claim any address as their own. A node now refuses both.

### Added

- **`haplak-view`, `haplak-view-macros`:** `<.form action={paths::login()}>` is a plain HTTP form that
  carries the page's CSRF token by itself.
- **`haplak-view`:** one view may have several routes (`LiveSession::live_action`), and a page can patch
  from one to another and keep its state, so a dialog can have a URL of its own. `ctx.action()` says
  which it's at.
- **`haplak-view`:** `ctx.replace_navigate(..)`, and `replace` on `<.navigate>` and `<.patch>`, put the new
  page in the current one's place in the browser's history, so that Back doesn't return to it.
- **`haplak-view`:** `ctx.put(..)` and `ctx.get::<T>()` keep a value for as long as a page is mounted, such as
  what an `on_mount` check has loaded.
- **`haplak-view`:** `OpenPages::close_where` closes the open pages of sessions that have ended, for apps
  with sessions of their own.
- **`haplak-view`:** when something clicked, or a form that was sent, has had no answer for a second, the page
  says "Still trying…". Apps need do nothing for it.
- **`haplak-auth`:** `load_user`, `require_user` and `require_admin` are checks for `on_mount`. They keep the
  user, so that a view and its layout have them from `ctx.get::<User>()`.
- **`haplak`, `haplak-cli`:** a cluster's config may turn off an app's `admins_need_2fa`, or print emails'
  text, for trying it out: only on one machine, or on a domain that begins `staging-`. The settings are
  `print_mail_text` and `admins_need_2fa`, in `dev.json`, or as flags of `haplak deploy init`.
- **`haplak-cli`:** in `run.sh`, `kill N` stops a node without warning, as a crash would, and the up arrow
  brings back earlier commands.
- **`haplak-imap`:** `Store::room` lets a server limit how much its connections hold between them, and
  `Timeouts::command` limits how long a client may stop in the middle of a command.
- **`haplak-imap`:** `Timeouts::write` limits how long a client may stop reading an answer: 60 seconds.
- **`haplak-view`:** `Live::socket_limits` sets how much the pages' sockets may ask of a node: the size of a
  message, live views on a socket, messages waiting for a slow browser, and sockets from one network.
- **`haplak-mux`:** `max_connections`, `max_per_network`, `idle_timeout_ms` and `max_dns_queries`, in its config
  or as flags. A connection that says nothing for an hour is closed.
- **`haplak-config`:** `Network`, `TcpLimits`, `Open` and `Counted`, for limiting connections. `haplak` and
  `haplak-view` still export the first two under their old names.
- **`haplak-db`, `haplak-db-macros`:** `#[at_most(OtherSum::name)]` keeps a field at or below a total, as
  `#[at_least]` keeps one at or above it: an order's refunds never more than its payments, say. A write
  that would break it is refused with `Error::AboveSum`. If a cluster still runs 0.5.0, upgrade every
  node before you add one, as a 0.5.0 node stops when it meets it.
- **`haplak-db`:** `FieldDef::exported` says whether exports hold a field.

### Changed

- **`haplak-view`:** when a node loses touch with the majority, its open pages stay up, and say "Changes
  can't be saved just now." They used to lose their node, and say "Reconnecting…". They move once
  another node can take them.
- **`haplak-view`:** a "Served by" line says "Reconnecting…" as soon as its page loses its node, and the
  notice that says so is in the middle of the screen.
- **`haplak-view`:** a page too old to reconnect reloads by itself, unless something typed would be lost.
  Then it offers a Reload button.
- **`haplak-cli`:** `./run.sh --fresh` keeps the app's secret, so that pages already open can reconnect.
- **`haplak-view`:** a page whose connections keep ending as soon as they're made waits longer before each new
  one, up to 30 seconds.
- **`haplak-imap`:** an item asked for twice in one `FETCH` is answered once.
- **`haplak-imap`:** before logging in, a command may be 8 KiB long, and logging in may take 60 seconds in
  all. A LIST pattern may be 1024 bytes long.
- **`haplak`:** the messages `haplak-status-forbidden` and `haplak-data-forbidden` have gone. An app that
  reworded them should reword haplak-auth's `auth-forbidden`.

### Fixed

- **`haplak-auth`:** how long a login took said whether there was such a user.
- **`haplak-db`:** a node that's told to stop does so while other nodes are being written to all the time. It
  used to go on until systemd killed it, 90 seconds later.
- **`haplak-view`:** open pages come back by themselves when every node has been restarted. In Firefox
  they could stay on "Reconnecting…", even after an ordinary reload.
- **`haplak-view`:** where two live routes match a path (`/products/new` and `/products/{id}`), the more exact
  one has it, whichever was added first.
- **`haplak-auth`:** a login from before the data was wiped is refused at once, rather than after 5
  seconds.
- **`haplak-imap`:** a mailbox name that isn't in ASCII no longer ends the connection.
- **`haplak-cli`:** `run.sh` works with the bash that macOS has (3.2).
- **`haplak`:** test clusters that run at the same time (`haplak::testing`) no longer take each other's
  messages.

No visible change: `haplak-smtp` (its documentation).

| Crate | Version | Was |
|---|---|---|
| haplak, haplak-cli | 0.6.0 | 0.5.0 |
| haplak-auth | 0.6.0 | 0.5.0 |
| haplak-config | 0.5.0 | 0.4.0 |
| haplak-db | 0.6.0 | 0.5.0 |
| haplak-db-macros | 0.5.0 | 0.4.0 |
| haplak-export | 0.6.0 | 0.5.0 |
| haplak-imap | 0.3.0 | 0.2.0 |
| haplak-jmap | 0.3.0 | 0.2.0 |
| haplak-mail | 0.6.0 | 0.5.0 |
| haplak-mux | 0.5.0 | 0.4.0 |
| haplak-smtp | 0.2.1 | 0.2.0 |
| haplak-view | 0.6.0 | 0.5.0 |
| haplak-view-macros | 0.3.0 | 0.2.1 |

## 0.5.0 (2026-12-28)

### Upgrading

- **Data:** data from 0.4.0 opens, but stop every node before starting the new version.
- **Breaking:** the modules called `core` are now `pure`, in every crate and in new apps.

### Highlights

- **`haplak-db`:** a write tried without a majority fails at once with `Error::NoMajority`, having saved
  nothing. `Error::OutcomeUnknown` is only for one that was being decided as the majority was lost, and a
  write that isn't decided within its time never takes effect later.
- **`haplak-db`:** a `#[sum]`'s total is wider than its field, so that it can't overflow.
- **`haplak-export`:** whole numbers of 128 bits are strings in JSON, as many readers of JSON would round
  them.
- **`haplak-cli`:** `haplak check-pure` checks that the code in directories named `pure` does no IO.
- **`haplak-cli`:** it now always has the same version as `haplak`.

## 0.4.0 (2026-12-27)

### Upgrading

- **Data:** data from 0.3.0 can't be used. Start with new data.

### Highlights

- **`haplak-db`:** a SQL-like query language, checked as your app is compiled (`query!`), and in the data
  console (`select`, `explain`). It's in a new crate, `haplak-db-query`.
- **`haplak-db`:** primary keys of several fields, database views (`#[db_view]`), and bounds that keep a
  field at or above a total (`#[at_least]`).
- **`haplak-view`:** when a node stops, its open pages move to another node by themselves, and stay logged in.
- **`haplak-view`:** a mistake in a template is reported at its own line.
- **`haplak-consensus`:** a write tried without a majority no longer stops the cluster from writing.

## 0.3.0 (2026-12-20)

### Upgrading

- **Data:** data from 0.2.0 can't be used. Start with new data.

### Highlights

- **`haplak-db`:** `#[sum]` keeps the total of a field, over a whole table or for each key of an index.
- **`haplak-view`:** pages say when they're reconnecting, and when the app has been updated.

## 0.2.0 (2026-12-19)

### Upgrading

- **Data:** data from 0.1.0 can't be used. Start with new data.

### Highlights

- **`haplak-db`:** deadlines (`App::on_deadline`), times that every node agrees on, and a console and web
  page for looking at the data.
- **`haplak-auth`:** recovery addresses, for getting back into an account.
- **`haplak-view`:** JavaScript hooks (`window.HaplakHooks`).
- **`haplak`, `haplak-cli`:** nodes can be named (`haplak deploy init --host 203.0.113.10,ny`), and
  `deploy.sh` says what a new version would do with the data before installing it.
- **`haplak`:** apps can serve TCP protocols of their own.
- **New crates** for mail servers: `haplak-smtp`, `haplak-imap`, `haplak-pop3` and `haplak-jmap`.

## 0.1.0 (2026-12-13)

The first release: live pages, a replicated database, accounts, HTTPS certificates, email, exports, and
deployment to servers of your own.
