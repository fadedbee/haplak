# Your First Live Page

In this chapter you'll create the shop's project, run it, and turn its first page into
something that answers a click without reloading. By the end, Kettle & Crumb has a home
page with a brewing guide (choose a tea, and the page tells you how hot to brew it), an
About page reached without a page load, and its logo served with a fingerprint so browsers
can keep it for a year.

The shop runs on one node in this chapter and the next. Chapter 4 makes it three.

## Creating a Project

Haplak's creator is a small program called `haplak`. It writes new applications, and the
scripts that run them, but it never runs anything itself. Install it with Cargo:

```console
$ cargo install haplak-cli
```

It installs in seconds, because it doesn't depend on the framework: the framework is
compiled the first time you build your application.

::: {.note title="Draft"}
This book is about Haplak 0.10.0. If that version isn't on crates.io yet, build the creator
from the workspace instead (`cargo build -p haplak-cli`), and give `haplak new` the
framework's checkout: `--path ../haplak`. Everything else in this chapter is the same.
:::

Now create the shop. The `minimal` starter is one page and the layout around it:

```console
$ haplak new shop --starter minimal
haplak: wrote shop (16 files, from the minimal starter). Next:

    cd shop
    ./run.sh
```

The creator wrote a complete application, with a test, and made it a git repository:

```text
shop/
  Cargo.toml           the shop's crate, depending on haplak
  clippy.toml          what pure code may not use
  dev.json             run.sh's settings: how many nodes, and their ports
  run.sh               runs the shop on this machine
  src/
    main.rs            runs one node
    lib.rs             the models, the layout and the router
    pure/              pure code: no files, clocks or network (Chapter 3)
      mod.rs
      paths.rs         every page's URL, listed once
    pages/             the pages, one module each
      mod.rs
      home.rs
  templates/           each page's HTML, and the layout's
    home.heex
    layout.heex
  locales/en-GB/
    app.ftl            every word the shop shows
  assets/
    app.css            the stylesheet
  tests/
    smoke.rs           starts the shop and asks for its pages
```

Nothing in it is a placeholder: the starter is a real application, tested as it is, with
its names changed to yours. Its `main.rs` is three lines:

```{.rust include="ch02/src/main.rs"}
```

`shop::app()` describes the application (its models and its messages), and `shop::router`
builds its pages. Both live in `lib.rs`, the library half of the crate, so the tests in
`tests/` can start the shop exactly as `main.rs` does:

```{.rust include="ch02/src/lib.rs" anchor="app"}
```

`run` reads the node's configuration, opens its database (waiting until enough nodes are
up, if there are several), builds the router and serves it. It also gives the binary some
subcommands you'll meet later, such as `status`.

::: {.sidebar .webdevs title="Result and the ? operator"}
`haplak::Result<()>` is Rust's way of saying "this either succeeds, with nothing to report,
or fails with an error". The `?` after `shop::app()` means "if this failed, return its
error from `main` now; otherwise, carry on with its value". There are no exceptions in
Rust: every call that can fail says so in its type, and the compiler insists you decide
what to do about it.
:::

## The Development Server

Start the shop:

```console
$ cd shop
$ ./run.sh
building shop...
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.35s
run.sh: wrote .haplak/dev/n0.json
run.sh: wrote .haplak/dev/secret (mode 0600)
run.sh: wrote .haplak/dev/node-secret (mode 0600)
run.sh: serving until Ctrl-C; type stop N, start N, kill N, status or open N
n0 | serving http://127.0.0.1:8080
```

The first build takes a few minutes, since it compiles the whole framework; later ones
take seconds. Browse to <http://127.0.0.1:8080/>, and you'll see the starter's page.

`run.sh` is a short Bash script, and it's yours: open it whenever you like. It builds the
shop, asks the shop's own binary to write a configuration for each node (`shop
cluster-config`, reading `dev.json`), and starts the nodes. Each node's output goes to its
log in `.haplak/dev/`, and `run.sh` shows every log, each line after its node's name
(`n0 |`). Press Ctrl-C, and it stops the nodes:

```console
^C
n0 | stopped
```

The node's data stays in `.haplak/dev/` between runs, so anything the shop stores is still
there next time, as it would be in production. `./run.sh --fresh` starts again from
nothing (but for the shop's secret, so a page you left open in the browser can reconnect).

`dev.json` says how many nodes to run. The starter runs one:

```{.json include="ch02/dev.json"}
```

::: tip
While the shop runs, type `status` in its terminal to see each node's state, or `open 0` to
open node 0's page in your browser. From another terminal, `./run.sh status` and
`./run.sh open 0` do the same.
:::

## Templates Checked at Compile Time

Let's make the shop look like Kettle & Crumb. Every word the shop shows is in
`locales/en-GB/app.ftl`, a *Fluent*\index{Fluent} message catalogue. Change the name:

```{.ini include="ch02/locales/en-GB/app.ftl" anchor="name"}
```

The layout, `templates/layout.heex`, is wrapped around every page. Give it the logo and a
menu:

```{.html include="ch02/templates/layout.heex"}
```

The templates are *HEEx*,\index{HEEx} the template language of Phoenix LiveView, with Rust
expressions in braces. `{t("app-name")}` is a message from the catalogue, in the viewer's
language; `{@node}` is the layout's `node` field, the name of the node that drew the page, so
the footer says "Served by node0". With one node, that's all it can say; from Chapter 4 the
shop runs on three, and the footer shows which one a page is talking to. The template is
compiled into Rust when the crate is, by `#[derive(haplak::Template)]` on the struct that
holds its fields:

```{.rust include="ch02/src/lib.rs" anchor="layout"}
```

Because the template becomes Rust, mistakes in it are build errors, not blank spaces on a
page in production. Misspell a message's name, and the build stops at the line and column
that named it:

```console
error: templates/home.heex:5:4: no message "app-brewing-hlep" in locales/
  --> src/pages/home.rs:11:12
   |
11 | #[template("home.heex")]
   |            ^^^^^^^^^^^
```

The same goes for a message given the wrong arguments, or an asset that isn't in `assets/`.

A mistake in the Rust inside the braces, such as a field the struct doesn't have, is found
by the compiler. Haplak writes each template's Rust to a file under `target/`, one
expression to a line, each line ending with where it came from, so the compiler's error
shows you the place. Misspell `chosen` on the last line of the template:

```console
error[E0609]: no field `chosn` on type `&Home`
  --> target/debug/build/shop/.../haplak-templates/Home-....rs:52:7
   |
52 | (self.chosn.is_some()) // templates/home.heex:12:8 {@chosn.is_some()}
   |       ^^^^^ unknown field
   |
help: a field with a similar name exists
   |
52 | (self.chosen.is_some()) // templates/home.heex:12:8 {@chosn.is_some()}
   |           +
```

The comment at the end of the line says where to look: `templates/home.heex`, line 12,
column 8, and the expression as you wrote it. You never edit the file under `target/`;
fix the template, and the file is written again.

## Mount, Render and Handle Event

The home page has a brewing guide: choose a tea, and it says how hot the water should be,
and for how long to brew. It's a live page. A live page is a struct, and the struct is the
page's state. The home page's state is the tea its visitor chose, if they've chosen one:

```{.rust include="ch02/src/pages/home.rs" anchor="home"}
```

A live page has three parts, and you'll write them for every page in the book:

`mount`\index{mount}
:   Makes the page's state when it's opened. It runs twice: once for the first HTTP request,
    so the browser gets a whole page straight away, and again when the browser connects
    over a WebSocket, which the page then keeps open.

`render`\index{render}
:   Turns the state into HTML, through the template. It runs after every change.

`handle_event`\index{handle\_event@\texttt{handle\_event}}
:   Receives the page's events: clicks, key presses, forms changing and being sent.

Here is `mount` again, on its own:

```{.rust include="ch02/src/pages/home.rs" anchor="mount"}
```

1. The page's title, from the catalogue, in the viewer's language.
2. Nobody has chosen a tea yet.

The template draws a button for each tea, and the advice once one is chosen:

```{.html include="ch02/templates/home.heex"}
```

`phx-click="choose"` and `phx-value-tea` are LiveView's: a click on the button sends the
event `choose`, with `tea` set to the tea's name. It arrives in `handle_event`:

```{.rust include="ch02/src/pages/home.rs" anchor="event"}
```

1. The event's name, from `phx-click`.
2. The tea, from `phx-value-tea`. A name the shop doesn't know gives `None`, and the advice
   disappears.

That's all. After `handle_event` returns, haplak-view renders the page again, compares the
result with the last render, and sends the browser only what changed: the text of one
paragraph. No JavaScript of yours runs, and there's no API to design.

The teas themselves are plain data, so they live in `src/pure/`:

```{.rust include="ch02/src/pure/brewing.rs" anchor="tea"}
```

`Tea::ALL` is every kind the shop knows, and `Tea::ON_PAGE` the five the home page offers, in
its order: which teas the page shows is a choice, not simply every variant of the enum. Each
tea has a `name`, the plain text that names it in events, and a `label`, what the page calls
it in the viewer's language.

and their words in the catalogue, where a translator can reach them:

```{.ini include="ch02/locales/en-GB/app.ftl" anchor="brewing"}
```

Fluent chooses "one minute" or "2 minutes" by the number, in each language's own way.

::: {.sidebar .rustaceans title="How is this different from a single-page application?"}
In a single-page application (React, Vue), the browser holds the state and renders the
page, and talks to the server through an API. In LiveView, which haplak-view implements,
the server holds the state and renders the page; the browser runs a small, general client
that sends events and patches the page with what the server sends back. You write no API
and no client code. The cost is a round trip for each event, and a WebSocket and a little
memory on the server for each open tab.
:::

::: {.sidebar .webdevs title="Why async, and why &mut self?"}
`mount` and `handle_event` are `async` because they may wait for something (the database,
in the next chapter) without holding up a thread: hundreds of pages can wait on one thread.
`handle_event` takes `&mut self` because it changes the page's state, and Rust lets only
one piece of code change a value at a time. `render` takes `&self`, since rendering only
reads it. The compiler checks both.
:::

## Live Navigation and Named Routes

The About page is a live page too, simpler than the home page, since it never changes:

```{.rust include="ch02/src/pages/about.rs" anchor="about"}
```

Every page's URL is listed once, in `src/pure/paths.rs`:

```{.rust include="ch02/src/pure/paths.rs" anchor="routes"}
```

`routes!` makes two things for each: a constant with the pattern, `paths::ABOUT`, for the
router, and a function that builds the path, `paths::about()`, for links. The router puts
each page at its URL:

```{.rust include="ch02/src/pages/mod.rs" anchor="routes"}
```

and the layout links to them with `<.navigate to={&paths::about()}>`, as you saw. A
`<.navigate>` link moves to the other page over the WebSocket that's already open, without
loading a new HTML page. Since every link calls a function, renaming a route, or adding a
parameter to one, makes every link that no longer fits a build error. Any other attribute
goes on the link itself, so the logo's link, `class="logo"`, is styled in the stylesheet like
any other element with a class.

## Static Assets

The logo is a small SVG file in `assets/`, next to the stylesheet. `haplak::asset!`, which
the layout uses, gives its URL:

```html
<img src={haplak::asset!("logo.svg")} alt="" width="32" height="32">
```

The URL includes a fingerprint of the file's contents,
`/assets/logo-366e2ee9d51a.svg`, worked out while the crate compiles, and the file itself is
embedded in the binary. So:

- a misspelt asset name is a build error;
- browsers may keep each file for a year, since a changed file has a new URL;
- deploying the shop is copying one binary: there's no directory of assets to keep in step.

The router serves the embedded files with `ASSETS.router()`:

```{.rust include="ch02/src/lib.rs" anchor="router"}
```

## Testing the Page

The starter's test starts the shop in the test's own process, and the brewing guide gets a
test of its own. haplak's test client speaks LiveView's protocol, as a browser would:

```{.rust include="ch02/tests/smoke.rs" anchor="live"}
```

Run the tests with `cargo test`. Chapter 18 has much more on testing the shop.

## Summary

You created the shop with `haplak new`, ran it with `./run.sh`, and built its first live
pages. A live page is a struct holding its state, with `mount` to make it, `render` to draw
it, and `handle_event` to change it. Templates and messages are checked while the crate
compiles, routes are named once, and assets are embedded with fingerprints.

The shop has nothing to sell yet. In the next chapter, you'll give it a catalogue, kept in
its database.
