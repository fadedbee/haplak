# Admins, Invitations and Closing the Door

Since Chapter 5, anyone who found the staff's pages could change the catalogue. In this
chapter they become the admins' alone. You'll meet the shop's first admin, made when the
cluster first starts; give admins the pages haplak-auth provides for managing users; let
them close registration for every node at once, or let people in one at a time with
invitations; and limit sign-ups across the whole cluster. Then you'll build the shop's own
admin page: stock, with the products running low at the top.

## The First User

A new shop has no users, so who could make the first admin? haplak-auth answers that
itself: as each node starts, if there's no user called `admin`, it registers one, an admin,
with a random password, and prints the password, once:

```console
$ ./run.sh --fresh
...
n1 | seeded the catalogue with 8 products
n1 | serving http://127.0.0.1:8081
n0 | serving http://127.0.0.1:8080
n2 | serving http://127.0.0.1:8082
n1 | registered the first user, admin, with password vdPSoHY7yLnpvnOh0frFxU (change it on the account page)
```

Every node tries; as with seeding the catalogue, one transaction wins and the others find a
user already there. The password is 22 letters, digits and underscores, which a double-click
selects whole, in a terminal or a browser, ready to copy. Log in as `admin` with it, and
change it on the account page.

The first user, and the rest of haplak-auth's choices, are in its `AuthConfig`, which the
shop now sets in `app()`:

```{.rust include="ch08/src/lib.rs" anchor="app"}
```

1. The first user's name (`None` for none, if you'd rather register the first admin some
   other way).
2. Whether anyone may register, until an admin says otherwise.
3. The sign-up budget, below.

This test checks that the first user exists, and is an admin, as soon as a cluster starts:

```{.rust include="ch08/tests/admin.rs" anchor="first"}
```

## Admins, and Disabling a User

A user is an admin if their row says so. haplak-auth's users page, `/users`, is for admins:
it lists every user, and lets an admin make another user an admin (or not), and disable a
user (or enable them again). Disabling a user ends every session they have, on every node,
by the same session generation that logs a user out everywhere (Chapter 7), and stops them
logging in.

An admin can't disable themselves or stop being an admin, so a cluster always keeps the
admin who's acting. And each of these changes is a transaction, so an admin on node 0 and
another on node 2 changing the same user at the same moment are put in order, like
everything else.

The layout links to the users page, and to the page for adding people, for those who may
use them:

```{.html include="ch08/templates/layout.heex"}
```

## Closing Registration for Every Node at Once

Open registration suits a shop; it doesn't suit a shop being attacked by a script that
registers thousands of accounts. An admin can close it, from the users page. The setting is
a row in the database, so closing it on one node closes it on all of them, at the same
point in the log. And registering checks the setting *inside its transaction*, so a
registration that started on another node a moment before the door closed is refused if it
would land after:

```{.rust include="ch08/tests/admin.rs" anchor="closed"}
```

## Invitation Links That Work Once

With registration closed, admins can still let people in. The page at `/invite` makes an
invitation link: a token, signed with the cluster's secret, that names who made it and a
random number of its own, and lasts a week. Nothing is written when it's made, so making
links costs nothing.

Using one is a transaction that registers the new user and records the link's number as
used, by inserting a row with that number as its key. A second use, on any node, would
insert the same key, so it's refused: the link works once, even if two people use it on
two nodes at the same moment. It's much the rule that kept product codes unique in
Chapter 5, kept by the primary key itself instead of a unique index.

`AuthConfig` can let every user, not only admins, make invitations (`invitations`) or
register others (`users_register`). The shop leaves both to admins.

## A Sign-Up Budget for the Whole Cluster

Rate limits are per node (Chapter 7), so they can't stop a script spreading its sign-ups
across every node. The sign-up budget can: it's kept in the database, so the whole cluster
shares it. `Budget::new(25, 100)` allows 25 sign-ups at once, refilling at 100 a day; each
registration (self-made or through an invitation) takes one from it, inside its
transaction. Once it's spent, registering is refused until it refills, on every node.

Set it well above your busiest day's sign-ups. It's a ceiling for floods, not a throttle
for customers.

## The Shop's Own Admin Pages: Stock and Low Stock

Now the shop's own staff pages. They're for admins only, so they get their own live
session, with their own check:

```{.rust include="ch08/src/admin.rs" anchor="require"}
```

A visitor who isn't logged in is sent to log in; a customer who isn't an admin is refused,
with a 403. The admin pages are the product form, and a new stock page:

```{.rust include="ch08/src/pages/mod.rs" anchor="admin"}
```

```{.rust include="ch08/src/lib.rs" anchor="admin"}
```

The product form saves in its own `handle_event` (Chapter 5), so this check covers saving
too: an event reaches only a page that has mounted, and these pages mount only for an admin.
The check runs as a page mounts, so an admin who loses the role keeps a form that's already
open until the page next connects.

Stock taking moves off the product pages, where customers could see it, to the stock page.
It lists every product, the fewest in stock first, so what needs ordering is at the top:

```{.rust include="ch08/src/core/stock.rs" anchor="low"}
```

```{.html include="ch08/templates/stock.heex"}
```

The page watches the whole products table, as the catalogue does, so it changes as baskets
take stock on any node:

```{.rust include="ch08/src/pages/stock.rs" anchor="mount"}
```

and its buttons are events naming the product: stock taking, in the same transaction as
Chapter 4's (which now also refuses more stock for a discontinued product), and
discontinuing it, or bringing it back (below):

```{.rust include="ch08/src/pages/stock.rs" anchor="event"}
```

The admin pages are for admins only, and the stock page puts the scarcest first:

```{.rust include="ch08/tests/admin.rs" anchor="pages"}
```

::: note
The stock page reads every product and sorts them in memory. For a catalogue of hundreds,
that's nothing. For tens of thousands, an index on `stock` would let the page read
only those below `LOW`, in order; Chapter 14 adds an index to a live table.
:::

## Discontinuing a Product

The shop never deletes a product (Chapter 6): baskets name products with checked
references, and so will orders, so the database would refuse anyway. When the shop stops
selling one, an admin *discontinues*\index{discontinued product} it: a field on the
product, `discontinued: bool`, which takes it out of the catalogue, and makes its page say
"No longer sold". Old orders and links still reach it.

It may be set only when none is left: none on the shelf, and none in any basket, since a
basket's products are only held for it and can be put back. Then nothing can put one in a
basket or back on the shelf, so a discontinued product stays at none for good. The rule is
pure:

```{.rust include="ch08/src/core/stock.rs" anchor="discontinue"}
```

and the stock page applies it in one transaction:

```{.rust include="ch08/src/pages/stock.rs" anchor="discontinue"}
```

1. The baskets that hold it: `belonging_to::<Basket>` finds every basket whose lines name this
   product. It knows which field links them from the types (a `Basket` refers to a
   `Product` only through `lines.product`), and reads the index that checks those
   references, so it's one index lookup, not a scan of the baskets. (If a model referred to
   another through two fields, it would say so and ask for `all_by` on the one you mean.)
2. The rule: none on the shelf, none in a basket.
3. Written in the same transaction as the reads. They're recorded, so if a customer puts the
   product back meanwhile, on another node, this transaction conflicts and runs again, and
   then refuses.

Bringing it back clears the field, and then stock can be added again. Nothing else changes:
the product page, the catalogue and putting one in a basket check `discontinued`, and the
product form keeps it as it was (the form doesn't show it).

```{.rust include="ch08/tests/discontinued.rs" anchor="discontinued"}
```

1. Discontinued, once the last copy was put back and taken off the shelf.
2. Its page still answers, since orders will link to it.
3. Refused until it's brought back.

## Summary

The first admin is made when a cluster first starts, with a password printed once.
Admins manage users on haplak-auth's pages, close registration for the whole cluster with a
row in the database, and let people in with invitation links that work once, because using
one inserts a key that can only be inserted once. A sign-up budget in the database limits
registrations across every node. The shop's own admin pages are a live session of their
own, checked as they mount, which covers what they save too. A product the shop stops
selling is discontinued, never deleted, and only once no shelf or basket holds one.

In the next chapter, customers check out: an order, a card, and a confirmation email sent
once.
