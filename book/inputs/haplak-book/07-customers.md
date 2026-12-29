# Customers, Sign-Up and Sessions

So far every visitor to Kettle & Crumb is anonymous, and anyone can reach the staff's
pages. In this chapter customers get accounts: they register, log in on any node, and find
themselves logged in on every other. You'll add haplak-auth, which brings the pages and
the rules, and see what it does on your behalf: hashing passwords so that a stolen database
doesn't give them away, signing sessions so that any node can trust them, refusing forged
forms, slowing down anyone guessing passwords, and logging a customer out of every browser
at once. The next chapter uses it to close the staff's pages to everyone but admins.

## Adding haplak-auth

Users are a feature of the `haplak` crate. Turn it on in `Cargo.toml`:

```toml
haplak = { version = "0.5", default-features = false, features = ["auth"] }
```

The feature brings haplak-auth (and haplak-mail, which it uses to send password resets).
`haplak::App` then adds the users' tables to the shop's models and their messages to its
catalogue, opens the users when the node starts, and hands them to `router` as
`ctx.auth`. The shop keeps them in its state, and says where to find them:

```{.rust include="ch07/src/lib.rs" anchor="state"}
```

`HasAuth` is how haplak-auth's pages and routes reach the users inside whatever state an
application has.

The shop's pages now fall into two *live sessions*:\index{live session} groups of pages
that share a layout and a check that runs before any of them is shown:

```{.rust include="ch07/src/lib.rs" anchor="sessions"}
```

1. haplak-auth's public pages join the shop's own: `/login`, `/register`, and the pages for
   invitations and password resets.
2. Pages for logged-in customers only: `require_user` runs before each one mounts, and sends
   anyone else to `/login`. haplak-auth's account page is the first of them.

A link from one live session to another is an ordinary page load, so the check always runs
over HTTP too, not only over an already-open WebSocket.

The router puts it all together:

```{.rust include="ch07/src/lib.rs" anchor="router"}
```

3. `who` tells haplak-view who a session belongs to, for its error reports and rate limits.
4. The plain routes behind haplak-auth's forms: `POST /login`, `/register`, `/logout`, and
   the account page's.

### The Tables It Adds

haplak-auth's tables are in the shop's database now, beside its own, and they keep to the same
rule (Chapter 6): every field holds one value, and a list is a table.\index{first normal form}
A user is a row: an id, a username, a hash of their password, and a few more. Some users will
also log in with a code from their phone (Chapter 21). That's a row of another table, which
names its user, and its ten recovery codes are ten rows of a third, which name it. Using a
recovery code deletes its row, and turning the whole thing off deletes those that are left, by
a cascade, as deleting a basket deletes its lines.

An email waiting to be sent (Chapter 9) is two rows: one says where it stands, and the other
what it says. Once it has gone, the second is deleted, and with it the customer's address.

You needn't take that on trust. The database knows the shape of every field, so a test can
check them all, the shop's own included:

```{.rust include="ch07/tests/tables.rs" anchor="tables"}
```

1. Every table: the shop's, those of the features it turned on, and haplak's own.

If you later add a list to a row, this test names the field.

## Registering and Logging In

The layout shows who's logged in, and the links to log in or out:

```{.rust include="ch07/src/lib.rs" anchor="layout"}
```

1. `current` reads this node's copy of the session's user, so it's quick enough for a
   layout, and it says `None` for a session that has been ended (more on that below);
   `name` is what to call them (the name they registered with, as typed).

```{.html include="ch07/templates/layout.heex"}
```

Logging out is a form, not a link: it changes something, so it's a POST, with a token
against forgery, like every other change.

haplak-auth's pages are live forms like Chapter 5's: they check as you type ("Choose a
password of 8 to 128 characters"). But registering and logging in set the session cookie,
which a live page can't, so once a form is right the page has the browser post it to a
plain route, as the basket's button does. (It puts `phx-trigger-action` on the form, and
LiveView's client then submits the form the ordinary way.) The route checks the form again,
and writes. Registering is a transaction
that inserts the user, so two people choosing the same name on two nodes at the same moment
can't both have it: the second is told it's taken, as the second admin choosing a product
code was. Usernames are kept in lower case, so `Ann` and `ann` are one name.

Run the shop on three nodes, register on node 0, and log in on node 2 straight away.

## Password Hashing with argon2id

The users' table never holds a password. It holds an *argon2id* hash\index{argon2id} of it:
a one-way function, deliberately slow and memory-hungry, so that someone who steals a copy
of the database must spend real effort on every guess at every password. Checking a
password at login hashes what was typed and compares. Hashing takes a noticeable fraction
of a second, so haplak-auth does it on Tokio's blocking pool, where it doesn't hold up the
pages being served on the same node.

Remember that every node holds the whole database, so every node holds every hash: one more
reason the next chapters keep the cluster's machines, and its backups, as safe as each
other.

## Sessions That Work on Every Node

A session is a cookie,\index{session} signed with the cluster's secret. It holds who is
logged in (their user id: a number the database gave them as they registered, not their
username, so a username can change without logging anyone out), when that user registered,
and the database slot their login was read at. Any node with the secret can
check the signature, so any node accepts it, and nobody can forge or alter one. There's no
session table to share between nodes, and no session server: the cookie is the session. It
lasts two weeks, and is sent only to the shop (`HttpOnly`, and `SameSite=Strict`, so
another site's page can't make the browser send it).

The time they registered is there because a user id means something only in the database
that gave it out. Delete that database while developing, or restore an older backup, and
the numbers are given out again: without the time, the cookie of the old user 2 would log
its holder in as the new one. With it, the cookie is refused, and they log in again.

The slot answers a question Chapter 4 raised. Ann registers on node 0, and her next page
comes from node 2, which may not have applied her registration yet. A session carries the
slot it has seen, and a node asked about its user first catches up to that slot
(`Freshness::AtLeast`). So she's never told she doesn't exist.

```{.rust include="ch07/tests/accounts.rs" anchor="nodes"}
```

::: {.note title="A basket and a login, in one session"}
Chapter 6's basket lives in the same session cookie. Logging in writes a new cookie, and a
new cookie written with `put` would hold the user and nothing else: the visitor would lose
their basket the moment they logged in. So haplak-auth writes its cookie with
`put_keeping`, which keeps the session's other values and replaces only its own, as the
basket route does. A visitor who fills a basket and then logs in still has it:

```{.rust include="ch07/tests/accounts.rs" anchor="basket"}
```

Logging out clears the whole session, basket included.
:::

## CSRF Tokens and Origin Checks

A *cross-site request forgery*\index{CSRF} is a page on another site that makes a visitor's
browser post a form to yours, with their cookies. Two defences stop it here:

- **The session cookie's `SameSite=Strict`,** which stops the browser sending it with a
  request that starts on another site. A forged form arrives without the customer's session,
  so it can't act on their basket, their orders or their account.
- **Tokens.** Every page carries a token, signed with the cluster's secret, and every
  `<.form>` posts it back (`_csrf_token`). The routes refuse a form without a recent one, as
  you saw in Chapter 6. The token shows that somebody was given one of the shop's pages
  lately, not who: it isn't tied to a visitor, so another site could fetch a page for itself
  and copy the token. It stops careless forgeries, and the cookie stops the rest.

Live pages get a third: the WebSocket must come from a page on the same host (its `Origin`
header), and carry a page's token, or haplak-view refuses it.

## Locking Out Password Guessers, and Rate Limits

Someone trying passwords for `ann` meets three limits:

- **A lockout.** After five failed logins from one network, that network is locked out of
  logging in for an hour. Logging in forgives the failures against that account only, so
  nobody can go on guessing at Ann's password by logging in to an account of their own in
  between.
- **A slower pace for strangers.** Someone with many networks to guess from gets twenty
  failures in an hour. After that, a node looks at one login to Ann's account a minute from
  networks that haven't logged in to it before. Ann isn't held up on a network she's used.
- **Rate limits.** Logging in is limited to ten attempts a minute from a network,
  registering to five an hour, and the emails haplak-auth sends (for resets) to a couple an
  hour.

Every figure is in haplak-auth's `AuthConfig`, which the next chapter sets.

::: warning
**Some state is per node.** Lockouts and rate limits are counted in each node's memory,
not agreed by the cluster: agreeing them would cost a write for every attempt. So a cluster
of three allows three times the attempts, and a node that restarts forgets its counts.
They slow guessing down a great deal, but they're not a wall. (The sign-up budget, in the
next chapter, is the exception: it's in the database.)
:::

## The Account Page: New Passwords and Logging Out Everywhere

haplak-auth's account page, at `/account`, lets a customer change their username, their
password, and log out everywhere. Nothing refers to a user by their username (sessions,
links, logs and other rows all hold the id), so a new username changes nothing else: their
sessions go on, and the old name is free for someone else. Each user's row holds a *session generation*, a number every session
carries. Logging out everywhere adds one to it, in a transaction like any other, so every
node learns of it, and every session carrying the old number is refused from then on, on
every node, without anyone having to find those sessions. Changing the password does the
same, except for the session that changed it, which gets a new cookie.

Pages that are already open don't escape it. The check runs as a page mounts, so each node
also watches the users, as the catalogue watches its products (Chapter 4), and when someone's
sessions end it closes the pages they have open there. A closed page connects again within a
second or two, as any page does that has lost its node, so the check runs again, and sends it
to log in. A page in a tab nobody is looking at does nothing more meanwhile, and goes there
when it's next shown.

::: note
"Log out", unlike "Log out everywhere", only forgets the session in that one browser: nothing
is written, so no node hears of it. Other tabs already open in that browser stay as they are
until they next load a page.
:::

The account page is for logged-in customers only, and a wrong password is turned away:

```{.rust include="ch07/tests/accounts.rs" anchor="account"}
```

## Summary

haplak-auth gave the shop registering, logging in, and an account page, as live forms over
plain routes, and tables of its own, in first normal form as the shop's are. Passwords are
stored only as argon2id hashes. A session is a signed cookie that every node accepts, carrying
the slot its login was read at, so a new customer is found on every node at once; logging in
keeps the basket in the same session. Forms carry tokens against forgery, logins and sign-ups
are rate-limited (per node), and a customer can end every session they have with one
transaction.

In the next chapter, some users become admins, and the staff's pages become theirs alone.
