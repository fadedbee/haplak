# A Table for Every List

A basket has lines, an order has lines, a product has search words, a two-factor login has
recovery codes. The shop keeps each of those lists as a table of its own, whose rows name
what they belong to, so every field of every row holds one value. That's *first normal
form*,\index{normalisation}\index{first normal form} and Chapter 6 chose it for the whole
shop. haplak-db doesn't insist: a field may be a `Vec`, even of structs. This appendix sets
out what the shop's choice buys and what it costs, when a list inside a row would do, and how
to move one out if it stops doing.

## The Two Shapes

The shop's basket and its lines are two tables (Chapter 10 gave the basket its deadline):

```{.rust include="ch22/src/pure/models/basket.rs" anchor="basket"}
```

1. A line's key is its basket and its product, so a basket has at most one line for each, and
   its lines are next to each other in the table.
2. Deleting a basket deletes its lines.
3. A product that a line names can't be deleted.
4. The database keeps the total held of each product.

The other shape is one table, whose rows hold their lines:

```rust
#[haplak::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Basket {
    #[primary_key]
    pub id: String,
    pub lines: Vec<Line>,
    #[deadline]
    pub empty_at: ClusterTime,
}

#[haplak::embedded] // <1>
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub product: Ref<Product>, // <2>
    pub quantity: u32,
}
```

1. Lets the database see the references inside a struct that's stored in another's row. A
   struct with a `Ref` in it must say so, or writing the row is refused.
2. Checked by every node, and indexed (as `lines.product`), like any other `Ref`. The baskets
   holding a teapot can be found, but not how many teapots they hold.

## What the Tables Buy

**The database does the adding up.** A sum adds one value for each row, so with a row for
each line it can keep how many of each product baskets hold, and how many have been sold
(Chapters 6 and 11). The bound on a product's stock compares it with the first of those, and
that's the whole of the shop's defence against selling a teapot twice. With lines inside
baskets, neither could be declared: each `add` would have to take the teapot off the
product's stock, and everything that ended a basket would have to put it back.

**The rules are declared, not remembered.** One line for each product is the key's doing. A
line that goes with its basket, or stops its product being deleted, is the reference's. Code
written next year, by someone who has never read this chapter, can't break any of them.

**A change is as small as what changed.** One more teapot writes one line, not the whole
list, and a transaction that reads one line conflicts only with a change to that line. A list
that grows without limit, such as a thread of comments, is no trouble as rows. Inside a row,
it would one day be too big to write (a transaction holds about a megabyte, Chapter 12).

**Any question can be asked of them.** A query joins lines to products (Appendix G), an index
can be put on any field of a line, and an export's `order_line` is a table with foreign keys
that every reporting tool understands (Chapter 15), where a list would be a column of JSON.

**Each part has its own version, and its own end.** A new field in a line migrates the lines,
not the baskets (Chapter 14). Forgetting a customer deletes the rows with their address in,
and leaves the orders as they are (Chapter 13).

## What They Cost

**More to declare.** There are two structs and two table ids where there was one, and a key
of two fields. A page that shows a basket reads its lines, then looks up each product, and
watches the lines rather than one row. Each of those is a line of code (`belonging_to`,
`follow`, `watch_belonging_to`), but it's a line more than reading a field.

**More rows to write.** An order of five products is a dozen rows: the order, its address,
its five lines and the five products' new stock. They're one transaction, so they still cost one round
trip to the other nodes, but each is stored, and versioned, on its own.

**An order of their own, only if you give them one.** A `Vec` keeps its items in the order
they went in. Rows come in the order of their key: here, by product. If the order matters,
as it does for a recipe's steps, it's a field: make it part of the key.

**A delete that grows.** Deleting a row deletes everything that cascades from it in one
transaction, so a row with tens of thousands of rows belonging to it must have them deleted a
batch at a time first (Appendix F).

What they don't cost is what you may remember from elsewhere. There's no trip to a database
server for each table, since every node reads its own copy: the lines are one range of local
rows, and each product one lookup.

## When a List Inside a Row Would Do

Keep a list inside its row when all of these hold:

- its items belong to that row, and mean nothing without it;
- they're read together, and changed together, by one writer at a time;
- there are few of them, and there's a limit to how many;
- no one will want to count them, total them, search them, or ask which rows have one;
- no other table will ever need to name one of them.

A shop's opening hours for each day of the week, the points of a line drawn on a map, the
choices a visitor last made in a filter: each is a value that happens to have parts, and
nobody asks about the parts. Baskets and orders fail on the fourth, as most lists in a
business do. If you aren't sure, use a table: a list that turns out not to need one has cost
a few lines of code, and a list that turns out to need one has to be moved.

If you do keep one, Chapter 7's test that every field holds one value will say so. Name the
field in the test as an exception, so that the next one is a decision too.

## Moving a List Out of Its Rows

Perhaps you began with a list in a row, and now need a total of it. Moving it takes three
releases, each deployed to every node (Chapter 20) before the next. It can't be done in one,
because a migration rewrites a row as a newer version of itself (Chapter 14), and can't make
rows in another table; and because, during a rolling deployment, nodes running the old code
would see a basket whose lines had moved as empty.

1. **Read both shapes, and write the old.** Add the lines' model beside the unchanged one.
   Everywhere that reads the list now reads the field and the table, through one function
   that adds them together. Nothing is in the table yet, but once every node runs this
   release, every node could read it.
2. **Write the new shape, and move the old.** Every transaction that changes a row first moves
   its list to the table, and empties the field, so that an item is only ever in one place.
   Rows nobody changes need a pass of their own: read them a hundred at a time with `read`,
   and move each in a small `write`. Start the pass once the last node runs this release,
   since a node on the first may still write the old shape. (Baskets wouldn't need it: each
   is emptied within half an hour.)
3. **Drop the field.** When no row has anything left in it, make a new version of the model
   without the field, and migrate to it. The first release's function now reads only the
   table.

::: warning
Check that the field is empty in every row before the third release. A field the new struct
doesn't have is ignored as its old rows are read, so anything still in it is lost, with no
error and no warning.
:::

The new table can keep its sums from the start, but declare a bound on one only in the third
release: until everything has moved, the table's total isn't the whole total. Then test the
move as Chapter 14 tests an upgrade, with nodes on each release in turn, and check the one
thing that proves nothing was lost: the total of every list is the same after each release
as it was before the first.
