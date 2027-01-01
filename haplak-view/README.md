# haplak-view

haplak-view is a Phoenix LiveView server in Rust. It works with the unmodified
LiveView JavaScript client. A page is rendered once over plain HTTP. The
browser then joins it over a WebSocket, and from then on the server holds the
page's state, handles its events, and sends only the parts of the HTML that
changed.

In Elixir, LiveView gives each browser tab its own BEAM process. haplak-view
gives each tab a mounted view (a struct you write), owned by the async task
that serves its WebSocket. A tab costs one struct and no thread.

Related crates in this workspace:

- `haplak-view-macros` provides `#[derive(Template)]`, which compiles HEEx-like
  template files at build time, and `#[derive(FormData)]`, which reads a
  struct from a live form.
- `haplak` builds apps on it, with haplak-db's replicated database, whose
  watches re-render pages as changes land on any node.

## A view

```rust
use haplak_view::{Live, LiveContext, LiveSession, LiveView, Params, Refusal, Rendered, Template};

struct Counter { count: i64 }

#[derive(Template)]
#[template("counter.heex")]           // templates/counter.heex
struct Page { count: i64 }

#[haplak_view::async_trait]
impl LiveView<()> for Counter {
    async fn mount(ctx: &mut LiveContext<()>, _: &Params) -> Result<Self, Refusal> {
        ctx.set_title("Counter");
        Ok(Counter { count: 0 })
    }

    async fn handle_event(&mut self, _: &mut LiveContext<()>, event: &str, params: &Params) {
        if event == "add" {
            self.count += params.value("by").parse::<i64>().unwrap_or(0);
        }
    }

    fn render(&self, ctx: &LiveContext<()>) -> Rendered {
        ctx.render(&Page { count: self.count })   // in the viewer's language and zone
    }
}

let live = Live::new(Arc::new(()), secret).live_session(LiveSession::new("main").live::<Counter>("/"));
axum::serve(listener, live.router()).await
```

```heex
<h1>Count: {@count}</h1>
<button phx-click="add" phx-value-by="1">+1</button>
```

`cargo run -p haplak-view --example counter` serves a fuller example (with a
live form and server push) at <http://127.0.0.1:4000/>.

## How it works

### 1. The first render, over HTTP

Each route's `GET` mounts the view (with `ctx.connected()` false) and renders
it whole: inside its `live_session`'s app layout, if it has one, and that
inside the root layout. The page carries:

- the view's container, `<div id="phx-..." data-phx-main data-phx-session="TOKEN">`,
  where the token (signed with the app's secret) names the view's
  `live_session`;
- after it, a notice, `<div class="haplak-reconnecting" role="status">`, saying (in the
  viewer's language) that the page is reconnecting. It's hidden until the client marks the
  container `phx-client-error` (its connection failed, and it's trying again), then shown
  after two seconds, in the middle of the screen. Without it, a page whose node has stopped
  looks just as it did. An app's
  stylesheet may restyle `.haplak-reconnecting`;
- after that, a hidden notice, `<div class="haplak-updated" role="status" hidden>`, saying
  that the page has been updated, with a Reload button. `app.js` marks every script and
  stylesheet the page loads `phx-track-static`, so each join names them. If one is under a
  prefix the node serves assets at (`/haplak-view/`, `/assets/`) but isn't a file it serves
  now (the node was rebuilt or upgraded since the page was drawn), the join still succeeds
  (keeping anything typed, through LiveView's form recovery) and its reply carries the event
  `haplak:stale`, on which `app.js` shows the notice. It doesn't reload by itself for that, as
  the page still works. The notice also shows when a page is too old to connect at all, but
  can't safely reload (section 2). Restyle it as `.haplak-updated`;
- a third, `<div class="haplak-limited" role="status" hidden>`, saying that changes can't be saved
  just now. `app.js` shows it while the page's node can't serve and no other can take the page
  (section 6b). Restyle it as `.haplak-limited` (`LIMITED_CLASS`);
- a fourth, `<div class="haplak-waiting" role="status">`, saying "Still trying…" in the middle of the
  screen, while something clicked or a form that was sent has had no answer for a second. The
  client marks such an element `phx-click-loading` or `phx-submit-loading`, and `view.css` does the
  rest, so apps write nothing for it. Restyle it as `.haplak-waiting` (`WAITING_CLASS`);
- a `<meta name="csrf-token">`;
- the scripts, and the stylesheet for that notice, served by haplak-view from
  `/haplak-view/` (files, not inline, as the default Content-Security-Policy allows only the
  site's own).

### 2. Joining, over the WebSocket

The client connects to `/live/websocket?_csrf_token=...&vsn=2.0.0`. haplak-view
refuses the connection if the `Origin` is not the `Host`, or if the CSRF token
is not its own. It then takes the session from the upgrade request's cookies
(through `session_cookie`, or the app's own `session_from`), so the session is
never trusted from the page.

**Asking first.** A browser doesn't tell a page why its socket was refused, and Firefox holds
back new sockets to an address where some have failed, for up to a minute, even after a reload.
So a page that has lost its node, and can't get back at the first attempt, doesn't open socket
after socket. It asks over HTTP, `POST /live/ready`, with its CSRF token (and, at another name,
its ticket, section 6c), and opens a socket only where the answer is `come`:

| Answer | Means | The page |
|---|---|---|
| `{"ready":"come"}` | the node would take its socket now | connects |
| `{"ready":"limited"}` | the node would, but can't serve (section 6b) | goes there only if none says `come` |
| `{"ready":"away"}` | the node is stopping | asks again |
| `{"ready":"old"}` | the node doesn't accept its token, or its ticket | reloads, if its own address says so; else asks again |

The answer comes from the same check as the socket's own (`Live::judge`), so the two agree. It
gives nothing else away, reads no database, and only the app's own pages may ask: another site
gets a 403. The page asks every second or so, then every 2 s once a minute has passed, and at
once when its tab is shown or the browser is back online.

**Too old.** A page's token lasts 14 days, and stops working if the app's secret changes. Only
loading the page again helps then, so the page does that by itself, unless something typed and
not sent would be lost, or it did so less than a minute ago. Then it shows the notice with the
Reload button instead, and goes on asking.

The client joins the channel `lv:ID`. haplak-view checks the page token, routes
the URL to a view, runs the `live_session`'s `on_mount` check, mounts the view
(now connected), and replies with the whole render and `liveview_version`.
Messages are Phoenix Channel arrays: `[join_ref, ref, topic, event, payload]`.

### 3. Rendering and diffs

A template compiles to a `Rendered`: fixed HTML (statics, one `&'static`
slice per template) interleaved with slots (dynamics). A slot is escaped text,
a nested `Rendered` (an `:if` branch, a component), or a list (a `:for`,
matched by `:key`).

After every callback, the view is rendered again and compared with the last
render:

- only changed slots are sent;
- a part whose statics changed is sent whole (with `"s"`);
- list entries that moved are sent as their old index;
- a stateful component (section 4d) has its own part of the diff (`"c"`), so a change in one
  sends only that;
- fixed HTML that a message repeats (two lists drawn by one template, say) is sent once, and
  named wherever it's used (`"p"`);
- a changed title is sent as `"t"`.

`haplak_view::pure::client` is a port of the client's merge code, and the tests
check that every diff, merged as the browser merges it, gives the same HTML as
rendering on the server.

### 4. Events, forms and navigation

- **Events.** `phx-click`, `phx-change`, `phx-submit` and other bindings reach
  `handle_event` with their parameters. Form fields arrive URL-encoded; click
  values come from `phx-value-*`.
- **Forms.** `Form` keeps a live form's values (from `phx-change`), its errors
  by field (shown only once the user has touched that field, or submitted),
  and a problem with the whole form (kept until the next submit, so change
  events the browser sends unasked do not clear it). `Forms` keeps a page's
  several forms by key, an untouched one reading as empty.
- **What a form asks for.** `#[derive(FormData)]` on a struct gives it
  `from_form(&mut Form, &Lang) -> Option<Self>`, which reads each field and
  sets the error of each wrong one (a `Message`), like an Ecto changeset:

  ```rust
  #[derive(FormData)]
  struct Deposit {
      #[form(parse = parse_pence)] amount: u64,   // fn(&str) -> Result<T, E: Into<Message>>, given the value as typed (in the viewer's locale)
      #[form(check = check_memo)] memo: String,   // fn(&str) -> Result<(), E: Into<Message>>, given the trimmed value
      #[form(raw)] password: String,              // untrimmed; `name = "..."` renames the form field
  }
  ```

  Checks across fields (a password typed twice) are written after it.
- **Flash.** `ctx.put_flash(kind, msg!("saved"))` sets a flash message. The built-in
  `lv:clear-flash` event clears it.
- **Live navigation.** `ctx.push_navigate(to)` goes to another view in the
  same `live_session`, over the same socket, with flash carried in a signed
  token.
- **Patches.** `ctx.push_patch(to)` changes the URL of the current view, which
  sees the change in `handle_params`, and keeps its state.
- **Several routes for one view.** A patch may go to any route the view has in
  the same `live_session` (to another view's, it navigates). `ctx.action()` says
  which it's at (LiveView's `live_action`), so a dialog can have its own URL:

  ```rust
  LiveSession::new("shop")
      .live::<Products>(paths::PRODUCTS)
      .live_action::<Products>(paths::PRODUCT_EDIT, "edit")

  // in Products
  async fn handle_params(&mut self, ctx: &mut LiveContext<App>, params: &Params) {
      self.editing = match ctx.action() {
          "edit" => self.product(params.value("id")),
          _ => None,
      };
  }
  ```

  A patch doesn't run `mount` or `on_mount` again, so what depends on the URL
  (including whether they may see what it names) belongs in `handle_params`. If
  that asks to go somewhere else, the page goes there instead.
- **Replacing history.** `ctx.replace_navigate(to)` and `ctx.replace_patch(to)`
  put the new URL in the current one's place in the browser's history, so
  Back doesn't return to it: to leave a message just deleted, or a checkout
  once the order is placed.
- **Full page loads.** `ctx.redirect(to)` does a full page load.
- **Links.** `<.navigate to>` and `<.patch to>` are the links for the first
  two (HEEx's `<.link navigate>` and `<.link patch>`); with `replace`, they
  replace the current URL in the browser's history. Navigating into another
  `live_session` falls back to a full page load, so its checks run over HTTP.
- **Named routes.** An app names each route once, in a pure module:

  ```rust
  // src/pure/paths.rs
  haplak_view::routes! {
      accounts = "/accounts",
      account = "/accounts/{number}",
  }
  ```

  Each gives a constant with the pattern, for the router
  (`.live::<AccountLive>(paths::ACCOUNT)`, and axum's `.route(...)` for plain
  HTTP routes), and a function building the path, for everything else:
  `<.navigate to={&paths::account(&a.number)}>` in a template,
  `ctx.push_navigate(paths::account(n))`, `Redirect::to(&paths::accounts())`.
  Its arguments are the pattern's parameters, in order, each `impl Display`
  and percent-encoded (`haplak_view::encode_segment`). So a renamed route, or a
  link with an argument missing, is a build error, and so is a pattern the
  router couldn't match (no leading `/`, a parameter that isn't a whole
  segment or a Rust identifier, or one used twice). Links use the function
  even where a route has no parameters, so adding one later finds every
  link. A query string is appended: `format!("{}?token={t}", paths::reset())`.
- **Lists in a form.** `<.inputs_for :let={line} form={@form} name="lines">` shows each item of
  a list as a form of its own, whose fields are named `lines[0][qty]`. `form.add_item("lines")`
  and `form.remove_item("lines", index)` are for its buttons (an item's `line.index()` is what
  "remove" sends), and `form.each_item("lines", Line::from_form)` reads them all.
- **Setting a cookie.** A WebSocket cannot set cookies, so a login form does
  what Phoenix's does: once the view has checked the password, it sets
  `phx-trigger-action`, and the browser posts the same form to a plain HTTP
  route that sets the cookie.

### 4a. Uploads

LiveView uploads work as Phoenix's do, with the unmodified client
(`src/pure/upload.rs`, `src/upload.rs`):

```rust
// in mount
self.doc = ctx.allow_upload("doc", UploadConfig { accept: vec![".pdf".into(), "image/*".into()], max_file_size: 20_000_000, ..Default::default() }, TempFiles::default());
```

```heex
<form phx-change="validate" phx-submit="save">
  <.live_file_input upload={&@doc}/>
  <p :for={e <- &@doc.entries()} :key={e.meta.entry_ref}><.live_img_preview entry={e}/> {e.meta.name}: {e.status()}</p>
</form>
```

- **Preflight.** When files are chosen, the client sends their names, types
  and sizes. haplak-view checks each against the upload's `accept`,
  `max_entries` and `max_file_size`, asks the upload's `MakeWriter` for a
  writer (which may refuse, if there is no room, say), and answers with a
  signed token per file. Refused files are entries with an error, shown on
  the page before any byte is sent.
- **Chunks.** The client joins an `lvu:<entry ref>` channel with the token and
  sends the file as binary WebSocket frames of `chunk_size` bytes. Each chunk
  goes to its writer (on tokio's blocking pool) and the client's progress
  events update the entry. The writer chooses where the file goes: `TempFiles`
  (the default) writes temporary files; an app's own writer can stream it
  elsewhere (haplak-db's blobs, for example).
- **Consuming.** On submit (or at once, with `auto_upload`),
  `ctx.consume_uploaded_entries(name).await` waits for the entries still
  being stored and takes the finished ones, with what each writer's `finish`
  gave. `ctx.cancel_upload(name, entry_ref)` removes one. A view is told
  `UploadChanged` in `handle_info` when an entry finishes storing or fails.
- **Lifetime.** An entry still arriving when its page goes is aborted. One
  finished but never consumed is left to its writer (`TempFiles` deletes its
  file when the `TempUpload` is dropped; the replicated store expires it).
- **Plain HTTP forms.** `<.form action={..}>` is a plain form on a live page (a
  multipart upload without JavaScript, say) that carries the page's token, as
  `_csrf_token`, and `haplak_view::csrf_valid` checks it in the route.
  `ctx.csrf_token()` gives the token itself, for a script's own request.

- **Sent elsewhere.** `ctx.allow_external_upload(name, config, start)` has the browser send each
  file straight to an object store, say, and not through the node. `start` is given what the
  browser says of the file, and answers how it's to go, or refuses it with a `Message`:

  ```rust
  self.photo = ctx.allow_external_upload("photo", UploadConfig::default(), move |file| {
      Ok(External::new("Store").with("url", store.signed_put(&file.name)))
  });
  ```

  The app's JavaScript does the sending, in `window.HaplakUploaders`, as LiveView's
  `uploaders` do:

  ```js
  window.HaplakUploaders = window.HaplakUploaders || {};
  window.HaplakUploaders.Store = (entries, onViewError) => entries.forEach((entry) => {
    const xhr = new XMLHttpRequest();
    onViewError(() => xhr.abort());
    xhr.onload = () => xhr.status < 300 ? entry.progress(100) : entry.error();
    xhr.onerror = () => entry.error();
    xhr.upload.onprogress = (e) => { if (e.loaded < e.total) entry.progress(Math.round(100 * e.loaded / e.total)); };
    xhr.open("PUT", entry.meta.url);
    xhr.send(entry.file);
  });
  ```

  Consuming the entry gives the `External` that `start` made. It's the browser that says the file
  has gone, so check that it's there. The Content Security Policy must allow the store's address
  in `connect-src`.

### 4b. Languages and time zones

Every page is rendered in its viewer's language and time zone (`src/pure/i18n.rs`,
with Project Fluent for messages and ICU4X for numbers, amounts and dates):

- **Catalogues.** Each crate keeps its messages in `locales/{locale}/*.ftl`, and
  embeds them with `haplak_view::catalogue!()`, which fails the build if a file
  doesn't parse or the locales don't define the same messages. A regional
  variant (`en-US`) may define only those that differ from a complete locale of
  its language (`en-GB`), and borrows the rest from it. An app builds an
  `I18n` from haplak-view's catalogue (`haplak_view::CATALOGUE`), its libraries' and its
  own, with a default locale, and gives it to `Live::i18n`. A key defined twice is
  an error, so each crate prefixes its own (haplak-view's are `view-*`).
  `I18n::with_numbering` chooses a locale's digits (`("ar", "arab")` for
  Arabic-Indic ones).
- **In templates,** `{t("key", name = @value)}` is the message in the viewer's
  language, and works inside expressions and attributes too. The key and the
  arguments its text uses are checked against the crate's catalogue at build time.
  In a crate with `locales/`, a template's own words (text, and `placeholder`,
  `title`, `alt`, `aria-label` and `<.input label>`) must come from the catalogue,
  or the build fails; templates under `templates/tests/` and `templates/examples/`
  are exempt.
- **In code,** `msg!("key", name = value)` makes a `Message` (a key and typed
  arguments, from the small `message` crate), checked the same way. Form errors,
  flash messages and refusals are `Message`s, rendered in each viewer's language
  when the page is.
- **Values format themselves.** `ctx.render(&page)` renders a template with the
  viewer's `Lang` (and the page's CSRF token, together a `RenderContext`), so `{@balance}` (a `Money`), `{@at}` (a `jiff::Timestamp`, shown
  in the viewer's zone) and `{@count}` (any integer, with the locale's digits and
  grouping) need no formatting in the page's code. `#[derive(FormData)]` reads a
  `parse` field in the viewer's locale first (`Lang::parsable`), so `1 234,56`
  typed in French is `1234.56`.
- **Choosing.** `request_lang` gives each request its `Lang`: the session's
  `locale` (`LOCALE_KEY`) if it is offered, else the best match for
  `Accept-Language`, else the default; and the session's `tz` (`ZONE_KEY`), else
  the browser's zone (which `app.js` sends when it connects, and keeps in a cookie
  for later pages' first render), else UTC. `ctx.lang()` and `ctx.t(&message)`
  give it to views. `Page` carries it, so the root layout can put `lang` and `dir`
  on `<html>`.
- **Right to left.** Fluent isolates each placeable's direction in right-to-left
  locales (Unicode isolation marks around `{ $name }`), and `Lang::dir` says `rtl`.
  Write CSS with logical properties (`text-align: start`, `margin-inline-start`).

### 4c. Loading beside the page

What takes a while (a report, a lookup elsewhere) needn't hold the page up:

```rust
// in mount
Ok(DomainPage { records: ctx.load(async move { dns.records().await.map_err(|_| msg!("app-no-dns")) }) })
```

```heex
<.async_result :let={records} value={@records}>
  <:loading>{t("app-checking")}</:loading>
  <:failed :let={why}>{why}</:failed>
  <li :for={r <- records}>{&r.name}</li>
</.async_result>
```

- `ctx.load(future)` gives an `AsyncResult<T>`. The page shows at once, with it still loading, and
  again when it's ready or has failed. Without a `<:failed>`, the message is shown as an error.
- `ctx.start_async(name, future)` tells `handle_info` instead, with an `AsyncDone<T>`. Another
  started with the same name takes its place (a search, as the visitor types on), and
  `ctx.cancel_async(name)` stops it.
- Both stop when the page goes. A panic goes to the `reporter`, and the page shows a message.
- Nothing is loaded for the first render over HTTP, as the page mounts again a moment later. So what
  a search engine should find mustn't be loaded this way.

### 4d. Stateful components

Part of a page can have a state and events of its own (LiveView's LiveComponent):

```rust
#[derive(Template)]
#[template("quick_view.heex")]
pub struct QuickView { product: Product, open: bool }

#[haplak_view::async_trait]
impl LiveComponent<App> for QuickView {
    type Assigns = Product;     // what the page tells it

    async fn mount(_: &mut LiveContext<App>, product: Product) -> Self {
        QuickView { product, open: false }
    }
    async fn update(&mut self, _: &mut LiveContext<App>, product: Product) {
        self.product = product; // the page now tells it something else
    }
    async fn handle_event(&mut self, _: &mut LiveContext<App>, _: &str, _: &Params) {
        self.open = !self.open;
    }
    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}
```

```heex
<li :for={p <- &@products} :key={p.id}>
  <.live_component kind={QuickView} id={p.id} assigns={p.clone()}/>
</li>
```

and in `templates/quick_view.heex`:

```heex
<div><button phx-click="toggle" phx-target={@myself}>Look</button><p :if={@open}>{&@product.about}</p></div>
```

- **It's known by its type and its `id`,** and keeps its state while the page shows that id,
  wherever it moves. One the page no longer shows is dropped. Two of a type with one id are a
  mistake, which panics.
- **Its template is one element,** always there: it panics otherwise.
- **`phx-target={@myself}`** sends an element's events to it, and not to the page.
- **It's given the page's context,** so it can do what the page can. Its `ctx.mailbox()`, `load`,
  `start_async` and uploads are its own. `ctx.send_page(message)` tells the page something, in the
  page's `handle_info`.
- **It's rendered only when something of its own has happened,** or its assigns have changed. What it
  shows of the page's must be in its assigns.

### 4e. Streams

A `Stream<T>` is a list that the browser keeps, and the server forgets once it's sent, so a page can
show thousands of entries, or one list that grows all day:

```rust
let mut orders = Stream::new("orders", |o: &Order| o.id).keep_first(500);
orders.extend(newest);              // in mount
self.orders.push_front(order);      // as each arrives
```

```heex
<ul id="recent" phx-update="stream">
  <li :for={(id, order) <- @orders} id={id}>{&order.name}</li>
</ul>
```

`push`, `push_front`, `insert(at, ..)` and `extend` add entries, or change those with the same key
where they are. `remove(key)` takes one away, and `clear()` all of them. `keep_first(n)` and
`keep_last(n)` say how many the browser keeps. The server can't list, count or sort them. If the
container leaves the page and comes back, it's empty, so hide it instead. An entry may hold a
stateful component.

### 5. Layouts and sessions

- **The root layout** (`Live::root_layout`, Phoenix's `layouts/root`) is the
  HTML page around the live container, given the title, the `<head>` tags
  haplak-view needs and the container. It is rendered once, over HTTP.
- **An app layout** (`LiveSession::layout`, Phoenix's `layouts/app`) is
  wrapped around every view of a `live_session`, inside the container. It is
  given the view's context (session, flash, state) and the view's render, so
  it is diffed and updated like the view: a flash shows at once.
- **The session cookie.** `SessionCookie::new(secret, name)` signs the
  session's values into a cookie, as Plug.Session's cookie store does: any
  node with the secret accepts it, and it expires after `max_age`. Give it to
  `Live::session_cookie`; the plain HTTP routes that log in and out answer
  with `sessions.put(&[("user", name)])` or `sessions.clear()`. It is
  `HttpOnly` and `SameSite=Strict`; `.secure(true)` adds `Secure`, for a site
  served only over HTTPS. Each session records when it was issued
  (`ISSUED_KEY`, in milliseconds), so an app can end every session issued
  before a moment, and `put_long` makes one that lasts `long_max_age`
  ("remember me"). haplak-auth builds users and logins on it.
- **Assets.** `haplak_view::assets!()` embeds the crate's `assets/` directory
  (all of it, but for names starting with `.`) as an `Assets`, whose
  `router()` serves it under `/assets/`; keep it in a static, so each file is
  compressed once per process. `haplak_view::asset!("app.css")`, in code or a
  template (`href={haplak_view::asset!("app.css")}`), is where it's served,
  `/assets/app-<hash>.css` (the first 12 hex digits of its SHA-256), worked
  out while compiling; a name not in `assets/` fails the build. No build
  script: each file is embedded with `include_bytes!`, so editing one
  rebuilds the crate.
  - The current fingerprint is served `Cache-Control: public,
    max-age=31536000, immutable`. Another fingerprint, or none, gets the file
    this node has, with `no-cache`, so during a rolling upgrade a page from a
    newer node is still styled by an older one, and nothing wrong is kept.
  - Text (CSS, JavaScript, SVG, JSON and the like) is sent brotli or gzip
    compressed, as `Accept-Encoding` allows, with `Vary: Accept-Encoding`.
    Each is made once per process, the first time it's asked for (brotli at
    its best), and only kept if smaller.
  - The type is from the extension. There's no bundler: plain CSS and
    JavaScript, or run one before `cargo build`.
- **Errors.** `live.router_with(app_routes)` serves the live views and the
  app's own routes, and for all of them:
  - unknown paths are `404`;
  - a 4xx or 5xx with no body (the fallback, a handler's bare
    `StatusCode::GONE`, a panic) gets an error page in the root layout, in
    the visitor's language: a title and a sentence from haplak-view's catalogue,
    or the app's own body from `.error_page(|status, cx| ...)`, where `cx` is the
    `RenderContext` to render a template with. A reply
    that has a body (a refusal's page, `/up`'s reason) is left alone;
  - a panic in a handler or a first render is answered `500`;
  - a panic in a live view (mounting, an event, a letter, rendering) drops
    only that view: the client is sent `phx_error` and joins it again, while
    the socket and its other views carry on.

  Each panic goes once to the `.reporter(...)`, as a `Report`: the message,
  where, a backtrace, the path (never the query, which may carry a token),
  the route, and who (from `.who(...)`; haplak-auth's `who`). The default
  `JournalReporter::new(tag)` writes it to standard error, each line
  starting with the tag; `MemoryReporter` keeps them, for tests. Panics
  outside these go to the usual panic hook. The test client's calls fail
  with `testing::CRASHED` when the view panicked, and `rejoin()` joins
  again.
- **The host.** `ctx.host()` is the `Host` the page was requested at, for
  absolute links (in an email, say).
- **The browser.** `ctx.user_agent()` is its `User-Agent`. `ctx.connect_params()` holds what the
  app's own script gives in `window.HaplakParams`, an object, or a function that makes one, asked
  each time the page connects: `window.HaplakParams = () => ({ width: window.innerWidth })`. Like
  anything from a browser, neither is to be trusted.
- **The client's address.** Serve the router with
  `into_make_service_with_connect_info::<ClientAddr>()`, and views see the
  client's address as `ctx.client_addr()` (the WebSocket's, once connected),
  and plain handlers with `haplak_view::client_addr(&extensions)`. It works on
  any `ClientListener`: a `TcpListener`, or a TLS listener that implements the
  trait. Without connect info, both are `None`.

### 6. Server push

`ctx.mailbox()` (once connected) gives a cloneable `Mailbox`. Anything sent to
it arrives in `handle_info`, and the resulting changes are pushed as `diff`
messages. `ctx.send_interval(period, message)` sends a message every `period`
until the view goes, as Phoenix's `:timer.send_interval` does.
`ctx.open_connections()` counts the WebSockets open to the server. `Mailbox::gone()` resolves when the tab leaves, so a task feeding it
can stop.

`Mailbox::refresh()` says only that something the page shows may have changed, and runs its
`refresh`, which should read it again. At most one refresh waits, however often it's called, so a
page whose data changes quickly reads it as fast as it can, and never falls behind; letters to
`handle_info` all arrive, one by one. A component's mailbox does the same for the component. In an
app on haplak, `ctx.watch::<Product>(..)?` in `mount` is all that's needed:

```rust
async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
    if let Ok(products) = read(ctx).await {
        self.products = products;
    }
}
```

A page that is told to refresh, and has no `refresh`, says so once on standard error.

### 6a. Hooks

For what a template can't do (a rich text editor, a map, a chart), an app registers
JavaScript hooks on `window.HaplakHooks`, from a script of its own served from the same site
(the page's CSP allows no inline scripts). Phoenix LiveView runs a hook for each element
with `phx-hook="Name"` (and an `id`); put `phx-update="ignore"` on an element whose insides the
hook owns.

```js
window.HaplakHooks = window.HaplakHooks || {};
window.HaplakHooks.Editor = {
  mounted() {
    this.handleEvent("saved", ({ at }) => { this.el.dataset.saved = at; });
    this.el.addEventListener("input", () => this.pushEvent("edited", { html: this.el.innerHTML }));
  },
};
```

`pushEvent(event, payload)` arrives in `handle_event`, with the payload's fields as params.
`ctx.push_event(event, payload)` sends an event the other way, with the next render (or alone,
if nothing changed), to every hook's `handleEvent`. Load the app's script with `defer`, before
or after the head's own tags: haplak-view's start script and the app's add to the same object,
and the page connects once both have run.

A hook that wants an answer waits for one, and `ctx.reply(json)`, in `handle_event`, gives it:

```js
const { total } = await this.pushEvent("price", { code: "TEA-1" });
```

### 6a.1. Commands that need no hook

Menus, dialogs and the like need no JavaScript of the app's, nor a round trip (LiveView's `JS`):

```heex
<button phx-click={js::toggle("#menu").toggle_attribute("aria-expanded", "true", "false", js::this())}
        aria-expanded="false">Menu</button>
<ul id="menu" hidden phx-click-away={js::hide("#menu")}>...</ul>
```

- `haplak_view::js` has `show`, `hide`, `toggle`, `add_class`, `remove_class`, `toggle_class`,
  `set_attribute`, `remove_attribute`, `toggle_attribute`, `ignore_attributes`, `transition`,
  `focus`, `focus_first`, `push_focus`, `pop_focus`, `push`, `navigate`, `patch`, `dispatch` and
  `exec`. Each starts a `Js`, whose methods of the same names add more.
- Each says which elements it's for: a CSS selector, `js::this()`, `js::inner(".row")` or
  `js::closest("li")`.
- An option follows its command: `js::push("save").value("id", 7).target(@myself)`,
  `js::show("#box").with_transition("fade", "clear", "solid").time(300)`.
- What a command changes stays changed as the page is redrawn. The page's struct doesn't know of it.
- `<.focus_wrap id="box">` keeps the Tab key within a dialog, and `<.portal id=".." target="body">`
  draws its insides elsewhere in the page, out of reach of what's around it. Events in it still
  arrive as if it were in place.

### 6a.2. Showing what has changed

A page that updates by itself doesn't show *what* changed. Two words do, each for one thing:
`:animate` is movement, and `:highlight` is colour. There's no JavaScript to write, and nothing moves or
lights up unless its element asks.

```heex
<li :for={vote <- &@latest} :key={vote.id} :animate>{&vote.choice}</li>              <!-- moves -->
<li :for={vote <- &@latest} :key={vote.id} :animate :highlight>{&vote.choice}</li>   <!-- moves, in colour -->
<td><b :highlight>{votes}</b></td>                                                   <!-- lit as it changes -->
<p :if={@problem.is_some()} role="alert" :animate :highlight>{@problem.clone()}</p>
```

| Word | On | Coming | Going | Its text changes |
|---|---|---|---|---|
| `:animate` | an element with `:for` (a row) or `:if` | opens | folds away | nothing |
| `:highlight` | an element with `:for` (a row) | green | red, if it has `:animate` too: else it goes at once | nothing: put `:highlight` on the value inside, so that only what changed is lit |
| `:highlight` | an element with `:if` | green | as a row | green |
| `:highlight` | any other element (a value) | nothing | nothing | green |

The colour is there for a moment, and fades. It fills the element, so to light a number and not the whole of its
table cell, or a line of text and not the page's width, put `:highlight` on a `<b>` or a `<span>` around it. (A block
can have `width: fit-content` instead.)

**One line changes a whole app,** where it builds its `Live`, whatever its templates say:

```rust
Live::new(app, &ctx.secret)
    .highlight(Highlight::Always)
```

| Switch | What happens |
|---|---|
| `.highlight(Highlight::Always)` | everything with `:animate` is coloured too, as if it had `:highlight`. (A changed number still needs its own `:highlight`, as nothing else says which element to light) |
| `.highlight(Highlight::Never)` | nothing is coloured. What has `:animate` still moves |
| `.animate(false)` | nothing moves. What has `:highlight` is still coloured |

The default is `Highlight::AsWritten`: what the templates say. A page that's already open learns of a change to these
when it's reloaded.

**An app adjusts the colours, times and effects in its own stylesheet,** for all its pages (`:root`), one list or one row:

```css
.votes  { --haplak-added: rgb(90 120 170 / 30%); --haplak-highlight-time: 2s; }
.prices { --haplak-animate-out: haplak-fade-out; }

@keyframes from-the-side { from { transform: translateX(-2rem); opacity: 0; } }
.orders { --haplak-animate-in: from-the-side; }
```

| Property | Default | What it is |
|---|---|---|
| `--haplak-added` | `rgb(96 140 104 / 30%)` | the colour of what's new |
| `--haplak-changed` | as `--haplak-added` | the colour of a changed value |
| `--haplak-removed` | `rgb(176 96 96 / 30%)` | the colour of what's going, for as long as it takes to go |
| `--haplak-highlight-time` | `1s` | how long the colour of what's new or changed takes to fade |
| `--haplak-animate-time` | `250ms` | how long a row takes to open, and to fold away |
| `--haplak-animate-in` | `haplak-open` | how it comes: `haplak-open`, `haplak-fade`, `none`, or `@keyframes` of the app's |
| `--haplak-animate-out` | `haplak-close` | how it goes: `haplak-close`, `haplak-fade-out`, `none`, or the app's |
| `--haplak-animate-most` | `20` | a list to which one update brings, or from which it takes, more rows than this neither moves nor colours them |

**Each row needs an `id`,** and haplak-view writes it, from the `:key`. The browser pairs the rows it has
with those of the new page by their ids, and those without one by position: with a row added at the top
of a list without ids, it changes every row's text, adds one at the *bottom*, and that's the one that
would open, or turn green. (The `:key` itself stays on the server.) So:

- The `id` is the template's struct, the number of the element among those with either word, and the key:
  `home-page-1-42`. An `id` of the app's own is used instead, as a stream's rows do.
- Either word on a `:for` without a `:key`, or on a `:for` or an `:if` within another `:for` without an
  `id`, is a build error, which says what to write.
- **Key a row by what names it,** its primary key. Never by its place in the list: the first row is then
  always 0, and whatever comes to the top only "changes" it.
- Two elements with the same `id` (one component used twice in a page, say) neither move nor light up, and the
  browser's console says so. `LiveClient::html`, in tests, panics with the `id`.
- A value needs none, unless an `:if` with the same tag comes before it. Then give it an `id`, or put
  `:highlight` on the `:if`.

What neither moves nor lights up:

- the page's first render, though what changed while a page was reconnecting does. So a "Served by" line
  with `:highlight` is lit as its page moves to another node;
- rows that come and go because the visitor followed a `<.patch>` link (the next page of results);
- anything in a hidden tab.

A row closes exactly as another opens, so a list that loses one as it gains one keeps its height, and what's
below stays still. In a table, have the borders collapse
(`border-collapse: collapse`), and in a list with a `gap`, use a flex column: the space between a table's
cells, or a grid's rows, comes and goes at once.

A row that is going never holds up the page: it's taken away at once if anything more arrives, or the
visitor clicks. For a visitor who asks for less motion (`prefers-reduced-motion`), `:highlight` still
colours, and `:animate` does nothing.

Neither word can go on a component's tag or a slot. `:animate` can't go on an element with a `phx-remove` of
its own, or one without a `:for` or an `:if`, as there's nothing to open or fold. `:highlight` can't go on one
that never has text, such as `<input>`, unless it has a `:for` or an `:if`. Each is a build error, which says what to write.

### 6b. Telling pages to leave

A node that is stopping, or can't serve, can send its pages to another. `Live::pages()` (or
`SessionCookie::pages()`: `Live::session_cookie` shares the cookie's, so whatever holds the
cookie, `haplak::App` for one, needs nothing else from the app) is the node's `OpenPages`:

- `pages.leave(Leave::Stopping)` sends each open page
  `[null, null, "haplak", "leave", {"reason": "stopping"}]`, on a topic no channel has, then
  closes its socket. The pages are told over two seconds, each at its own moment (a spread from
  the golden ratio's sequence, `pure::leave::delay`), so that the nodes taking them aren't sent
  them all at once. The client connects again, as after any close; a browser holding more than
  one address for the name goes to the next if this node's is refused.
  A new socket is refused with `503`.
- `pages.leave(Leave::CannotServe)` sends the same, with the reason `cannot-serve`, but closes
  nothing, as there may be no node to go to (a cluster without a majority). The page stays, and
  still works, but shows the notice that changes can't be saved, and asks the other nodes (as in
  section 2) until one says `come`, then moves there. The pages are all told at once, so that each
  can show the notice, with a `wait`, in ms: its own moment in the same two seconds, from which it asks. New pages are taken, and told the same.
- `pages.stay()` ends either: pages that were told to leave, and are still here, are sent
  `[null, null, "haplak", "stay", {}]`, and the notice goes.
- `pages.closed(timeout)` waits until none is open; `pages.open()` counts them.

haplak tells them to leave as a node stops, once its listener has closed, and after it has
failed to serve (as `/up` judges) for three seconds, or at once if the majority has gone because
other nodes were stopped, which they say as they go.

### 6c. Moving to another node

Given a `Rehome` (`pages.set_rehome(..)`, which haplak calls from its `rehome` setting), a page
whose node has gone can carry on at another, though the browser's copy of DNS still names the
dead one:

- **Where:** the page's first socket, and the first after a loss, uses the page's own name, as
  before. If that fails, the page asks (section 2) its own name and another together, and
  connects to the first that says `come`. So it does if the socket hasn't opened after half a
  second, and its node doesn't answer a question within another half; if the node does answer,
  it's the browser holding the socket back, and the page waits for it. The other name is one
  never looked up before, `t<tenths of a second>.<live>` (`live` is `live.shop.example`, which
  the cluster's DNS answers as the zone), so the lookup reaches the nodes, which know who is up.
  Each later round asks the page's own name again and another new one, with longer to answer
  (1, 2, 4, then 8 s) and a random wait of up to 500 ms. A page told to leave tries `go` first
  (`pages.leave_to(Leave::Stopping, go)`: the other nodes' names, nearest first). Without the
  cluster's DNS, the other name is each of `hosts` (every node's address) in turn, starting
  after the page's own, and `go` holds the other nodes' addresses.
- **The session:** the cookie is sent by the socket's address, so it doesn't reach another
  name. The page carries a **ticket** instead (a `haplak-rehome` meta, renewed over the socket
  every 5 minutes): the session's values, signed for sockets only, good for 10 minutes, sent in
  `Sec-WebSocket-Protocol` (`base64url.bearer.phx.<ticket>`). A node answers such a socket with
  the `phoenix` protocol, as a browser that offered protocols requires.
- **The checks:** a socket whose `Host` differs from its page's (its `Origin`) is let in only
  from the app's names (`names`, `hosts`, `nodes`) to a node's name, a fresh name or another of
  them (`Rehome::admits`), never "anything in the zone", and only with a valid ticket. Where every
  one of `hosts` is a loopback address, a page may also be at `localhost`, at any of their ports. Its
  `LiveContext::host` is the page's. A ticket for a different session from the page's (logged
  in or out since) makes the page reload, through its own name. An expired one is refused, and
  the page gets back through its own name, which needs none.
- **The script:** `app.js` gives the Phoenix client a `transport` (a documented option, so
  `static/` is untouched) that asks, opens each real WebSocket at the name chosen, sends the
  ticket only to other names, and when the client closes it says so at once: the client otherwise
  waits up to 1.5 s for a socket to finish closing, which a vanished node's never does. A page
  that may not move uses it too, but asks only its own name.

The app's Content Security Policy must allow the other names in `connect-src`, for sockets
(`wss:`) and for asking (`https:`), and its
certificate must carry `*.<live>`: haplak does both.

**Figures.** `OpenPages::figures()` gives what the node has counted, for haplak's `/metrics`:

- **Round trips** to visitors' browsers, as a histogram: each socket is pinged a second after
  it opens, then every 30 s, and the browser answers by itself, so the page needs no script.
- **Sockets that came back** after their page lost one, by why (`lost`, `stopping`,
  `cannot-serve`, as the script says in the socket's address, with how many attempts it took)
  and by the name they came back at (`own`, `node`, `fresh`, `host` or another of the app's
  `name`s). Only pages that may move say, so these count only with `Rehome`. A page that never
  gets back can't say so: compare those that came back with the pages open on the node that
  went (haplak's `haplak_live_pages`).

### 7. Refusals

`mount` (or an `on_mount` check) can return `Refusal::Redirect(to)` (to log
in, say) or `Refusal::Status(code, message)`:

- Over HTTP, a redirect is a 303, and a status is an error page with that
  status.
- Over the socket, a redirect becomes a full page load, and a status makes
  the client load the page again and get the HTTP error: at once for a page
  that was open before, or after 5 to 10 s at its first join.

### 7a. `on_mount`, and ending sessions

A `live_session`'s `on_mount` is an async function given the page's context,
run before each of its views mounts, over HTTP and over the socket. It refuses
the page, or lets it mount, and can keep what it has loaded (`ctx.put(value)`,
one value of each type) for the view and the layout (`ctx.get::<T>()`):

```rust
async fn require_admin(ctx: &mut LiveContext<App>) -> Result<(), Refusal> {
    haplak_auth::require_user(ctx).await?; // keeps the `User`
    match ctx.get::<User>() {
        Some(user) if user.admin => Ok(()),
        _ => Err(Refusal::Status(403, msg!("app-admins-only"))),
    }
}
```

What's kept is as it was when the page mounted.

A page that's already open isn't asked again, so when a session ends (or is
good for less), its open pages must be closed, as Phoenix does by
`live_socket_id`: `OpenPages::close_where(|session| ..)` closes those whose
session it picks, on this node. haplak-auth calls it on every node, for a user
who logs out everywhere, changes their password, is disabled or removed, or
stops being an admin; an app with sessions of its own calls it where it ends
them. Such a page:

- does nothing more from that moment (a handler already running finishes);
- is sent `[null, null, "haplak", "leave", {"reason": "ended"}]`, and its socket
  closes 1 to 2 s later, so that a browser which has just been given a new
  session has its new cookie by the time its other tabs connect again;
- connects again, and `on_mount` decides: the page as before, somewhere to log
  in, or a refusal. If it's in a hidden tab, that waits until the tab is shown,
  as Phoenix's client doesn't connect hidden pages again.

`node tools/browser-lab/ended.mjs`, in haplak's repository, shows it in real browsers.

### 8. Rate limits

Per node and in memory (no consensus cost per request; a cluster of five
allows five times the rate, and a restart forgets), counted per logged-in user
(by the app's `who`), else per client network (an IPv4 address, or an IPv6
/64), as a smooth rate with a burst (`Rate::per_minute(60)`: 60 at once, then
one a second).  A limit takes a list of rates (with different periods), all
of which must allow a request, and only then is it counted against each:

```rust
// Every event in a session's views: one line, nothing in the views.
let staff = LiveSession::new("staff").rate_limit(&[Rate::per_second(10)]);
// A costly action, in its handle_event: 2 an hour, and 10 a day.
if ctx.rate_limited("email", &[Rate::per_hour(2), Rate::per_day(10)]) {
    return;
}
// Plain HTTP routes: from the app's Live, which knows who is logged in.
let limit = live.rate_limit("http", &[Rate::per_minute(60)]);
let http = Router::new().route(...).route_layer(limit);
```

Over a limit, an event is dropped and the view shows an error flash ("Too many
requests: try again in 12 seconds", in the viewer's language); an HTTP
request is answered `429` with `Retry-After`, and the error page. Typing into
a form sends an event per change, so a session's limit should allow for that.
Leave assets and pictures out of an HTTP limit, since every page loads them.
A request with neither a user nor an address (a server started without
connect info) isn't limited. The table is bounded (100,000 pairs), dropping
those owing nothing first. The rules are pure, in `pure/rate.rs`.

### 8a. Limits on sockets

`Live::socket_limits` takes a `SocketLimits`: how much the pages' sockets may ask of
a node. The defaults suit most apps:

| Field | Default | |
|---|---|---|
| `message_bytes` | 1 MiB | The largest message a page may send |
| `views` | 100 | Live views joined on one socket: another is refused |
| `waiting` | 256 | Messages waiting for a client that reads slowly, or not at all |
| `per_network` | 200 | Sockets open from one IPv4 address, or IPv6 /64. Those from this machine aren't limited |

**A form sends all its text at each `phx-change`,** URL-encoded, so one that may
hold over 1 MiB needs a larger `message_bytes`. Uploads don't: they're sent in pieces.

A socket past a limit is closed, or refused, and the journal says so, at most once
a minute for each limit. Its page connects again: at once the first time, then
after 1 second, 2, 4 and at most 30, for as long as its sockets keep ending within
ten seconds. A network with too many is told so before a page opens a socket, and the page
asks again every second or two, here and at other nodes.

## Templates

`#[derive(Template)]` with `#[template("name.heex")]` compiles
`templates/name.heex`, relative to the crate, into `impl Template`. Errors in a
template stop the build and give the file, line and column. The syntax is
HEEx's, with Rust expressions:

**Text templates** (the text part of an email, say): `#[derive(TextTemplate)]`
with `#[text_template("mail/reset.txt")]` gives `render_text(&self, lang) ->
String`. `{expr}` and `{t("key", ...)}` work as below, formatted in the
viewer's language, but nothing is escaped, and there are no tags, so every `{`
starts an expression. One struct may derive both, for an email's two parts.

| Syntax | Meaning |
|---|---|
| `{expr}` | text, escaped (`Safe(html)` for HTML you made); `@name` means `self.name`; numbers, `Money`, times and `Message`s in the viewer's language |
| `{t("key", n = @count)}` | a message from the crate's catalogue, in the viewer's language (see [4b](#4b-languages-and-time-zones)) |
| `<p class={expr}>` | an attribute; `false` or `None` leaves it out, `true` gives a bare one |
| `<li :for={x <- @items} :key={x.id}>` | a list; a field is borrowed, so it is not moved |
| `<p :if={cond}>` | a branch (with `:for`, it filters the entries) |
| `<li :for={x <- @items} :key={x.id} :animate>` | [a row that opens as it comes, and folds away as it goes](#6a2-showing-what-has-changed) |
| `<b :highlight>{@count}</b>` | [lit for a moment as it changes](#6a2-showing-what-has-changed); on a row, as it comes and goes |
| `<.card title={expr}>inner</.card>` | a component: a `Card` with that `title`, and its insides as `inner: Rendered`, rendered with its own template |
| `<.table rows={@rows}><:col :let={row} label="Name">{&row.name}</:col></.table>` | a component given named blocks, or slots: see below |
| `<.card title={expr} class="wide" data-id="7">`, `<div {@rest}>` | attributes that aren't fields go to a field `rest: Attrs`, if it has one, for its template to put where it likes |
| `<.live_component kind={QuickView} id={p.id} assigns={p.clone()}/>` | a [stateful component](#4d-stateful-components) |
| `<ul id="orders" phx-update="stream"><li :for={(id, o) <- @orders} id={id}>` | a [stream](#4e-streams) |
| `<.async_result :let={x} value={@report}>` | something [loaded beside the page](#4c-loading-beside-the-page) (built in) |
| `phx-click={js::toggle("#menu")}` | [commands](#6a1-commands-that-need-no-hook) that the browser runs by itself |
| `<.form action={paths::login()} class="login">..</.form>` | a form that posts to a route of the app's, with the page's CSRF token (built in); another site's address gets no token, and without an `action`, or with another `method`, it's a plain `<form>`; other attributes go on the `<form>` |
| `<form :let={f = @forms.get("deposit")}>` | binds `f` for the element and its children |
| `<.navigate to="/x">`, `<.patch to="?p=2" replace>` | live navigation links (built in); `replace`, or `replace={bool}`, adds no entry to the browser's history; an app's own write `to={&paths::x()}` (see named routes) |
| `<.input form={f} name="amount" label="Amount, £" required/>` | a label, the input with the form's value, and the field's error (built in); other attributes go on the `<input>` |
| `<.inputs_for :let={line} form={@form} name="lines">` | each item of a list in the form, as a form of its own (built in) |
| `<.focus_wrap id="box">`, `<.portal id="top" target="body">` | keeps the focus within a dialog; draws its insides elsewhere in the page (built in) |
| `<.form_problem form={f}/>`, `<.flash_group flash={@flash}/>` | the form's problem, and the flash (built in) |
| `<.live_file_input upload={&@doc}/>`, `<.live_img_preview entry={e}/>` | an [upload](#4a-uploads)'s file input, and a preview drawn by the browser from a chosen image (built in) |

**A component's fields** are checked as the crate compiles: one that's missing, misspelt or of the
wrong type is a build error. These may be left out: an `Option`, one with `#[prop(default)]` or
`#[prop(default = "note")]`, slots, and `rest`. An attribute of plain text is given as its text (`&amp;`
is `&`). A component that implements `Template` by hand has `#[derive(Component)]`, too.

**Slots** are a field `col: Vec<Slot<'a, T>>`, where `T` is what the component gives each (`()` for
nothing). Its template shows them where it likes:

```heex
<table {@rest}>
  <tr><th :for={col <- &@col}>{col.attr("label")}</th></tr>
  <tr :for={row <- @rows}><td :for={col <- &@col}>{col.render(row)}</td></tr>
</table>
```

- **Raw text.** `<script>`, `<style>` and comments are copied without
  interpolation.
- **Whitespace.** As in HEEx, the whitespace ending a file is not output.
- **No `else`.** HEEx has none either: use two `:if`s.

## Testing

With the `testing` feature, `haplak_view::testing::LiveClient` speaks the
protocol over real sockets, as the JavaScript client does. It:

- loads a page over HTTP and joins it;
- clicks, changes and submits;
- follows live navigation, and waits for pushed diffs;
- sends what hooks send (`hook`), and keeps the events pushed to them (`take_events`) and the
  answers they get (`take_reply`);
- sends an event to the component that its element is for, by its `phx-target`. Where there are
  several, `click_in(id, ..)` and `hook_in(id, ..)` say which;
- uploads files (`upload`, or step by step: `choose`, `preflight`,
  `join_upload`, `send_chunk`, `progress`), as the client does, or says it has sent them elsewhere
  (`upload_elsewhere`);
- connects with parameters of the app's own (`connect_with`);
- waits to be told to leave, or that its session has ended (`told_to_leave`), and for its
  socket to close;
- opens its socket at another name, with a ticket, as a page moving to another node does
  (`connect_moved`, with the page's own ticket from `page_ticket`; `connect_back` for one
  saying why it came back);
- merges every diff exactly as the browser does.

`http()` makes plain requests. The tests in `tests/` drive a small app this
way, including the origin, CSRF and `live_session` checks.

## The JavaScript

haplak-view serves the Phoenix LiveView client, version **1.2.0-rc.0**,
unchanged. Its source, for reference when porting the client's behaviour, is
the `assets/js/phoenix_live_view/` directory of npm's
`phoenix_live_view@1.2.0-rc.0` (or the `v1.2.0-rc.0` tag of
`phoenixframework/phoenix_live_view` on GitHub), under LiveView's MIT licence.

What haplak-view serves is in `static/`:

- npm's prebuilt `phoenix_live_view.min.js` (the same 1.2.0-rc.0, with
  morphdom and `LV_VSN` built in);
- `phoenix.min.js` from npm's `phoenix@1.8.17`;
- both licences.

These are served at fingerprinted names under `/haplak-view/` (as assets are:
cached for a year, and compressed), with a short start script
(`/haplak-view/app-<hash>.js`), so building haplak-view needs no Node. The files in
`static/` are exactly as published upstream; change them only by replacing them with a new
upstream release.
`LIVEVIEW_VERSION` (sent on join) must match the served client.

The start script is `src/app.js`. Beside starting the client, it **probes** the node: a node
that has vanished (its host lost power, or its network) closes nothing, and the heartbeat
notices only after 30 to 60 s, so the page pings at once when an event has had no answer for
2 s, when the tab is shown again, and when the browser says it's back online. If nothing at
all is heard within 2 s (any message counts, an upload's replies among them), it does as
Phoenix does when a heartbeat goes unanswered: it closes the socket and connects again. The
server answers heartbeats as they arrive, beside a busy handler, so a page doesn't leave a
healthy node. `node haplak-view/tests/js/probes.mjs` tests the script with a stand-in socket
and clock, and checks the real client has what it calls; `node haplak-view/tests/js/rehome.mjs`
tests its asking, reloading and moving (2 and 6c) the same way (neither is part of `cargo
test`). `node tools/browser-lab/reconnect.mjs`, in haplak's repository, times real browsers'
return to a cluster that has been restarted.

An app's "Served by" line, given the class `haplak-served-by` (`SERVED_BY_CLASS`) in its layout,
shows the reconnecting notice's text instead of its own, at once, while the page has lost its node.
The line's text isn't changed, as it's the client's: `view.css` hides it, and draws the notice's in
its place (which `app.js` has put in a CSS variable, `--haplak-reconnecting`). Neither the line nor
the notice says so while the page is being left, for a reload or a link, though Firefox closes its
socket then: `app.js` marks the page `data-haplak-leaving`. haplak-view's own
error pages (an unknown path, a status from a route, a view's refusal) end with such a line,
in its own words (`view-served-by`), once the node is named (`OpenPages::set_node`, which
haplak calls as it starts).

## What is not done

- **Live views within a page** (`live_render`, nested or sticky). Stateful components do for most
  uses.
- **Long polling,** for networks that block WebSockets.
- **Colocated hooks,** as the Content Security Policy allows no inline scripts, **and temporary
  assigns,** as a stream does what they did.
- **Closing one browser's pages.** A plain log-out only clears that browser's cookie, so its
  other tabs stay as they are until they next mount. (Logging out everywhere closes them all:
  7a.)
- **Hooks on events** (`attach_hook`): `on_mount` runs only as a page mounts.
- **`cargo test` runs no browser.** The tests check the protocol, and the merging of diffs
  against a port of the client's code. What needs a real browser (components, streams, commands,
  focus, portals and uploads elsewhere) is checked in Firefox and Chromium by
  `node tools/browser-lab/parts.mjs`, in haplak's repository, which drives the example `parts`. `:animate`
  and `:highlight` are checked in both by `node tools/browser-lab/animate.mjs`, beside it.

## Files

| File | What it holds |
|---|---|
| `src/pure/rendered.rs` | `Rendered`, `Dynamic`, `Comprehension`, the wire format and `diff` |
| `src/pure/client.rs` | the client's merge code, ported, for tests |
| `src/pure/html.rs` | escaping, `ToDynamic` and `AttrValue` |
| `src/pure/template.rs` | the `Template` trait, and the built-in components (`Navigate`, `Patch`, `FormElement`, `Input`, `FormProblem`, `FlashGroup`, `FocusWrap`, `Portal`), and the `RenderContext` they're given |
| `src/pure/props.rs`, `slot.rs` | components' fields as their tags give them: `Attrs`, optional fields; `Slot` |
| `src/component.rs` | `LiveComponent`, and a page's components: placing, drawing, dropping |
| `src/pure/stream.rs`, `src/stream.rs` | `Stream`, and what of it is still to be sent |
| `src/loading.rs` | `AsyncResult`, `AsyncDone`, `ctx.load`, `ctx.start_async` |
| `src/pure/js.rs` | `Js`, and its commands |
| `src/pure/external.rs` | `External`: how a file goes elsewhere |
| `src/pure/protocol.rs` | Phoenix Channel messages |
| `src/pure/upload.rs` | uploads: limits, entries, preflight, progress, binary frames |
| `src/pure/i18n.rs` | `I18n`, `Lang` and `Catalogue`: messages (Fluent), numbers, amounts and dates (ICU4X), choosing a locale |
| `locales/` | haplak-view's own messages, in British English, French and Arabic |
| `src/upload.rs` | `UploadWriter`, `MakeWriter`, `TempFiles`, `UploadRef`, and the `LiveFileInput` and `LiveImgPreview` components |
| `src/pure/token.rs` | signed tokens (session, CSRF, flash) |
| `src/pure/params.rs`, `route.rs`, `form.rs`, `flash.rs`, `cookie.rs` | parameters, path patterns, live forms (`Form`, `Forms`), flash, cookies |
| `src/pure/rate.rs`, `src/rate.rs` | rate limits: the pure rules (`Rate`, `Who`, `Network`, `RateLimiter`), and the shared counts, the HTTP layer and the refusal |
| `src/pure/asset.rs`, `src/asset.rs` | assets: fingerprints, types, choosing an encoding; `Assets`, serving and compressing |
| `src/pure/error.rs`, `src/error.rs`, `src/panic.rs` | errors: which replies get a page, what it says, `Report`; `ErrorReporter`, `JournalReporter`, `MemoryReporter`; catching panics with a backtrace |
| `src/session_cookie.rs` | `SessionCookie`, the signed session cookie |
| `src/pure/leave.rs`, `src/pages.rs` | telling pages to leave: the message and its spread; `OpenPages`, which also closes the pages of sessions that have ended |
| `src/pure/rehome.rs` | moving to another node: `Rehome`, the names a socket may arrive from and at, tickets |
| `src/pure/figures.rs` | the pages' figures for `/metrics`: round trips, and sockets that came back, by why and by name |
| `src/pure/sockets.rs` | `SocketLimits` |
| `src/pure/ready.rs` | what a node answers a page that asks whether to come |
| `src/app.js`, `tests/js/` | the start script (probes, asking, moving, animating), and its tests under Node.js |
| `src/view.css` | haplak-view's own styles: its notices, `:animate` and `:highlight` |
| `src/pure/animate.rs` | the ids of rows with `:animate` or `:highlight` (a key's part, and finding two the same), and an app's switches for both |
| `src/live_view.rs` | `LiveView`, `LiveContext`, `Mailbox`, `Refusal` |
| `src/server.rs` | `Live` and `LiveSession`: HTTP render, layouts, socket, navigation, scripts |
| `src/testing.rs` | `LiveClient` and `http` (the `testing` feature) |
| `examples/counter.rs` | a runnable example: events, a form and server push |
| `examples/products.rs` | another: a dialog with a URL of its own, and pages Back doesn't return to |
| `examples/parts.rs` | a third: a menu, a dialog, components, a stream, loading, a form with a list in it, an upload sent elsewhere |
| `templates/` | the example's and the tests' templates |
