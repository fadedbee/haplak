# book

Turns a directory of markdown, with maths and source code, into a book:

- an EPUB, and an AZW3 for Kindle;
- a reading PDF for each market (US letter, UK A4);
- print-on-demand files for KDP Print, IngramSpark and Lulu: an interior PDF and
  a wraparound cover for each market.

It's driven by `make`, using Pandoc, XeLaTeX (through latexmk), Calibre and
Ghostscript, all installed from apt on Debian 13.

## Using it

```sh
make install       # apt-get the tools (needs sudo)
make check-tools   # check they're there
make               # build every book
make haplak-book          # build one book, in every format
make reading-haplak-book  # just its reading PDFs
make print-haplak-book    # just its print-on-demand files
make clean         # remove outputs/ and build/
```

## A book

Each directory under `inputs/` is a book, named by its directory:

- **Chapters.** Its `.md` files are joined in name order, so number them
  (`01-introduction.md`, `02-...`).
- **Images.** These go in `inputs/<book>/images/`, and are referred to as
  `![](images/figure.png)`.
- **Maths.** Write it as TeX, `$...$` inline or `$$...$$` displayed. EPUB renders
  it as MathML.
- **Code.** Fenced blocks with a language (```` ```rust ````) are highlighted in
  every format.
- **The index.** Entries are marked with `\index{term}` beside the text they
  refer to. The index appears in PDFs only; EPUB and AZW3 ignore the marks.

Its settings are in `config/<book>.yaml`. That file is passed to Pandoc as
metadata, and the Makefile reads its switches. `config/haplak-book.yaml` is a
commented example:

| Setting | Meaning |
|---|---|
| `title`, `author`, `date`, `lang` | The book's metadata. The cover also shows the title and author |
| `version_from` | A `Cargo.toml` (relative to `book/`) whose version the book follows: the title page shows "Version x.y.z" in place of `date` |
| `draft` | `true` to add the build's date to that line ("Version 0.2.0, a draft of 12 December 2026") |
| `toc` | `true` for a table of contents, in every format |
| `index` | `true` for a back-of-book index, in PDFs |
| `print` | `true` to build the print-on-demand files |
| `countries` | The market editions to build: `US UK` by default |
| `trim_US`, `trim_UK` | Each market's printed page size, `width height` in inches (`7 9.1875`, say) |
| `documentclass`, `fontsize`, `mainfont`, `monofont` | How the PDFs look (Pandoc's LaTeX settings) |

To start a new book, add a directory under `inputs/` and a `config/<book>.yaml` beside
`haplak-book.yaml`, starting from a copy of it.

## What comes out

```text
outputs/<book>/common/<book>.epub, <book>.azw3     ebooks, the same for every market
outputs/<book>/<US|UK>/<book>.pdf                  reading PDF
outputs/<book>/<US|UK>/<KDP|IngramSpark|Lulu>/interior.pdf, cover.pdf
```

- **Interiors.** Print interiors are two-sided, at the market's trim size, with
  a wider inner margin for the binding. KDP gets the RGB PDF as it is.
  IngramSpark and Lulu get PDF/X-1a (CMYK), converted by `tools/pdfx.sh`.
- **Covers.** `tools/make-cover.sh` builds each cover from
  `templates/cover.tex.in`. The spine's width comes from the interior's page
  count, and each publisher's paper thickness.

LaTeX's intermediate files go in `build/`. Both `build/` and `outputs/` are
git-ignored.

## The Haplak book, its code and `make check`

`inputs/haplak-book/` is the Haplak book. Its listings aren't pasted in: each is taken
from a stage of the shop in `code/` (a Cargo workspace of its own, `code/chNN`, one per
chapter that changes the shop), so every listing compiles and is tested.

- **Listings:** ```` ```{.rust include="ch03/src/seed.rs" anchor="seed"} ```` takes the
  lines between `ANCHOR: seed` and `ANCHOR_END: seed` in `code/ch03/src/seed.rs`
  (`filters/include.lua`; a missing file or anchor stops the build).
- **Callouts and boxes:** `// <1>` at the end of a listing's line, then a numbered list;
  `::: tip`, `::: note`, `::: warning`, `::: {.sidebar .rustaceans}` and
  `::: {.sidebar .webdevs}`, each with an optional `title="..."` (`filters/boxes.lua`,
  `templates/boxes.tex`).
- **`make check`:** tests and lints each stage (`STAGES="ch02 ch03"` for some), checks
  every listing, and builds the UK reading PDF and the EPUB.
- **`make check-code`:** just the stages. One that hasn't changed since it last passed (its
  files, the framework's crates, the locked dependencies and the toolchain) is skipped,
  unless you add `AGAIN=1`. A stage's test programs run four at a time (`AT_ONCE=2` for a
  machine short of memory).
- **`make check-quick`:** for use while working. It lints every stage, but tests only the
  last chapter's, so run `make check-code` before you finish.
- **`tools/`:** `stage-diff.sh ch02 ch03` (what a chapter changes), `forward.sh start|finish
  chNN` (carries a fix to every later stage) and `stage-report.sh` (each stage's changed
  files, and whether the text shows them).
- **Formatting:** the stages fit 76 columns (`code/rustfmt.toml`). Format them with plain
  `cargo fmt` in `code/`, never `cargo fmt --all`, which reaches the framework's crates.

## Papers

`papers/` holds papers written in LaTeX, each built by `make` in its own directory into
its `build/` (git-ignored): `papers/tick-floors/`, *Agreed Time Without Extra Messages*,
the argument for the design of haplak-consensus's agreed time. It isn't published with the
book.

## Files

| File | Purpose |
|---|---|
| `Makefile` | Every rule, with book discovery, markets and publishers at the top |
| `templates/epub.css` | EPUB styling |
| `templates/index-header.tex`, `index-after.tex` | Turn on the PDF index, and print it at the end |
| `templates/print.tex` | Extra settings for print interiors |
| `templates/cover.tex.in` | The wraparound cover |
| `tools/make-cover.sh` | Builds a cover for one book, publisher and market |
| `tools/pdfx.sh` | Converts a PDF to PDF/X-1a with Ghostscript |

## Licence

The Haplak book (`inputs/haplak-book/`, and every PDF and ebook built from it) is copyright
fadedbee, all rights reserved: unlike the framework's code, it is not under the MIT or
Apache-2.0 licence. `config/haplak-book.yaml` prints the notice after the title page (and
sets the EPUB's `rights`). The shop's stages in `code/` are under the MIT No Attribution licence
(`code/LICENSE-MIT-0`), as the Preface says, so readers can copy them freely.

The published repository also holds the UK reading PDF, as `haplak-book.pdf` beside this
README (copied from `outputs/haplak-book/UK/haplak-book.pdf` at each release), for the
top-level README to link to; `outputs/` itself is git-ignored.
