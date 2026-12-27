# Preface {.unnumbered}

## Why This Book Exists {.unnumbered}

A web application that must keep running when a machine fails usually needs a small crowd of
systems around it. Each is sound on its own, but together they're a lot to run, and each seam
between two of them is a place where a failure, or a mistake, can lose data or take the site
down. Haplak puts the whole stack in one Rust binary, run on three machines or five, so the
application carries on while any one of them is down, with nothing to fail over. Chapter 1
shows what it replaces, and how.

This book teaches you to build applications that way, by building one: Kettle & Crumb, a
small shop for teapots, tea towels and baking books, from its first page on your laptop to a cluster serving
customers on the internet. Along the way it shows you what happens underneath, so that when
something surprises you in production, you can reason about it.

## Is Haplak Right for You? {.unnumbered}

Haplak makes two choices that rule it out for whole kinds of application, and it's better to
know them now than after you've read the book. **Every node holds everything**: the whole
database must fit on each machine, and adding machines doesn't make room for more.
**Every change waits for a majority, and stops without one**: each write costs a round trip
to most of the nodes, and while too few of them are up, changes are refused. Chapter 1
explains both, in "Two Limits to Know Before You Start", and what else Haplak isn't for.

## Who Should Read This Book {.unnumbered}

This book is written for two kinds of reader at once.

- **Web developers who know some Rust.** You've built applications with Rails, Django or
  Phoenix, and you've read *The Rust Programming Language*, or written a little Rust, but you
  haven't built a web application in it. The main text is written for you.
- **Rust developers who are new to web applications.** You're at home with ownership, traits
  and `async`, but sessions, forgery tokens, live pages and replicated databases are new.

Each of you gets help in sidebars, so the main text needn't slow down for either:

::: {.sidebar .rustaceans}
Sidebars like this one explain the web side as it arises: what a session cookie is for, why
forms carry tokens, how a live page differs from a single-page application.
:::

::: {.sidebar .webdevs}
Sidebars like this one explain the Rust side: what a derive macro writes for you, what
`async` and `.await` are doing, and why the compiler refused the obvious version.
:::

Neither kind is needed to follow the shop, so skip your own kind freely. You don't need to
know anything about consensus or distributed databases: the book explains what you need, when
you need it.

## Navigating This Book {.unnumbered}

The book is in three parts, and each chapter adds something to the shop.

- **Part I, Foundations** (Chapters 1 to 4), introduces the stack and builds its base: a
  first live page, the first model and its transactions, and a cluster of three nodes on
  your laptop, which you'll stop and start to see what each failure does.
- **Part II, Building the Shop** (Chapters 5 to 17), builds Kettle & Crumb: forms, baskets
  and the race for the last teapot, customers and admins, checking out and email, background
  work, search, pictures, personal data and erasing it, changing models while the shop runs,
  an API and exports, richer pages, and a second language.
- **Part III, Production** (Chapters 18 to 23), tests the whole shop, configures, deploys,
  secures and watches it, and ends with a look inside Haplak.

Read Part I first, in order. After that, each chapter builds on the shop as the previous one
left it, but you can start any chapter from its complete code (below). If you're deciding
whether to use Haplak at all, read Chapter 1, then Chapter 4, which shows the cluster at work.

The appendices are for reference: the Rust the book uses (Appendix A), the web for Rust
developers (B), a guide for those coming from Rails, Django or Phoenix (C), getting your data
out (D), every configuration setting (E), every limit of the design in one place (F),
reads written in SQL with `query!` (G), and why every list in the shop is a table of its own,
and when one might live inside a row instead (H).

## Conventions Used in This Book {.unnumbered}

The following typographical conventions are used in this book:

*Italic*
: New terms, URLs, file names and file extensions.

`Constant width`
: Program listings, and code within paragraphs: the names of types, functions, models,
  fields, configuration keys and commands.

**`Constant width bold`**
: Commands or other text that you type, exactly as shown.

*`Constant width italic`*
: Text that you replace with values of your own.

Three kinds of box mark asides:

::: tip
A tip: a suggestion, or a quicker way.
:::

::: note
A note: a general remark that would interrupt the text.
:::

::: warning
A warning: a trap that costs data, money or an afternoon.
:::

Numbers in listings, such as (1), mark lines explained in the list beneath them.

## Using Code Examples {.unnumbered}

Every listing in this book is taken from code that builds, and whose tests pass: nothing is
pasted into the text by hand, so a listing can't drift from the code it shows. The shop's
code at the end of each chapter that changes it is a complete app (a *stage*), in a directory
of its own (`ch02` to `ch22`), with its tests. So you can start from any chapter, and if your
code and the book's disagree, the stage shows you where.

To start your own app the way Chapter 2 does, install Haplak's creator:

```console
$ cargo install haplak-cli
$ haplak new shop
$ cd shop
$ ./run.sh
```

Each stage runs the same way: `./run.sh` in its directory starts a cluster of nodes on your
machine.

The stages are under the MIT No Attribution licence (MIT-0), and so is the code `haplak new`
writes into a new app: use any of it, and any listing, in your own programs, open or closed,
without asking and without keeping a notice. (The book's text is not: see the notice after
the title page.)

The stages are in the `book/code` directory of Haplak's repository,
<https://github.com/fadedbee/haplak>, one directory per stage, beside the framework they
build on.

## Acknowledgements {.unnumbered}

Haplak stands on other people's work. Vincent Herlemont's native_db showed that Rust's
macros could make tables out of structs, the idea behind Chapter 3's models. The cluster
agrees through QuePaxa, the protocol of Pasindu Tennage, Bryan Ford and their colleagues,
and its pages speak the protocol of Phoenix LiveView, whose client, by Chris McCord and the
Phoenix team, Haplak serves unchanged. Beneath it all are the Rust crates it depends on
(tokio, axum, redb, serde, rustls and Fluent, among many others) and the people who wrote
them. The code and the text were written with the help of Claude, Anthropic's AI model.
Most of all, I thank my family, for allowing me the time to work on such projects.
