# The Web for Rustaceans

This appendix is for readers at home in Rust but new to web applications. It explains the
parts of the web the book relies on, briefly, and where each first matters. MDN Web Docs
(developer.mozilla.org) covers every one in depth.

## HTTP: Requests and Responses

A browser asks for a page with an HTTP *request*: a *method* (`GET` to read, `POST` to send a
form), a *path* (`/products?shown=8`; after the `?` is the *query*), *headers* (`Host`,
`Cookie`, `Accept-Language`) and, for a `POST`, a *body*. The server sends back a
*response*: a *status code*, headers and a body. The codes the shop uses:

| Code | Means | The shop sends it |
|---|---|---|
| 200 | here it is | for every page that exists |
| 303, 308 | look over there (the `Location` header) | after a form is posted; from HTTP to HTTPS (Chapter 20) |
| 403 | you may not | to a customer on an admin page (Chapter 8) |
| 404 | there's no such page | for a missing product |
| 429 | too many requests, slow down | from the rate limits (Chapters 7 and 15) |
| 500 | the server failed | when a page panics (Chapter 22) |
| 503 | not now | from `/up`, while a node isn't serving (Chapter 22) |

HTTP is *stateless*: each request stands alone, and the server remembers nothing between
them unless the browser carries something back. That's what cookies are for.

## Cookies and Sessions

A *cookie* is a small value the server asks the browser to keep (`Set-Cookie`), which the
browser then sends with every request to that site (`Cookie`). The shop keeps its *session*
in one: who's logged in, the basket's id, the chosen language (Chapters 6, 7 and 17).

The session isn't stored on the server: the cookie holds it, *signed* with the app's secret
(Chapter 19), so a visitor can read it but not change it, and any node can check it. Its
attributes keep it safe: `HttpOnly` (the page's scripts can't read it), `SameSite=Strict`
(other sites' pages can't make the browser send it), and over HTTPS, `Secure` (never sent
unencrypted, Chapter 20).

## Forms, and the Forgery They Invite

A form `POST`s its fields to the server. After handling one, a server should *redirect*
(303) to a page, so that reloading doesn't post the form again: *POST, redirect, GET*
(Chapter 6). A live form needn't: it's sent over the page's WebSocket, and nothing is
reloaded (Chapter 5).

Another site's page could contain a form that posts to the shop, and if nothing stopped it, a
logged-in customer's browser would send their cookie with it. That's *cross-site request
forgery* (CSRF). The main defence is the cookie's `SameSite=Strict`: the browser leaves it out
of a request that starts on another site, so a forged form can't act as the customer. The
second is a *token*: each of the shop's pages has a value signed by the server, every form
posts it back, and the shop refuses a form without a recent one (Chapter 6). It isn't tied to
a visitor, so another site could copy one from a page it fetched, which is why it's the second
defence and not the first (Chapter 7).

## WebSockets and Live Pages

A *WebSocket* is a connection the page opens back to the server, which stays open, and over
which either side can send messages at any time. Live pages use one: the server can push a
change (stock falling, Chapter 4) without the browser asking.

A *single-page application* (React, say) runs the application in the browser: it fetches
data from an API, and draws the page itself. *LiveView*, which haplak-view follows, keeps the
application on the server: the server renders the page, the browser sends events (a click,
a keystroke in a form), and the server sends back only the parts of the page that changed
(Chapter 23 shows how). So there's no API to design and no state to keep in step between
browser and server, and every check runs on the server, where a visitor can't skip it. The
price is a round trip to the server for each event, which is why Chapter 20 cares where the
nodes are.

Two more of LiveView's words come up in Chapter 16. A *stateful component* is a part of a live
page with a memory and events of its own, on the server, like the page around it. A *stream*
is a list whose entries the server sends and then forgets, leaving the browser to keep them.
(It has nothing to do with streaming video, or with a connection's stream of bytes.)

## HTTPS and Certificates

*HTTPS* is HTTP inside *TLS*, which encrypts the connection and proves to the browser that
it's talking to the real site. The proof is a *certificate*: the site's public key and name,
signed by a *certificate authority* the browser trusts. Let's Encrypt is a free one, which
checks you control the domain before signing, and signs certificates that last 90 days, so
renewing must be automatic (Chapter 20).

`Strict-Transport-Security` tells a browser to use HTTPS for the site from then on, whatever
a link says (Chapter 21).

## DNS

The *Domain Name System* turns names (`kettle-and-crumb.example`) into addresses. It's a tree:
the servers for `.example` say which servers answer for `kettle-and-crumb.example` (a
*delegation*, with *NS* records), and those give the addresses (*A* records for IPv4, *AAAA*
for IPv6). Answers carry a lifetime (*TTL*), for which resolvers may keep them. A Haplak
cluster can answer for its own domain, so the answers follow which nodes are up (Chapter 20).

## The Browser's Security Model

A browser keeps sites apart by *origin*: the scheme, name and port (`https://shop.example`).
A page's scripts can read only their own origin's pages and data. Sites can tighten that
further with headers: a *Content Security Policy* says where a page may load scripts, styles
and pictures from, which stops a script someone managed to inject from running; others stop
a page being shown in another site's frame, or the browser guessing a file's type
(Chapter 21).

Two more defences the shop relies on are older than any of those: *escaping* everything shown
on a page, so a product named `<script>` is text, not code (Chapter 2's templates do it for
you); and hashing passwords with a slow function, so a stolen database doesn't give away
customers' passwords (Chapter 7).

## Where Each First Matters

| The web | First matters in |
|------------------------------------------|----------------------------------------|
| Requests, responses, status codes | Chapter 2 |
| WebSockets, live pages | Chapter 2, Chapter 4 |
| Live forms | Chapter 5 |
| Plain forms, POST-redirect-GET, CSRF tokens | Chapter 6 |
| Cookies, sessions | Chapter 6 (the basket), Chapter 7 (logging in) |
| Password hashing, rate limits | Chapter 7 |
| Languages (`Accept-Language`) | Chapter 17 |
| Secrets | Chapter 19 |
| HTTPS, certificates, DNS | Chapter 20 |
| Security headers, the CSP | Chapter 21 |
