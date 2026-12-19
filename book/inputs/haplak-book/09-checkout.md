# Checking Out

Kettle & Crumb can finally sell something. In this chapter a logged-in customer checks out:
they see their basket and its total, give an email address and a card, and place the order.
The basket becomes an order, the card is checked, and a confirmation email goes to the
customer. Each of those steps has a trap in a cluster: the order mustn't charge a price the
customer didn't see, the card mustn't be checked inside a transaction that may run twice,
and the email must go once, not once per node, and not never. You'll avoid all three.

## An Order Is One Transaction

An order records what the customer bought, at the prices they paid:

```{.rust include="ch09/src/models/order.rs" anchor="order"}
```

Its key is a number the database gives it as it's placed, 1, 2, 3 (a serial key, like a
product's id in Chapter 3), which the customer sees as `#1042`.

Its lines copy each product's name and price, rather than only pointing at the products,
since a product's price may change tomorrow and the order must still say what was paid. A
reference is for *which* product; a copy is for what it was then. Each line still names
its product, as a `Ref<Product>` in a `#[haplak::embedded]` struct, like a basket's line
(Chapter 6), and `customer` names a row of haplak-auth's users table, as a `Ref<User>`:
`User` is a model like the shop's own, so the compiler knows which table each one refers
to, and every node checks both. So a product someone has bought can't be deleted (the shop
never deletes one anyway), and an order's page can always reach its products.

`placed_at` is an `AgreedTime`, which no code of the shop's fills in. The database does, with
the time the cluster agreed to the order, as it's placed. Chapter 10 has more to say on times.

`payment` is a key too: the card processor's reference for the payment. But it names
something in the processor's system, which no node can see, let alone check, so it's a
plain `String`. A key into another system is never a `Ref`.

Every top-level reference is indexed, so `customer` finds a customer's orders, for their
"Your orders" page:

```{.rust include="ch09/src/pages/order.rs" anchor="orders"}
```

1. The orders whose `customer` is this user. `OrderIndex::customer` is made for the reference
   with no attribute, and `only` narrows it to one key. The key is an `Id<User>`, which
   `signed_in` gives: the session's user's id (a number the database gave them as they
   registered). A bare number, or a reference to another table, wouldn't compile.
2. The last hundred of them, the last first. Rows with the same key in an index are in order of
   their primary key, and an order's is a serial number, so the last are the newest. Only
   those rows are read, so the page costs the same for a customer with a thousand orders.
   (`tx.all_by(OrderIndex::customer, &me)` would return every one, oldest first.)

Placing an order is one transaction, which reads the basket, writes the order, removes the
basket, and queues the confirmation:

```{.rust include="ch09/src/orders.rs" anchor="place"}
```

1. The basket's lines, at the products' prices now.
2. Not what the customer agreed to: refused (next section).
3. The order's number, the next one, given by `insert_serial` as the row is inserted.
4. When it was placed: filled in as the transaction commits, the same on every node.
5. The basket goes, but its products don't go back on the shelf: they were taken off it when
   they went in the basket (Chapter 6), and now they're sold.
6. The confirmation's text, which names the order's number, so it's made here (the last
   section).
7. The confirmation email, queued in the same transaction.

Either all of it happens, on every node, or none of it does. There's no moment at which the
order exists and the basket does too, or the email is queued for an order that didn't
commit.

The order's number comes from a counter that every checkout reads and moves on, in its
transaction: the hot row of Chapter 6. So two checkouts at once, even on different nodes,
take turns: one commits, and the other runs again and gets the next number. At a shop's few
orders a minute that costs nothing you'd notice, and in return the numbers have no gaps,
and are never given twice. A number also says roughly how many orders the shop has taken,
which most shops don't mind; one that did would keep a random key, and add a number beside
it.

## Buying Exactly What the Page Showed

Between the checkout page showing a basket and the customer pressing "Place the order", an
admin may change a price, or the customer may change their basket in another tab. The order
must not charge something they didn't see.

So the checkout page keeps the total it showed in its own state, and when the form is sent,
`place` compares it with the basket as it is now, before going any further:

```{.rust include="ch09/src/pages/checkout.rs" anchor="place"}
```

1. The basket's total isn't the total the page showed. The page takes the basket as it is
   now, shows it, and says why it didn't place the order.
2. Today's date, for the card's expiry: `db.now()` is the time by the cluster's clocks, and
   it's read here, outside the transaction (Chapter 10 says why, for both).
3. Placed: on to the order's page.

The page's check happens on this node's snapshot, a moment before the transaction. The
transaction then checks again, against the log, that the lines are exactly the ones the
page read, so no change can slip in between: if one did, the transaction refuses, and the
page says the basket changed. Each problem is a message for the form:

```{.ini include="ch09/locales/en-GB/app.ftl" anchor="problems"}
```

The last of those deserves its own word. If the transaction's time runs out because a
majority can't be reached, the page can't know whether the order was placed: it may yet
be decided. Telling the customer "it failed, try again" could make them order twice. So it
says what it knows, and points them at "Your orders".

## Checking a Card (Without Charging It)

A real shop takes payments through a provider, over the network. Calling one from inside a
transaction's closure would be a side effect, and a closure may run more than once
(Chapter 3), so a retried transaction would charge the card twice. The call goes before the
transaction, as you saw in `place`: the provider *authorises* the amount (holds it on the
card) and returns a reference, which the order records. Once the order has committed, the
shop *captures* the payment; if the order is refused, it *voids* the authorisation instead.

Kettle & Crumb checks cards without charging them, with a stand-in for a provider, so it
runs and is tested without an account with one. The form reads the card's number and
checks its last digit, as every card's last digit is a check on the others (Luhn's check):

```{.rust include="ch09/src/core/checkout.rs" anchor="card"}
```

and the stand-in approves any good number that hasn't expired, but for one test number it
always declines:

```{.rust include="ch09/src/core/card.rs" anchor="authorise"}
```

Its "today" is an argument, not a call to the clock, so it's pure, and tested without
waiting for a card to expire.

::: warning
**Don't keep card numbers.** The order keeps only the payment's reference. A card number in
a row would be on every node, in every backup, and in the log for about a day after it was
deleted (Chapter 13 explains why). A real provider's page or form usually takes the number,
so the shop never sees it at all.
:::

## Sending the Confirmation Email: the Outbox

Sending an email is a side effect too, and a worse one in a cluster. If every node that
applied the order sent it, it would go three times. If only the node that took the order
sent it, after the transaction, and that node crashed in between, it would never go.

haplak-mail's answer is an *outbox*:\index{outbox} the email is a row, queued in the same
transaction as the order, so it exists if and only if the order does. Each node runs a
worker that looks for emails due. Each email has an owner among the nodes, chosen from its
id, which *claims* it (a transaction of its own) and sends it; of two nodes claiming at
once, one commits and the other's conflicts, so exactly one sends each email. If the owner
is down, another node claims the email once it has waited long enough, and if a claim's
node dies before sending, the claim expires and the email is due again. The email's
address and text are cleared once it's sent (Chapter 13).

The email is made before the transaction, so that a retried closure queues the very same
email rather than a second one. Its text names the order's number, which only the
transaction knows, so the text is made inside it: a text template, written like a page's,
in the customer's language, which is the page's (`ctx.lang()`), filled with what was
decided before the transaction, and the number:

```{.rust include="ch09/src/orders.rs" anchor="mail"}
```

That's still pure (the same number always makes the same text), and `Mail::text` gives the
same email, with its id, that text, so a retry queues it once.

With no mail server configured, each node writes what it sends to its log, which is where
`run.sh` shows it. Here, the order was placed on node 0, and node 2 sent the confirmation:

```console
n2 | mail <614d95fd2ddbefaecbdefdd72144e2fd@localhost> to ann@example.com: Your order from Kettle & Crumb
n2 | Hello ann,
n2 |
n2 | Thank you for your order, #1. You bought:
n2 |
n2 | 1 × Brown Betty teapot, four cups, at £24.00 each
n2 | 1 × Linen tea towel, at £9.00 each
n2 |
n2 | Total: £33.00
n2 |
n2 | We'll send it to you soon.
```

Chapter 19 points the mail at a real server. Delivery is "at least once": a node that sent
an email and crashed before recording it may have it sent again, so each email carries a
`Message-ID` that lets mail systems drop the copy.

This test places an order on a three-node cluster, and checks that its confirmation is sent
once:

```{.rust include="ch09/tests/checkout.rs" anchor="placed"}
```

Two customers checking out at once, on different nodes, get the numbers 1 and 2, each
email naming its own. Since the numbers are easy to guess, the order's page shows an order
only to the customer who placed it:

```{.rust include="ch09/src/pages/order.rs" anchor="owner"}
```

1. Someone else's order answers as if there were none, so guessing numbers reveals nothing.

```{.rust include="ch09/tests/checkout.rs" anchor="numbers"}
```

1. In whichever order the two commit.
2. Ann's guess at Bob's order: not found.

And this test checks that a declined card, or a basket that changed in another tab while the
checkout page was open, places no order and sends no email:

```{.rust include="ch09/tests/checkout.rs" anchor="refused"}
```

1. The page stays where it is, and says why.
2. It shows the basket as it is now, ready to be ordered again.

## Summary

An order is one transaction: it reads the basket, writes the order with the prices paid
and the next order number, removes the basket, and queues the confirmation email, whose
text names the number. The checkout page keeps the total it
showed, and both the page and the transaction refuse an order whose basket has changed. The card is checked before the transaction, never inside it, and the order keeps
only the payment's reference. The confirmation is a row in an outbox, written with the
order, and sent once, by whichever node claims it.

In the next chapter, the shop learns about time: baskets left too long are emptied, and
work happens on a schedule.
