# Evolving Your Models

Three times now, a chapter has changed a model and told you to start the shop again with
`--fresh`, throwing its data away. A real shop can't do that: its products, customers and
orders must survive every release. In this chapter you'll change the shape of `Product` while
the shop keeps running: a new field, two new indexes, and every existing product rewritten
to the new shape. Then you'll upgrade a running cluster to the new code one node at a time,
without the shop ever stopping, and see the one rule that makes that safe.

This is the first change you can make to a running shop without `--fresh`: run this chapter's
code on Chapter 13's data, and the products are migrated.

## When a Model Needs a New Shape

The shop wants two things it can't do well with `Product` as it is:

- **The stock page** (Chapter 8) reads every product and sorts them by stock. An index on
  `stock` would give them in order, and the low ones alone (`..=LOW`) without reading the rest.
- **The feed of new products** (Chapter 15) needs to know when each product was added.

Both are changes to the model. And every change to a model's fields is a new *version* of
it: the database records each version's fields (a fingerprint of their names and types), and
code that opens a database with a different `Product` under the same version is refused
(`SchemaMismatch`), the same way on every node. So a changed model always says so.

## Model Versions, and Rows Written by Older Code

Here is version 2:

```{.rust include="ch14/src/models/product.rs" anchor="product"}
```

1. Version 2.
2. An index on `stock`: the new index.
3. A new field. Rows written by version 1 don't have it, so it has a default (`#[serde(default)]`),
   and version 2 code can read them. `#[sql(timestamp_ms)]` tells exports it's a time.

Version 1 isn't thrown away: it's kept, under another name, in `src/models/old/`, so the code
can still read rows that version 1 wrote:

```{.rust include="ch14/src/models/old/product_v1.rs" anchor="v1"}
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

1. The index is ready: the products, the fewest in stock first, read in order.
2. Still building: every product, sorted here, as in Chapter 8.
3. Either way, each with how many have been sold (Chapter 11).

The daily report does the same with `..=LOW`, reading only the products running low once the
index is built.

### Turning On a Check

A new version may also make a reference checked, by changing an unchecked `Id<M>` field to
a `Ref<M>` (Chapter 6). They're stored the same way, so no row needs rewriting for the type,
but the reference gets an index and a check, which changes the definition, so it's a new
version too. Rows written before may already name rows that have gone, since nothing
checked them:

- If the reference's index already covers the table, the new version is recorded only if
  every row's reference resolves. If one doesn't, it's refused, and the node won't open, saying
  which row: clean those up with the code you have (whose version doesn't check them), then
  upgrade.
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

```{.rust include="ch14/src/models/product.rs" anchor="upgrade"}
```

Products that existed before version 2 get `added_ms: 0`: added before the shop recorded
when. (A migration can't ask the clock: like a transaction's closure, it may run more than
once, and every node must agree on what it wrote.)

The app says which migrations to run:

```{.rust include="ch14/src/lib.rs" anchor="migrate"}
```

When a node starts, haplak runs each migration in the background. It reads older rows on its
node's snapshot, a hundred at a time, and rewrites them in ordinary transactions, each reading
its rows by key, so it conflicts only with writes to the same products (a customer's basket
taking a teapot), and those it retries. When a pass finds no older rows left, a last
transaction *finishes* the migration: every node checks that no older row remains, and the
new indexes become ready. If some node wrote an older row meanwhile, the finish is refused,
and another pass follows.

The same function serves exports (Chapter 15), which write every row in the current version,
converting any not yet migrated.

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

The procedure for a real cluster is the same, and Chapter 20's deploy script follows it:

1. Deploy code that *can read* the new version everywhere, one node at a time.
2. The migration runs once the last node has it.
3. Only then do older binaries become unusable. Keep the previous binary until then, and
   don't roll back past a finished migration.

::: note
A node that never comes back holds a migration up for ever, since it never records the new
version. The waiting message says why; Chapter 20 covers replacing a node.
:::

## Summary

Every change to a model's fields is a new version, recorded by the database, and code must
say so. Older rows stay readable through `#[serde(default)]`, and the previous version's type
is kept to read them as they were. A new index builds while rows are rewritten, and code
using it falls back meanwhile. A migration is a pure function from old to new, run in
batches of ordinary transactions, and finished by a transaction every node checks. During a
rolling upgrade, haplak waits until every node runs code that knows the new version before
finishing it, because afterwards older code can't write that model.

In the next chapter, the shop talks to other programs: a JSON API, exports to PostgreSQL and
MariaDB, a sitemap and a feed.
