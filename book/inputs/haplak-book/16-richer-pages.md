# Richer Pages

Kettle & Crumb's pages have grown one at a time, and it shows: the catalogue, the search
results and (soon) other lists each write out a product's picture, name, price and stock for
themselves, and a fix to one is a fix to one. Its catalogue shows products in pages of four,
behind a "More" link that replaces one page with the next. In this chapter you'll pull the
repeated markup into a *component*, and let the catalogue grow in place as the customer asks
for more. You'll then give each product a quick look, which opens without leaving the
catalogue (a component with a *state* of its own), and the staff a page of orders that can
stay open all day (a *stream*). Last, the stock page will show what has just changed on it.

## Components: Pieces of Page

A component is a template of its own, with the fields it needs, used inside other templates
with a tag that starts with a dot. You've been using haplak-view's since Chapter 2:
`<.navigate>`, `<.input>`, `<.flash_group>`. The shop's own is a product as lists show it:

```{.rust include="ch16/src/pure/components.rs" anchor="card"}
```

```{.html include="ch16/templates/components/product_card.heex"}
```

A tag `<.product_card product={p}/>` makes a `ProductCard` whose `product` is `p`, rendered
in the viewer's language like any template, and checked when the crate compiles: a missing
field, a misspelt one, or one of the wrong type is a build error, not a blank space on the
page. (A field that's an `Option`, or has `#[prop(default)]`, may be left out.) The
catalogue's list becomes:

```{.html include="ch16/templates/product_list.heex"}
```

and the search results' list has the same card. (The `<.live_component>` below it is the next
section's.) A change to the card is now a change everywhere it's shown, which a test checks:

```{.rust include="ch16/tests/richer.rs" anchor="card"}
```

::: {.sidebar .rustaceans title="Why a struct per component?"}
In Phoenix, a function component is a function of its assigns. Here it's a struct, because a
struct's fields are checked by the compiler: a template can't pass a product where a price is
wanted, or forget a field. The struct can borrow (`&'a Stock`), so showing a component
copies nothing.
:::

## Stateful Components

A card shows what it's given, and that's all it does. Now suppose a customer wants to read
about a teapot without losing their place in the catalogue. A button beside each product
could open its description there. But then something must remember which are open, and hear
the clicks. The page could, with a set of open products and an event to change it, but that's
one more thing for the page to look after, and the search page would need the same again.

A *stateful* component looks after itself. It's a small live page within the page: a struct
with a template, which keeps its own fields from one event to the next.

```{.rust include="ch16/src/pages/quick_view.rs" anchor="component"}
```

1. What the page tells it, its *assigns*: here, the product. The page gives them in the tag
   you saw above, `<.live_component kind={QuickView} id={p.id} assigns={p.clone()}/>`.
2. When the product changes (someone buys one, say), the page renders again, and tells the
   component. `update` takes in the news, and leaves `open` alone.
3. A click changes only this one's `open`.

Its template says that its clicks are its own, with `phx-target={@myself}`. Without that,
they'd go to the page:

```{.html include="ch16/templates/quick_view.heex"}
```

A few rules keep this working:

- **The `id` says which is which.** There's a `QuickView` for each product, so each has its
  product's id. While the page shows a component with that id, wherever it moves in the list,
  it keeps its state. Once the page stops showing it, it's dropped.
- **It must be one element,** always there, which is why the description comes and goes
  inside a `<div>`.
- **It needs its own HTML ids,** if it has any: there are several on the page, and no two
  elements may share one.

The form that buys the product is the one on the product's own page (Chapter 6), and posts to
the same route, as the basket's cookie can only be set by a plain HTTP answer.

When you click "Quick look", the server renders that one component, and sends only what
changed in it. The page's own `render` doesn't run. The test opens one, and then has the list
around it grow:

```{.rust include="ch16/tests/richer.rs" anchor="quick"}
```

1. The first button on the page with this event, which is the first product's.

::: tip
**Which kind of component?** Use the first kind, a struct that only shows its fields, until you can't. Most pieces of page
have nothing to remember. A component needs a state when it has something that's nobody
else's business: whether it's open, what's half typed, which tab is showing.
:::

## Long Lists: Showing More

Pages of four, behind a link that swaps one for the next, suit a catalogue of a few dozen.
Shoppers scrolling through hundreds expect the list to *grow*: "Show more" adds the next few
below those they've seen. The catalogue now remembers how many the visitor has asked to see,
in its URL:

```{.rust include="ch16/src/pages/product_list.rs" anchor="params"}
```

1. `/products?shown=8`: the first eight. The link is a `<.patch>`, so with JavaScript the page
   that's already open asks for the new URL, and without it the browser loads it.

and reads that many:

```{.rust include="ch16/src/pages/product_list.rs" anchor="reload"}
```

1. The first `shown` products, as one list.
2. The next URL: a page more.

It reads the products again from the start each time, which is a `first_n_by` of a few
dozen rows: cheap. What reaches the browser is cheaper still. The list is *keyed* (`:key` on
the `<li>`), so when it grows from four products to eight, haplak-view compares the old list
with the new one and sends the four new entries in full, and the four the browser already has
as references to them; the browser adds the new ones below the others.
And because the page watches the products and what baskets hold of them (Chapter 6), a teapot
put in a basket anywhere redraws one line on every page showing that teapot, however many
products it shows.

```{.rust include="ch16/tests/richer.rs" anchor="more"}
```

## Streams for Long Lists

Showing more still costs the server something: the page keeps every product it shows, in its
struct, for as long as it's open. For a few hundred products that's nothing. For a list that
grows for ever, it would be. The shop's staff would like a page of orders to leave open on a
screen in the stockroom, each new one appearing at the top. By the end of a busy day, that's
thousands of orders, kept in memory for each screen, and compared with the last render each
time one more arrives.

LiveView's answer is a *stream*. The server sends each entry to the browser once, and then
forgets it. The browser keeps the list:

```{.rust include="ch16/src/pages/recent_orders.rs" anchor="page"}
```

1. A `Stream<Order>`, where another page would have a `Vec<Order>`.
2. Its name, and what tells one order from another. From these it makes each entry's HTML id:
   `orders-1`, `orders-2`.
3. A new order, put at the front. Only this one is sent.
4. The page may have missed some orders. It starts afresh.

The pages so far have a `refresh` (Chapter 4), which says only that something they watch has
changed. This one wants the new order itself, so it watches the database directly, and has
each event sent to its *mailbox*:\index{mailbox}

```{.rust include="ch16/src/pages/recent_orders.rs" anchor="follow"}
```

1. It watches first, and reads second. An order placed between the two arrives both ways,
   which does no harm: an entry the browser already has is replaced, not added again. Read
   first, and that order would be missed.

Anything in the app can send a page a letter through its mailbox, of any type, and each arrives
in `handle_info`, which opens it as the type it expects. (The plain HTTP render has no mailbox.)
Use it for what `refresh` can't say: which row changed, that a timer has gone off, or what
another page has to tell. Unlike refreshes, letters don't merge into one, so a watch that
sends rows can fall behind: when more than a thousand or so changes are waiting, or the node has
caught up all at once after being away, `Event::Lagged` arrives instead, that watch ends, and
the page must read again and watch afresh, as this one does.

In the template, `phx-update="stream"` tells the browser that the list is its to keep:

```{.html include="ch16/templates/recent_orders.heex"}
```

The container needs an `id`, and each entry takes the one that comes with it. (Leave either
out, and the crate doesn't compile.) The last section of this chapter is about `:animate`.

The page goes with the other admin pages, so a customer who asks for it is refused (Chapter
8). Its test places two orders, and looks for the second above the first:

```{.rust include="ch16/tests/richer.rs" anchor="recent"}
```

What the server has forgotten, it can't tell you. `self.orders` has no length, and can't be
searched or sorted: read the database for that. You can still change an entry (`push` it
again), take one away (`remove`), or empty the list (`clear`). If the browser shouldn't keep
them all either, `keep_first(500)` after `Stream::new` has it drop the oldest.

## Showing What Changed

The stock page has kept itself up to date since Chapter 8. But when a teapot sells while an
admin is looking at it, one number among many becomes another, and it's easily missed. One
word, `:highlight`, has the page point it out:

```{.html include="ch16/templates/stock.heex" from="  <li :for" to="    <span class="}
```

Each product's stock, and how many have been sold, are green for a moment when they change.

The row itself has another word, `:animate`, which is for movement. On an element with `:for`,
a new row opens, and one that goes folds away, so that the eye can follow what the list is
doing. The orders above have it too, and a new one slides open at the top as it's placed. So
do the lines of the basket. The two words can go together: a row with both is green as it
opens, and red as it folds.

A row needs its `:key`, which says *which* product it is, wherever it is in the list. Without
one, the browser could only compare the first row with the first and the second with the
second, so a product that moved to the top would look like a change to every row. Always key a
row by what names it, such as its `id`, and never by its place in the list. (A list that has
either word but no `:key` doesn't compile, unless its rows have an `id` of their own, as a
stream's do.)

haplak-view writes the row's HTML id from the key, so a product's row keeps its id as it moves.
The test gives the scarcest product enough stock to send it to the end of the list:

```{.rust include="ch16/tests/richer.rs" anchor="animate"}
```

The colours and speeds are CSS properties, for you to change in `app.css`, for the whole shop
or for one list:

```css
.products { --haplak-changed: rgb(90 120 170 / 30%); --haplak-highlight-time: 2s; }
```

haplak-view's README lists them all, and shows how to give rows an effect of your own.

If you'd rather have colour on everything that moves, or none at all, that's one line where
`lib.rs` makes its `Live`, whatever the templates say: `.highlight(Highlight::Always)` or
`.highlight(Highlight::Never)`. (`Highlight` is in `haplak::view`.)

## Summary

A component is a struct and a template, used with a dotted tag, and checked when the crate
compiles; the shop's product card now looks the same everywhere it's shown, because it's one
piece of code. The catalogue grows in place: its URL says how many products to show, it
reads that many, and the keyed list sends the browser only the new ones. A stateful component
has fields and events of its own, so each product's quick look opens and closes without the
page's help. And a stream is a list that the browser keeps and the server forgets, so the
staff's page of orders can grow all day. With `:highlight` and `:animate`, a page that updates
by itself shows what has just changed.

In the next chapter, the shop speaks French.
