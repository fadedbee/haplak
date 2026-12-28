# Pictures and Files

A shop without pictures sells very little. In this chapter Kettle & Crumb's admins upload
a picture for each product, and every node serves it. A picture is too big to travel in the
log, which carries each transaction as a command of at most a megabyte, so it travels beside
the log, as a *blob*. You'll see how a file reaches enough nodes before any row names
it, how it's served so that browsers keep it for a year and never show a stale one, and how
the shop makes sure that what it serves as a picture really is one.

::: note
`Product` has a new field, so start this chapter's shop with `./run.sh --fresh`. Chapter 14
shows how to add one while the shop runs, without losing anything.
:::

## Files Beside the Log: Blobs

A product's picture is a field of its row, marked `#[blob]`:

```{.rust include="ch12/src/pure/models/product.rs" anchor="product"}
```

1. A *blob*\index{blob} isn't stored in the row, or in the log. The row holds the file's
   *commitment*, a hash of its contents, and the file itself is held beside the log by every
   node, found by that hash. So the field still holds one value, as every other field of the
   shop's does.

Two things follow. The log stays small: a transaction that sets a picture carries a few
dozen bytes, not megabytes. And a file nothing needs any more doesn't stay on every disk for
ever: each node sweeps away blobs that no row names, an hour after they were last named. A
replaced picture, or a product removed, frees its file.

## Uploading a Product Picture

An admin's product page links to a page for its picture. The picture page *allows an
upload* when it mounts:

```{.rust include="ch12/src/pages/picture.rs" anchor="mount"}
```

1. The largest picture the shop takes, from `pure`: 5 MB.
2. The upload's files arrive over the page's WebSocket, in chunks, into temporary files on
   this node, while the page shows each one's progress.

Its template has haplak-view's file input, and a preview of the chosen picture, drawn by the
browser before anything is sent:

```{.html include="ch12/templates/picture.heex"}
```

When the admin saves, the page takes the finished files:

```{.rust include="ch12/src/pages/picture.rs" anchor="event"}
```

1. The files that have finished arriving (waiting for any still on their way).

and stores each one:

```{.rust include="ch12/src/pages/picture.rs" anchor="store"}
```

1. Not a picture, whatever its name says (below).
2. The file, sent to the cluster.
3. The product's row, naming the file. It's a transaction like any other, so the picture
   changes on every node, and every page watching the product, at once.

## Replicated to a Quorum Before the Row Names It

The order of steps 2 and 3 matters. `upload_async` sends the file to every node, and returns
once a majority of them hold it. Only then does the transaction name it in a row. So no node
ever applies a row naming a file that isn't safely stored: if the node that took the upload
crashed a moment later, the file would still be on a majority of the nodes, and the others
fetch it from them.

The other order would be a trap. A row naming a file that only one node held would point at
nothing if that node's disk failed. And a file that was uploaded but never named (the admin
closed the page, or the transaction failed) costs nothing for long: no row names it, so
every node sweeps it away.

::: {.sidebar .webdevs title="Why upload_async?"}
Sending a file to a quorum is ordinary blocking work: reading the temporary file and
waiting for the other nodes. `upload_async` does it on Tokio's pool for blocking work, as
`write_async` does for transactions, so the page's own task never holds up a thread that
other pages share. `read_blob_async`, below, does the same for reading a file back.
:::

## Serving Files Safely, and Caching Them for a Year

A picture is served at an address that names its contents:

```{.rust include="ch12/src/pure/models/product.rs" anchor="picture"}
```

`/pictures/1/3f2a9c...` is that picture and no other. When an admin uploads a new
one, the product's address for its picture changes with it. So a browser can keep a picture
for a year without asking again, and still never shows an old one: a page with the new
picture names a new address. It's the same trick as the fingerprints on the shop's own
assets in Chapter 2.

The route that serves it is careful about what it serves:

```{.rust include="ch12/src/web.rs" anchor="picture"}
```

1. An address naming some other picture than the product's: not found. Old addresses don't
   serve old pictures that may since have been replaced, or deleted.
2. Bytes that aren't a picture: not served at all.
3. Keep it for a year: this address will always mean these bytes.
4. Should anything persuade a browser to open the file as a page, it may run nothing and load
   nothing.

Why check the bytes, rather than trusting the file's name or the type the browser said it
was? Because both come from whoever uploaded it. An "image" that's really an HTML page, or an
SVG with a script in it, served from the shop's own address, would run with the shop's
cookies. So the shop decides what a file is from its first few bytes, its "magic number",
and serves only the three kinds it knows, with that kind's type and `nosniff`, which tells
the browser not to second-guess it:

```{.rust include="ch12/src/pure/picture.rs" anchor="kind"}
```

The upload page refuses anything else, so it never reaches the cluster. A picture uploaded
on one node is served by another:

```{.rust include="ch12/tests/pictures.rs" anchor="upload"}
```

The catalogue shows each product's picture beside its name, at thumbnail size, and the
product form keeps a product's picture when its other details change, since the form itself
doesn't hold the picture.

## Thumbnails and Variants

::: {.note title="Draft"}
The catalogue shows each picture at full size, scaled down by the browser, which is fine
for a few products and wasteful for many. Proper thumbnails (a small copy made once, when the
picture is uploaded, and stored as a blob of its own) need an image library, which
the framework doesn't yet bring. They're planned; this section will show them.
:::

## Summary

A picture is a blob: a file held beside the log by every node, named in its row by a hash of
its contents. It's sent to a majority of the nodes before any row names it, so a row never
points at a file that could be lost, and a file no row names is swept away. Pictures are
served at addresses that name their contents, so browsers keep them for a year and never
show a stale one, and only after the shop has checked from their bytes that they're the
kind of picture they claim to be.

In the next chapter, the shop meets personal data: email addresses and delivery addresses
that are deleted from every node at once, when a customer asks to be forgotten.
