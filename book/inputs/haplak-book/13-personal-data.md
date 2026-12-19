# Personal Data and the Right to Be Forgotten

A shop holds personal data: email addresses, delivery addresses, who bought what. The law
in many places gives each customer the right to have theirs erased, and a careful shop would
want to anyway. In this chapter you'll give customers a "Forget me" button that deletes
theirs from every node at the same moment, and you'll learn where a deleted value lingers,
and for how long. You'll also be plain with them, and with yourself, about what deleting
can't reach.

::: note
`Order` has a new field, and its `customer` may now be none, so start this chapter's shop
with `./run.sh --fresh`.
:::

## Personal Data in Ordinary Fields

Orders now have a delivery address. It's an ordinary field, read and written like any other:

```{.rust include="ch13/src/models/order.rs" anchor="order"}
```

It's an `Option` so that it can be deleted (set to `None`) while the order stays. Its
`#[export(skip)]` keeps it out of the exports of Chapter 15: a copy of the shop's data made
for reporting has no need of where each customer lives. Only a backup, which must restore
everything, includes it. `customer` becomes an `Option` too, an `Option<Ref<User>>`, for the
same reason: forgetting a customer sets it to `None`, and the order stays. An order with no
customer isn't in the reference's index at all. It's still a *checked
reference*:\index{checked reference} the database makes sure it always names a user who
exists. But removing that user no longer has to be refused: an `Option<Ref>` at the top of a
row is set to `None` instead, in the same transaction, with no attribute to say so.

The checkout form asks for the address beside the email address and the card:

```{.rust include="ch13/src/core/checkout.rs" anchor="fields"}
```

## Where a Deleted Value Lingers

Deleting a value (writing over it, or removing its row) takes it out of the database at once,
on every node. But the log still holds the transaction that wrote it, and the log is how a
node that fell behind catches up. So each node keeps a tail of recent log, and deletes older
segments as the database compacts the log behind it. Three settings bound how long that tail
can be:

- `node.compaction.keep_max_minutes` (a day): the tail never reaches back further than this.
- `node.compaction.segment_max_minutes` (an hour): a log segment is closed once it's been
  open this long, however little it holds, since compaction deletes whole segments.
- `db.compact_every_minutes` (an hour): the database compacts at least this often, even
  when the shop is quiet.

With the defaults, a value deleted from the database has left every running node's log
within about a day and two hours. Appendix E lists the settings; Appendix F says what a
shorter bound costs.

::: warning
**A day is a decision.** A shorter `keep_max_minutes` means a node that's been down for
longer than it can't catch up from the log, and must be sent a snapshot instead. That's
slower, but it works; choose the bound your privacy notice promises.
:::

## Email Addresses: Unique Until Forgotten

haplak-auth keeps a customer's email address in their user row, in an ordinary field with a
unique index (two accounts can't share an address, or a password reset could go to the wrong
person). Addresses are stored in lower case, so `Ann@Example.com` and `ann@example.com` are
the same address. When the user row goes, so does its index entry, and the address is free
again:

```{.rust include="ch13/tests/forgetting.rs" anchor="unique"}
```

## Confirming an Address, and Resetting a Password

With email on (it came with the `auth` feature), haplak-auth's account page lets a customer
give an address. Setting it queues an email with a link, in the same transaction, through the
outbox of Chapter 9; following the link confirms the address. Only a confirmed address gets
password resets, so a mistyped address can't receive one.

"Forgot your password?" asks for a username or an address, and answers the same whether or
not there's such an account, so it can't be used to find out who shops here. The reset link
works once, for an hour: it carries a tag of the current password's hash, so any new
password spends it. Choosing a new password ends every session, on every node, and logs in.

You built none of this, and that's the point of a feature crate. But it's worth knowing what
it does with the data: the address is in the user row, the emails about the customer are
marked as being about them, and both can be forgotten.

## Logging In with an Email Address

Kettle & Crumb's customers choose a username, and may add an address later, for resets. Many
sites have no usernames at all: you register with your address, and log in with it. One
setting does that:

```rust
let users = AuthConfig {
    login_with: LoginWith::Email, // or LoginWith::Either
    ..AuthConfig::default()
};
```

With `LoginWith::Email`,\index{logging in!with an email address} registering asks for an
address, a password and (if they like) a name, and logs in at once; a confirmation link is
sent, as when an address is added. `LoginWith::Either` asks for a username, an address, or
both. Whatever the setting, a customer logs in with whatever they have: what they type is
looked up as an address if it has an `@`, else as a username (which can't contain one), so
changing the setting never locks anyone out.

Resets work differently in email mode. There, the login address gets a reset link whether or
not it's been confirmed, and following the link confirms it. So if someone registers with
another person's address, the address's owner can take the account over, by asking for a
reset: receiving the email proves the address is theirs. With usernames, an unconfirmed
address might be a typo, and a reset sent there would hand the account to a stranger, so it
gets none.

The shop keeps usernames: they're friendlier on its pages and in its admin's lists, and its
customers needn't give an address to buy a teapot. For a customer with no address who forgets
their password, an admin's "give a new password" button on `/users` makes one, shown once,
and ends all their sessions.

## Forgetting a Customer, on Every Node at Once

The "Forget me" page explains what will happen, and asks the customer to type their username
to confirm it. The plain route behind it checks the form, then forgets them, by their id:

```{.rust include="ch13/src/web.rs" anchor="forget"}
```

1. Not their own username: sent back, nothing done.

Forgetting is one transaction:

```{.rust include="ch13/src/customers.rs" anchor="forget"}
```

1. Admins are refused: a cluster must keep an admin, and another admin can take the rights
   away first.
2. Each of their orders (found by their reference, `Id::of(&user)`, while it still names
   them) loses its delivery address.
3. Their account and everything haplak-auth keeps about them, with `remove_user`: the
   account, with its email address (every session ends, since a session names a user who no
   longer exists, and the name and the address are free for someone else), their
   two-factor login if they had one (Chapter 21), and the emails about them (next section).
   Removing the account also clears every checked reference to it: each order's `customer`,
   and, in haplak-auth, who they invited and which invitation they used.

Because it's one transaction, the customer is forgotten at one point in the log, on every
node: there's no moment at which some nodes have forgotten them and others haven't, and no
way for it to happen halfway. The orders stay, since a shop must keep its accounts, but
without the customer: their `customer` becomes `None`, so a new customer who happens to
choose the same username can't see them.

Nothing in `forget` had to remember those references. `tx.remove` clears each checked
reference to the row it removes (or refuses, below), and every node, applying a transaction,
refuses one that would leave a checked reference naming a row that's gone: the same check
everywhere, like a unique key's. So a model added next year with a checked reference to
users can't be missed here: removing a user clears it too, and code that forgot it would be
refused, not leave it dangling.

A `Ref` that isn't an `Option` keeps its row: removing the row fails with
`Error::Referenced` (its `message()` tells a user how many rows refer to it), until they've
gone or been changed. That's how a basket's or an order line's product works (Chapter 6),
and an optional reference can ask for the same, with `#[reference(on_delete = "restrict")]`.
A reference inside a `Vec` or a struct, like an order line's, is always refused, never
cleared: there's no field in the row to set to `None`.

Some rows are worth nothing without the row they name: a product's reviews, say, if the shop
had them. Their reference can say `#[reference(on_delete = "cascade")]`, and then deleting
the product deletes its reviews too, and whatever cascades from those, all in the one
transaction. The shop has no such rows. An order isn't one: it must outlive the customer, so
its reference is cleared instead.

## Forgetting Their Emails Too

The emails the shop sent a customer are personal data too: their address, and what they
bought. haplak-mail marks each email as being *about* someone, by a tag that names no one
(the checkout said `.about(&customer.mail_tag())`, which is `user:42` for user 42), and
clears an email's address and text once it has been sent (or given up on).
`haplak::mail::forget(tx, tag)` clears every email with that tag, sent or still waiting, in
the same transaction; `remove_user` does it for you.

This test places an order with a delivery address, forgets the customer, and checks, on
another node, that the address is gone, the account too, and the order kept without them:

```{.rust include="ch13/tests/forgetting.rs" anchor="forget"}
```

1. The order, read back on another node: no address.

## What Deleting Can't Reach

Be plain about this in your privacy notice, because some of it isn't obvious:

- **The recent log,** for up to the bound above: about a day, with the defaults.
- **Fields you keep.** The order's lines and prices, and the time of each order, stay with
  the order, without the customer's name.
- **Each node's database file.** A deleted value's page is free, and is written over as the
  file is used, but not straight away. `haplak-db compact-file` rewrites a stopped node's
  file without its free pages.
- **Emails already delivered** are in the customer's mailbox and the mail servers' logs.
- **Copies outside the cluster:** backups, exports (Chapter 15), log archives (if you turn
  them on), and anything a node wrote to its own logs or journal (with no mail server
  configured, Chapter 9's emails, addresses and all, go to the node's log).
- **Pages already open** keep showing what they had until they're reloaded.

## Summary

Personal data lives in ordinary fields, and forgetting a customer deletes it: one
transaction removes their account and its email address, deletes their orders' delivery
addresses, takes their names off, and clears the emails about them, on every node at the same
point in the log. The old values leave each node's log within a bound you set (about a day,
by default), and `#[export(skip)]` keeps a field out of every export but a backup.

In the next chapter, models change shape while the shop runs: a new version, a new index,
and an upgrade of the whole cluster, one node at a time.
