# Evolving Your Models

Four times now, a chapter has changed a model and told you to start the shop again with
`--fresh`, throwing its data away. A real shop can't do that: its products, customers and
orders must survive every release. In this chapter you'll change the shape of `Product` while
the shop keeps running: a new field, two new indexes, and every existing product rewritten
to the new shape. Then you'll upgrade a running cluster to the new code one node at a time,
without the shop ever stopping, and see the one rule that makes that safe.

This is the first change you can make to a running shop without `--fresh`: run this chapter's
code on Chapter 13's data, and the products are migrated. If you're running the book's stages
rather than your own app, each stage keeps its data in its own `.haplak/dev/`, so copy
Chapter 13's into this stage's directory before you first run it (a copy leaves the `ch13`
stage able to open its own, which this chapter's migration would change):

```console
$ cp -r ../ch13/.haplak .
```

## When a Model Needs a New Shape

The shop wants two things it can't do well with `Product` as it is:

- **The stock page** (Chapter 8) reads every product and sorts them by stock. An index on
  `stock` would give them in order, and the low ones alone (`..=LOW`) without reading the
  rest.
- **The feed of new products** (Chapter 15) needs to know when each product was added.

Both are changes to the model. And every change to a model's fields is a new *version* of
it: the database records each version's fields (a fingerprint of their names and types), and
code that opens a database with a different `Product` under the same version is refused
(`SchemaMismatch`), the same way on every node. So a changed model always says so.

## Model Versions, and Rows Written by Older Code

Here is version 2:

```{.rust include="ch14/src/pure/models/product.rs" anchor="product"}
```

1. Version 2.
2. An index on `stock`: the new index.
3. A new field. Rows written by version 1 don't have it, and an `Option` that isn't there is
   `None`, so version 2 code can read them. (A field of any other type needs a default, with
   `#[serde(default)]`, as `discontinued` has.) `#[index(optional)]` indexes the products that
   have one, and leaves out the rest.

One thing a new version can't change is a row's primary key: a migration that tries is
refused, since every reference to the row would be left naming nothing. It's one more reason
for a key that means nothing, like a product's `id` (Chapter 3), which you'll never want to
change.

Version 1 isn't thrown away: it's kept, under another name, in `src/pure/models/old/`, so the code
can still read rows that version 1 wrote. It keeps its indexes too, with the function that
`on_sale` is made by (Chapter 11):

```{.rust include="ch14/src/pure/models/old/product_v1.rs" anchor="v1"}
```

Every row records the version that wrote it. Until the migration below has rewritten them all,
the table holds both, and that's fine: version 2 reads version 1's rows through the defaults.

## A New Index on a Live Table

When code with version 2 first opens the database, the new indexes are declared. On an empty
table they're ready at once. On a table with rows they start *building*: until every row has
been rewritten (and so indexed), a query on them would miss rows, so it fails with
`Error::IndexBuilding` instead.

Code that uses a new index must expect that, for a while after an upgrade. The stock page
falls back to what it did before:

```{.rust include="ch14/src/pages/stock.rs" anchor="listed"}
```

1. The index is ready: the products, the fewest in stock first, read in order, and each made
   a `Stock` with its totals.
2. Still building: every product, sorted here, as in Chapter 8.

The daily report reads only the products running low, with `..=LOW`, and needs no fallback. If
the index isn't built yet, its transaction fails, and its deadline is tried again until it is
(Chapter 10).

### Turning On a Check

A new version may also make a reference checked, by changing an unchecked `Id<M>` field to
a `Ref<M>` (Chapter 6). They're stored the same way, so no row needs rewriting for the type,
but the reference gets an index and a check, which changes the definition, so it's a new
version too. Rows written before may already name rows that have gone, since nothing
checked them:

- If the reference's index already covers the table, the new version is recorded only if
  every row's reference resolves. If one doesn't, it's refused, and the node won't open,
  saying which row: clean those up with the code you have (whose version doesn't check
  them), then upgrade.
- If the index is new, the check starts with the migration. Meanwhile the new code checks its
  own writes, and as `migrate` rewrites each row, an `Option<Ref>` naming a row already gone
  becomes `None`, which is what removing that row would have done. A `Ref` naming a row
  that's gone stops the migration from finishing, and says which.

Nodes still running older code during a rolling upgrade (below) are held to a check they
don't know: they can't remove a row that a checked reference still names, since their code
doesn't clear it. That's the safe side, and it lasts only until they're upgraded.

## Migrating Values with `migrate_from`

A *migration*\index{migration} rewrites every row older than the current version. How a
version 1 product becomes a version 2 one is a function, and a pure one:

```{.rust include="ch14/src/pure/models/product.rs" anchor="upgrade"}
```

Products that existed before version 2 get `added_at: None`, since nobody knows when they were
added. (`AgreedTime::on_commit()` would be wrong, and is refused: it would say they were added
as they were migrated.)

The app says which migrations to run:

```{.rust include="ch14/src/lib.rs" anchor="migrate"}
```

When a node starts, haplak runs each migration in the background. It reads older rows on its
node's snapshot, a hundred at a time, and rewrites them in ordinary transactions, each reading
its rows by key, so it conflicts only with writes to the same products (a stock take, or the
sale of a teapot), and those it retries. When a pass finds no older rows left, a last
transaction *finishes* the migration: every node checks that no older row remains, and the
new indexes become ready. If some node wrote an older row meanwhile, the finish is refused,
and another pass follows.

The same function serves exports (Chapter 15), which write every row in the current version,
converting any not yet migrated.

Leave that line out, and the shop refuses to start on a database with version 1 products in
it, before anything is written, on your laptop as on a server:

```text
Product has rows of version 1, and this code (version 2) doesn't say how to
read them. Add to the App:
    .migrate_from::<ProductV1, Product>(..)?   with version 1's struct, and a
                             function from it to version 2; or
    .migrate::<Product>()   if version 2 can read them as they are (its new
                             fields have #[serde(default)], or only its
                             indexes changed)
```

The second is the shorter way for a simple change. Had version 2 only added `added_at`, which
is an `Option`, and an index, version 2 could read every older row as it is, and
`.migrate::<Product>()` would do, with no older struct to keep.

Keep the line for as long as a database may still have older rows. Once a migration has
finished everywhere, it does nothing, and can go, with the older struct.

## Rolling Upgrades Across a Cluster

A *rolling upgrade*\index{rolling upgrade} replaces the code on one node at a time: stop it,
start it with the new binary, wait until it serves, then the next. The other nodes keep a
majority throughout, so the shop never stops selling.

During one, nodes run different code. That's fine for applying the log, which every node does
byte for byte, without needing to understand what it applies. It isn't fine for writing:

::: warning
**Once a migration finishes, older code can no longer write that model.** A node running
version 1 would write version 1 products, which the table no longer accepts; its writes are
refused (`this node's code is older than the schema`). So a migration must not finish until
every node runs code that knows the new version.
:::

haplak keeps that rule for you. Each node records, as it starts, which version of each model
its code knows, in a row of the framework's own; and each migration waits until every node in
the cluster has recorded the new version. With node 0 upgraded and nodes 1 and 2 not, node 0
says:

```console
n0: migrating Product to version 2 once every node runs code that knows it
```

and waits, while nodes 1 and 2 go on writing version 1 products, and node 0 reads them
through the defaults (and the stock page falls back, as the index isn't built). When the last
node starts with the new code, the migration runs, finishes, and the indexes become ready.

This test does exactly that: three nodes running version 1, with products in it, upgraded one
at a time:

```{.rust include="ch14/tests/upgrade.rs" anchor="rolling"}
```

1. Node 0, stopped and started again on its own files, with version 2's code.
2. Its migration waits: the index isn't built yet.
3. So node 1, still on version 1, can still write.
4. Once all three run version 2, the migration finishes, the version 1 write included.

The procedure for a real cluster is the same, and Chapter 20's deploy script follows it,
after asking every node what the new code would do with its data:

1. Deploy code that *can read* the new version everywhere, one node at a time.
2. The migration runs once the last node has it.
3. Only then do older binaries become unusable. Until then, a node whose new binary won't
   run can go back to its old one, and the script puts it back; after, it can't.

::: note
A node that never comes back holds a migration up for ever, since it never records the new
version. The waiting message says why; Chapter 20 covers replacing a node.
:::

## Summary

Every change to a model's fields is a new version, recorded by the database, and code must
say so. Older rows stay readable through a new field's default, and the previous version's
type is kept to read them as they were. Code that doesn't say how to read them is refused. A
new index builds while rows are rewritten, and code using it falls back meanwhile. A
migration is a pure function from old to new, run in batches of ordinary transactions, and
finished by a transaction every node checks. During a rolling upgrade, haplak waits until
every node runs code that knows the new version before finishing it, because afterwards
older code can't write that model.

In the next chapter, the shop talks to other programs: a JSON API, exports to PostgreSQL and
MariaDB, a sitemap and a feed.
