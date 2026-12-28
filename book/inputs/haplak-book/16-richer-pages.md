# Richer Pages

Kettle & Crumb's pages have grown one at a time, and it shows: the catalogue, the search
results and (soon) other lists each write out a product's picture, name, price and stock for
themselves, and a fix to one is a fix to one. Its catalogue shows products in pages of four,
behind a "More" link that replaces one page with the next. In this chapter you'll pull the
repeated markup into a *component*, and let the catalogue grow in place as the customer asks
for more. You'll also see what LiveView offers beyond that (components with their own state,
and *streams* for long lists) and how far haplak-view has got with them.

## Components: Pieces of Page

A component is a template of its own, with the fields it needs, used inside other templates
with a tag that starts with a dot. You've been using haplak-view's since Chapter 2:
`<.navigate>`, `<.input>`, `<.flash_group>`. The shop's own is a product as lists show it:

```{.rust include="ch16/src/pure/components.rs" anchor="card"}
```

```{.html include="ch16/templates/components/product_card.heex"}
```

A tag `<.product_card product={p}/>` becomes `ProductCard { product: p }`, rendered with the
viewer's language like any template, and checked when the crate compiles: a missing field, a
misspelt one, or one of the wrong type is a build error, not a blank space on the page. The
catalogue's list becomes:

```{.html include="ch16/templates/product_list.heex"}
```

and the search results' list is the same `<li>`, with the same card. A change to the card is
now a change everywhere it's shown, which a test checks:

```{.rust include="ch16/tests/richer.rs" anchor="card"}
```

::: {.sidebar .rustaceans title="Why a struct per component?"}
In Phoenix, a function component is a function of its assigns. Here it's a struct, because a
struct's fields are checked by the compiler: a template can't pass a product where a price is
wanted, or forget a field. The struct can borrow (`&'a Stock`), so showing a component
copies nothing.
:::

## Stateful Components

A *stateful* component (Phoenix's LiveComponent) is more than a piece of markup: it keeps state
of its own between events, handles its own events (sent to it with `phx-target`), and is
rendered and sent to the browser separately from the page around it, so a change inside it
sends only that component. A "quick view" of a product, opened from the catalogue without
leaving it, is the classic use.

::: {.note title="Draft"}
haplak-view doesn't have stateful components yet: its components are the stateless kind above.
They need the protocol's component diffs (the `"c"` part of a diff), events routed to a
component, and components' own lifecycles. This section will build a quick view with one when
they exist. Until then, a page keeps such state in its own struct, and handles the events
itself.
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
struct, for as long as it's open. For a few hundred products that's nothing. For a feed that
grows for ever (a log of every order, say), it would be. LiveView's answer is *streams*: the
server sends each entry to the browser once, and then forgets it; the browser keeps the list.

::: {.note title="Draft"}
haplak-view doesn't have streams yet (`phx-update="stream"`, and the diffs that insert into,
delete from and reset a stream). With them, the catalogue could show thousands of products,
and a page of recent orders could grow all day, at no cost to the server beyond the entries it
sends. This section will show them when they exist.
:::

## Summary

A component is a struct and a template, used with a dotted tag, and checked when the crate
compiles; the shop's product card now looks the same everywhere it's shown, because it's one
piece of code. The catalogue grows in place: its URL says how many products to show, it
reads that many, and the keyed list sends the browser only the new ones. Stateful components
and streams, which LiveView has for richer pages and endless lists, aren't in haplak-view yet.

In the next chapter, the shop speaks French.
