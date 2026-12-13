# Coming from Rails, Django or Phoenix

If you know one of these frameworks, most of Haplak will feel familiar, and a few parts won't
at all. This appendix maps what you know onto Haplak, then says where the differences run
deep.

## The Familiar Parts

| You know | Rails | Django | Phoenix | Haplak |
|---|---|---|---|---|
| A new project | `rails new` | `django-admin startproject` | `mix phx.new` | `haplak new` (Chapter 2) |
| The dev server | `bin/rails server` | `manage.py runserver` | `mix phx.server` | `./run.sh`, three nodes (Chapters 2, 4) |
| Routes | `config/routes.rb` | `urls.py` | `router.ex` | `haplak::routes!` and the router (Chapter 2) |
| Pages | controllers and views | views and templates | LiveViews | `LiveView` structs (Chapter 2) |
| Templates | ERB | Django templates | HEEx | `.heex`, checked when the crate builds (Chapter 2) |
| Components | partials, ViewComponent | `{% include %}`, inclusion tags | function components | `<.name>` components, as structs (Chapter 16) |
| Forms and validation | form helpers, model validations | `forms.Form` | changesets | `FormData` and the form's checks, live (Chapter 5) |
| Models | Active Record | the ORM | Ecto schemas | `#[haplak::model]` structs (Chapter 3) |
| Queries | `where`, scopes | querysets | `Ecto.Query` | `get`, `range` and `range_by` on keys and indexes (Chapters 3, 11) |
| Associations | `belongs_to`, `has_many` | `ForeignKey` | `belongs_to`, `has_many` | a `Ref<M>` field, checked by the database, followed with `tx.follow`; `tx.belonging_to::<B>(&row)` for the other direction (Chapters 6, 8, 9, 13) |
| Ids | `id` column | `AutoField` | `id` column (`:id`) | `#[primary_key(serial)]` and `tx.insert_serial` (Chapters 3, 9) |
| Transactions | `transaction do` | `atomic()` | `Repo.transaction` | `db.write(\|tx\| ..)` (Chapter 3) |
| Migrations | `db/migrate` | `migrations/` | `priv/repo/migrations` | a new model version and `migrate_from` (Chapter 14) |
| Seeds | `db/seeds.rb` | fixtures | `seeds.exs` | the router fills an empty catalogue (Chapter 3) |
| Users and logging in | Devise, `has_secure_password` | `django.contrib.auth` | `phx.gen.auth` | haplak-auth (Chapters 7, 8, 13) |
| Two-factor login | `devise-two-factor`, `rotp` | `django-otp`, `django-two-factor-auth` | `nimble_totp` | haplak's `auth-totp` feature, and `admins_need_2fa` (Chapter 21) |
| Background jobs | Active Job, Sidekiq | Celery | Oban | a thread on each node, with rules for which node acts (Chapter 10) |
| Email | Action Mailer | `send_mail` | Swoosh | haplak-mail's outbox (Chapter 9) |
| Real time | Action Cable, Turbo | Channels | LiveView, PubSub | live pages and watches (Chapter 4) |
| Files | Active Storage | `FileField` | uploads | blobs (Chapter 12) |
| Translations | `I18n`, YAML | gettext | Gettext | Fluent catalogues (Chapter 17) |
| Assets | Propshaft | `staticfiles` | esbuild, `priv/static` | `assets/`, embedded and fingerprinted (Chapter 2) |
| Settings and secrets | credentials, `ENV` | `settings.py` | `config/runtime.exs` | a JSON config, flags, app settings (Chapter 19) |
| Tests | Minitest, RSpec | `TestCase` | ExUnit, `LiveViewTest` | `cargo test`, `haplak::testing` (Chapter 18) |
| Health check | `/up` | | | `/up` (Chapter 22) |
| Deployment | Kamal, Capistrano | | releases | `haplak deploy init`, `haplak package`, `deploy.sh` (Chapter 20) |

Haplak has no generators yet (`rails generate`, `mix phx.gen`): Chapter 2's creator writes
a new app, and you write the rest.

## Where Haplak Differs

### There's no database server

The database is inside the app, and every node holds a full copy (Chapter 3). There's no
connection pool, no SQL, and no N+1 queries, since reading a row is a lookup in memory or on
local disk. But there's also no ad hoc query language: you read by primary key, by a secondary
key you declared (an index), or by scanning a range of either, and anything else you compute
in Rust (Chapter 11). For reports and analysis, export to PostgreSQL (Chapter 15, Appendix D)
and use SQL there.

A table's `id` column (MariaDB's `AUTO_INCREMENT`, PostgreSQL's `SERIAL` or identity column) is
`#[primary_key(serial)]`, and `tx.insert_serial(|id| ..)` inserts a row with the next one
(Chapter 3). Unlike theirs, the number is taken in the inserting transaction, so a refused
insert leaves no gap; in return, two inserts into one table at once take turns (Chapter 9).

### A transaction is a function, run on a snapshot

In Rails, `transaction do` holds locks while your code runs. In Haplak, the closure runs
against a snapshot without locking anything; its reads and writes go into the log; and every
node checks the reads are still true before applying the writes (Chapter 23). If another
transaction got there first, yours runs again. So the closure must be a pure function of what
it reads: no emails, no payments, no clock (Chapters 3 and 9). Do those outside, before or
after.

### Writes cost a round trip to the other nodes

Every committed write waits for a majority of nodes to agree (Chapter 4). On three nodes in
one region that's a few milliseconds; across continents, far more. Reads cost nothing extra.
Design pages that write once per action, not once per keystroke.

### Background work runs everywhere

There's no separate job queue or worker. Every node runs the shop's background thread, and
pure rules decide which node acts on what (an idle basket is its own node's to empty, and
anyone's after a grace period), with each action a transaction that checks again, so doing
anything twice is harmless (Chapter 10).

### No uniqueness by luck

Uniqueness comes from a key: a primary key, or a unique index
(`#[index(unique)]`), checked by every node as it applies each change. A username is
a user's primary key, so two nodes can't both register "ann" (Chapter 7); an email address is
unique through a unique index on it, stored in lower case (Chapter 13). In a transaction, "is it taken?" and "take it" are one
step, checked again when the change is applied, so there's no gap between them for another
node to fill.

### Links between tables are typed, and checked

A field that names another table's row is a `Ref<Product>` or a `Ref<User>`, not a bare id
(Chapter 6). It's stored as the key, but the compiler knows which table it names, so
following it can't reach the wrong table: something no `belongs_to` or `ForeignKey` stops
before the code runs. And it's checked by default: every node refuses a transaction that
would leave it naming a row that's gone, wherever it is in the row, even in a list of
structs. So `tx.follow(&line.product)` gives the product, not an `Option`. In Rails, Django
and Ecto the model's association and the database's constraint are two things, and the
constraint is a migration you have to remember to write.

There's no `has_many` to declare either: `tx.belonging_to::<Basket>(&product)` finds the rows
naming a row, through the one field that links them, found from the types (or `all_by`, on
the field you mean, when there are two).

Removing a row a `Ref` names is refused (`RESTRICT`), and an `Option<Ref>` at the top of a
row is set to `None` instead (`SET NULL`). There's no `CASCADE`: code that removes a row
removes the rows that depend on it, in the same transaction. A reference that should
outlive its row is an `Id<M>`, which nothing checks: following it gives an `Option`.

### Coming from Phoenix in particular

haplak-view speaks LiveView's own protocol to LiveView's own JavaScript (Chapter 23), so
`mount`, `handle_event`, `handle_info`, `handle_params`, `push_patch`, `live_session`,
`on_mount` and flash all mean what you expect. The differences: assigns are a struct's
fields, checked by the compiler; templates are compiled into the binary; and PubSub is
replaced by database watches, which reach every page on every node because every node applies
every change (Chapter 4). Stateful components (LiveComponents) and streams aren't there yet
(Chapter 16).
