# Speaking the Customer's Language

Since Chapter 2, every word Kettle & Crumb shows has come from its message catalogue, never
from a template or the code. That pays off now: in this chapter the shop learns French, and
American English. You'll translate the catalogue, let customers choose their language (or
have it chosen from their browser's), and see prices, numbers and dates take each language's
own form without any code of yours. Emails go out in the language the customer shopped in,
and forms read numbers the way the customer types them.

## Message Catalogues with Fluent

Each language's messages live in `locales/<language>/app.ftl`, written in *Fluent*,
Mozilla's format for messages that vary with their arguments. French joins British English
as `locales/fr/app.ftl`, with every message the English file has; `haplak::catalogue!()`
refuses to build the crate if one is missing from either, or if a translation uses an
argument the code doesn't give.

Most messages translate line for line. Fluent earns its keep where languages differ in
grammar. Here are the brewing guide's messages in French:

```{.ini include="ch17/locales/fr/app.ftl" anchor="brewing"}
```

and the stock, whose plural rules are French ones (French counts zero and one as singular;
Fluent asks the language which form a number takes, so the translator writes the forms and
never the rule):

```{.ini include="ch17/locales/fr/app.ftl" anchor="stock"}
```

The pages from haplak-auth (logging in, registering, the account page) speak French too:
haplak-auth now has a French catalogue of its own, beside its British English one.

::: note
Translating the shop's *messages* doesn't translate its *content*. Product names and
descriptions are data, typed by the shop's staff, and they stay as typed. A shop selling in
several languages gives its products a name and description per language: a model change
(Chapter 14), not a catalogue.
:::

## A Regional Variant: American English

Kettle & Crumb is a British shop, and it says "basket". An American understands it, but
would say "cart". American English isn't a translation: nearly every message is the same, and
only a handful differ. So `locales/en-US/app.ftl` holds only those:

```{.ini include="ch17/locales/en-US/app.ftl" anchor="cart"}
```

A locale with a region (`en-US`, `fr-CA`) is a *regional variant*.\index{regional variant}
When another locale of its language (here `en-GB`) has every message, the variant may leave
messages out, and borrows them from that one. `haplak::catalogue!()` still refuses a message
only the variant has (a misspelt key, most likely), and a gap in `fr`, which has no complete
French to borrow from.

Borrowing covers haplak-auth's pages and haplak-view's messages too: neither has an `en-US`
catalogue, so an American sees them in British English. Only the words change, not the shop:
prices are still in pounds (`£24.00`), since that's what it charges. ICU4X writes times the
American way, though, so an order placed just after midnight on 28 November says
`Nov 28, 2026, 12:30:05 AM`, not `28 Nov 2026, 00:30:05`.

The code doesn't change either. The models are still `Basket` and `BasketLine`, and the page
is still `/basket`: names in code are for the people who write it, words on the page for the
people who read it, and only the catalogue needs to know they differ.

```{.rust include="ch17/tests/languages.rs" anchor="american"}
```

## Choosing the Locale

Each request is rendered in a *locale*, chosen in this order:

1. the one the visitor chose, kept in their session;
2. else the best match for the languages their browser asks for (its `Accept-Language`), so a
   French browser gets French without asking (`fr-CA` and `fr-BE` match `fr`), an American one
   gets American English, and an Australian one (`en-AU`) gets the default;
3. else the shop's default, British English.

A shop offers the languages its own messages are written in. (haplak-view itself has Arabic
and French messages, for its error pages and the like, but it doesn't make the shop speak
Arabic: `haplak::App` offers only the languages in the app's own catalogue.)

Choosing is a small form in the layout, listing them, each in its own language:

```{.html include="ch17/templates/layout.heex"}
```

```{.ini include="ch17/locales/en-GB/app.ftl" anchor="languages"}
```

It posts to a plain route, which keeps the choice in the session, as the basket and the login
are kept:

```{.rust include="ch17/src/web.rs" anchor="language"}
```

1. A forged form, or a language the shop doesn't speak: ignored.
2. The choice, added to the session, which keeps the visitor's basket and login.

The route sends the visitor back to the page they were on, if it was one of the shop's.

```{.rust include="ch17/tests/languages.rs" anchor="choose"}
```

## Prices, Dates and Numbers with ICU4X

Look at the teapot's page in French: its price is `24,00 £`, not `£24.00`. Nobody wrote
that: a `Money` value is formatted for the page's locale by ICU4X, the Unicode consortium's
library of every language's conventions, when the template shows it. The same goes for every
number given to a message (`{ $count }` is `1 234` in French and `1,234` in English) and every
date (an order's "placed" time).

It works the other way too. The product form reads a price "as typed, in the viewer's
locale", since it reads its fields in the page's own language (`ctx.lang()`, Chapter 5). So
a French admin types `24,50`, and the shop reads £24.50, with nothing more to write.

## Time Zones

An order's "placed" time is shown in the viewer's time zone, not the server's. haplak-view's
small script sends the browser's zone when the page connects, and keeps it in a cookie for
later pages' first render; a time in a message or a template is then shown in that zone. A
customer in Paris sees their order placed at 15:04; the same order on an admin's screen in
London says 14:04. Nothing in the shop's code mentions zones.

The daily report (Chapter 10) is sent at seven, UTC: background work has no viewer, so it
uses the default locale and UTC. A shop whose staff are elsewhere would keep their zone in a
setting.

## Emails in the Reader's Language

The checkout page has rendered its confirmation in the visitor's language since Chapter 9
(`ctx.lang()`), so a customer who shops in French gets their confirmation in French: the
subject, the greeting, every line, and the prices in French form:

```{.rust include="ch17/tests/languages.rs" anchor="mail"}
```

haplak-auth's emails (confirming an address, resetting a password) do the same: each is
written in the language of the page that asked for it.

## Right-to-Left Pages

Arabic, Hebrew, Persian and Urdu are written right to left, and a page in one of them must be
laid out as a mirror image: the menu on the right, text aligned right, arrows pointing the
other way. haplak-view handles the parts it can: `Lang::dir` says `rtl` for those languages,
and the root layout puts it on the page (`<html lang="ar" dir="rtl">`), so the browser lays
the page out right to left. The shop's stylesheet has used *logical* properties since
Chapter 2 (`margin-inline-start`, `border-block-end`, `text-align: start`), which mean the
right thing in either direction. Fluent isolates each argument's direction, so an English
product name inside an Arabic sentence doesn't scramble it.

::: {.note title="Draft"}
The shop isn't translated into a right-to-left language: that wants a translator, not a
programmer. This section will show the shop in Arabic once it is.
:::

## Summary

Every word the shop shows comes from its catalogue, so speaking French was a matter of
translating one file (and haplak-auth gained French for its pages), and American English, a
regional variant, needed only the messages that differ, borrowing the rest. The locale comes
from the visitor's choice, kept in their session, else their browser's languages, else the
default. Prices, numbers and dates take each locale's form, and forms read them back in it;
times are shown in the viewer's zone; emails go out in the language the customer shopped in.
Right-to-left languages get `dir="rtl"`, and a stylesheet in logical properties follows.

In the next chapter, you'll test the whole shop: pure code, live pages, clusters, and a script
that drives a real cluster as its customers would.
