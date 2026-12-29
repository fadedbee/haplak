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

It starts with Chapter 7's check, `require_user`, which sends a visitor who isn't logged in to
log in, and otherwise keeps the user on the page's context, where `ctx.get::<User>()` finds
them. Then a customer who isn't an admin is refused, with a 403. Chapter 21 replaces this check with
one of haplak's own, which can also ask admins for a code from their phone. The admin pages are the
product form, and a new stock page:

```{.rust include="ch08/src/pages/mod.rs" anchor="admin"}
```

```{.rust include="ch08/src/lib.rs" anchor="admin"}
```

The product form saves in its own `handle_event` (Chapter 5), so this check covers saving
too: an event reaches only a page that has mounted, and these pages mount only for an admin.
Nor does an admin who loses the role keep a form that's already open: haplak-auth closes their
pages, on every node, as it does when a session ends (Chapter 7). Their session is still good,
so their ordinary pages come straight back, and only the admin pages are refused.

Stock taking moves off the product pages, where customers could see it, to the stock page.
It lists every product, the fewest in the shop first, so what needs ordering is at the top:

```{.rust include="ch08/src/pure/stock.rs" anchor="low"}
```

The order, and what counts as low, go by `stock`: all the shop has, those in baskets
included. How many are left to buy goes up and down as customers fill baskets and empty them
again, but the shop has fewer only when some have gone for good, and that's when to order
more. The page shows both, how many there are and how many of them baskets hold:

```{.html include="ch08/templates/stock.heex"}
```

It reads and watches every product's `Stock` (Chapter 6), as the catalogue does, so it
changes as baskets are filled on any node:

```{.rust include="ch08/src/pages/stock.rs" anchor="mount"}
```

and its buttons are events naming the product: stock taking, in the same transaction as
Chapter 4's (which now also refuses more stock for a discontinued product), and
discontinuing it, or bringing it back (below):

```{.rust include="ch08/src/pages/stock.rs" anchor="event"}
```

1. "One fewer", when baskets hold all there are: the database refuses it, as it did on the
   product page in Chapter 6.

The admin pages are for admins only, and the stock page puts the scarcest first:

```{.rust include="ch08/tests/admin.rs" anchor="pages"}
```

::: note
The stock page reads every product and sorts them in memory. For a catalogue of hundreds,
that's nothing. For tens of thousands, an index on `stock` would let the page read only
those that are low, in order. That's another reason to go by `stock`: it's a field, so it can
have an index, and how many are left to buy is worked out from two tables, so it can't.
Chapter 14 adds an index to a live table.
:::

## Discontinuing a Product

The shop never deletes a product (Chapter 6): basket lines name products with checked
references, and so will orders, so the database would refuse anyway. When the shop stops
selling one, an admin *discontinues*\index{discontinued product} it: a field on the
product, `discontinued: bool`, which takes it out of the catalogue, and makes its page say
"No longer sold". Old orders and links still reach it.

It may be set only when the shop has none left, on the shelf or in a basket, since what's in
a basket can be put back. That's one number to check, not two. `stock` counts those in
baskets, and every node keeps it from falling below what they hold (Chapter 6), so when it's
0, no basket holds one. Nor can anyone put one in a basket after that, so a discontinued
product stays at none until it's brought back. The rule is pure:

```{.rust include="ch08/src/pure/stock.rs" anchor="discontinue"}
```

and the stock page applies it in one transaction:

```{.rust include="ch08/src/pages/stock.rs" anchor="discontinue"}
```

1. The rule, given the product's stock. There's no need to look for baskets that hold one.
2. Written in the same transaction as the read, which is recorded. If another admin adds stock
   meanwhile, on another node, this transaction conflicts and runs again, and then refuses.

Bringing it back clears the field, and then stock can be added again. The product page and
the catalogue check `discontinued`, and the product form, which doesn't show it, keeps it as
it is now, as it does the stock (Chapter 5). Putting one in a basket needs no check of its
own: the shop has none, so the database refuses the line, as it does for anything sold out.

```{.rust include="ch08/tests/discontinued.rs" anchor="discontinued"}
```

1. The last copy is in a basket, so it can't be taken away, and the next line finds that the
   book can't be discontinued either.
2. Discontinued, once the last copy was put back and taken off the shelf.
3. Its page still answers, since orders will link to it.
4. Refused until it's brought back.

## Summary

The first admin is made when a cluster first starts, with a password printed once.
Admins manage users on haplak-auth's pages, close registration for the whole cluster with a
row in the database, and let people in with invitation links that work once, because using
one inserts a key that can only be inserted once. A sign-up budget in the database limits
registrations across every node. The shop's own admin pages are a live session of their
own, checked as they mount, which covers what they save too. A product the shop stops
selling is discontinued, never deleted, and only once its stock, which counts those in
baskets, is none.

In the next chapter, customers check out: an order, a card, and a confirmation email sent
once.
