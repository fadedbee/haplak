# Forms That Check as You Type

The shop's staff need to add products and change them. In this chapter you'll build the
product form: one page for a new product or a changed one, which checks each field as it's
typed, shows a problem beside the field that has it, and saves the product when the form is
sent. You'll see why its rules are checked three times (as the admin types, when the form
is sent, and in the transaction), and why that's one set of rules, not three.

::: warning
**These pages are open to anyone.** The shop has no accounts yet, so anyone who finds
`/admin/products/new` can add a product. Chapter 7 adds users and Chapter 8 admins, and
closes these pages to everyone else. Don't put this chapter's shop on the internet.
:::

## Reading a Form into a Struct

A form asks for values, and the code wants a struct. `#[derive(haplak::FormData)]` joins
the two: it reads each field of a live form into a struct field, checking it on the way,
much as an Ecto changeset or a Django form does. The product form asks for five things:

```{.rust include="ch05/src/core/product_form.rs" anchor="fields"}
```

1. `check` runs a function on the field's trimmed text: `Ok(())`, or a message saying
   what's wrong.
2. `parse` turns the text into a value of the field's type, here a price in pence, or a
   message.
3. A field with neither is any text, trimmed.

The derive gives the struct `ProductFields::from_form(&mut form, lang)`. It reads every
field, records each failing field's message in the form, and returns `Some(fields)` only
if all of them passed. The checks are ordinary functions, and pure, so they live in
`src/core/`:

```{.rust include="ch05/src/core/product_form.rs" anchor="checks"}
```

Being pure, they're tested in microseconds, without a page or a database:

```{.rust include="ch05/src/core/product_form.rs" anchor="tests"}
```

::: {.sidebar .webdevs title="Result<u64, Message>"}
`parse_price` returns either the price or a `Message`: a key in the catalogue, with its
arguments, translated only when a page shows it. A form's errors, a flash and a refusal
from a transaction are all `Message`s, so each viewer reads them in their own language, and
`msg!` checks at compile time that every key exists.
:::

## Showing Problems Beside the Field

The page's state is the form itself (a `haplak::view::Form`, which keeps each field's text
and problem), and which product it's changing, if any:

```{.rust include="ch05/src/pages/product_form.rs" anchor="state"}
```

Its template is a real HTML form:

```{.html include="ch05/templates/product_form.heex"}
```

`<.input>` is haplak-view's: a label, the input with the form's current value, and the
field's problem beneath it, if it has one. `<.form_problem>` shows a problem with the form
as a whole. `phx-change="check"` sends an event each time a field changes, and
`phx-submit="save"` when the form is sent.

A problem is shown only once the admin has *touched* its field (changed it, or tried to
save the form), so a new, empty form isn't covered in complaints before anyone has typed
anything. `Form` keeps track of that. The messages are in the catalogue, with the shop's
others:

```{.ini include="ch05/locales/en-GB/app.ftl" anchor="problems"}
```

## Rules as You Type, Rules in the Transaction

Every event goes to `handle_event`:

```{.rust include="ch05/src/pages/product_form.rs" anchor="event"}
```

1. The form takes the event's values, and marks the changed field as touched (or every
   field, when the admin saves).
2. Every rule runs, and each failing field gets its message.
3. Some rules need the database: a new product's code mustn't belong to another. That's a
   read, as the admin types:

   ```{.rust include="ch05/src/pages/product_form.rs" anchor="taken"}
   ```

4. Only a form that was sent, and has no problems, is saved: the next section.

A code that's free as the admin types might not be free a moment later: another admin, on
another node, might take it first. So checking as you type is a courtesy, not a guarantee.
The guarantee comes from the transaction that saves the product, which uses `insert` (you'll
see it in the next section). An insert reads its key as it writes it (Chapter 3 showed the
`get` it records, with `version: null`). If another transaction took the code first, every node rejects this one,
and `insert` reports `Error::AlreadyExists` when it runs again. The rule is checked against the
log's order, where there are no races.

## Saving, in the Live Page

When the admin sends a form with no problems, `handle_event` calls `save`, still in the
live page:

```{.rust include="ch05/src/pages/product_form.rs" anchor="save"}
```

1. A product's code is its primary key, so it can't change. The form shows it `readonly`,
   but anything can arrive in an event, so a changed product keeps the code it was opened
   with.
2. The transaction: insert a new product, or update a changed one. It's `FnMut`, so it
   clones the product for each time it runs. `update` fails if the product has gone
   meanwhile.
3. Saved: the page moves to the product's page, over the WebSocket that's already open,
   without loading a new HTML page. It's Chapter 2's live navigation, started by the
   server.
4. Another product took the code first, on another node, between the check as the admin
   typed and the transaction. The form shows the same message as before, beside the code.

Any other failure (no majority, as in Chapter 4) leaves the form as it was, with a problem
saying that nothing changed, so the admin can send it again.

An event is no more to be trusted than a form posted from anywhere: anything can send one
down the WebSocket. `handle_event` treats it so. Every field goes through `ProductFields`,
with every rule, before `save` sees it, and it's the same set of rules that checked the
fields as they were typed.

::: {.sidebar .rustaceans title="Why not a plain POST?"}
A traditional web application saves a form with an HTTP POST, and answers with a redirect,
so that reloading the next page doesn't post the form again. A live page doesn't need that:
the form travels over the WebSocket the page already has open, and nothing is reloaded.
Phoenix LiveView saves forms the same way. A live page does need a plain POST for one
thing: setting a cookie, since an update over a WebSocket has no headers to carry one.
Chapter 6 meets that with the basket.
:::

## The Admin's Product Form

One page serves both a new product and a changed one. Its URLs are listed with the
others:

```{.rust include="ch05/src/core/paths.rs" anchor="admin"}
```

and its `mount` fills the form in when it's changing a product:

```{.rust include="ch05/src/pages/product_form.rs" anchor="mount"}
```

The product page links to the form ("Change this product"), and the catalogue to a new one
("Add a product"). Add a product on node 0, and every open catalogue on every node lists it
at once: the catalogue's watch, from Chapter 4, sees every change to the table, however it
was made.

## Testing the Form

Two tests cover the form. The first types into the live form, through the test client, and
saves it:

```{.rust include="ch05/tests/forms.rs" anchor="live"}
```

1. Sending the form. The test client follows the page's navigation, as a browser would, to
   the new product's page.

The second sends forms with problems, and checks that nothing was saved:

```{.rust include="ch05/tests/forms.rs" anchor="refused"}
```

1. `Stayed`: the page didn't move, and shows the problem.
2. And no product was made.

## Summary

The product form reads its fields into a struct with `#[derive(FormData)]`, whose rules
are pure functions in `core`. The live page runs them as the admin types and shows each
problem beside its field. A form with no problems is saved by the page itself, in
`handle_event`, after the same rules have checked every field again, and a transaction's
`insert` makes the one rule that needs the whole cluster, a free code, hold even when two
admins race for it.

In the next chapter, customers start buying: baskets, stock held for them, and two
customers on two nodes reaching for the last copy of a book.
