# Coming from Rails, Django or Phoenix

If you know one of these frameworks, most of Haplak will feel familiar, and a few parts won't
at all. This appendix maps what you know onto Haplak, then says where the differences run
deep.

## The Familiar Parts

| You know | Rails | Django | Phoenix | Haplak |
|------------------|------------------|--------------------|-------------------|-------------------------|
| A new project | `rails new` | `django-admin startproject` | `mix phx.new` | `haplak new` (Chapter 2) |
| The dev server | `bin/rails server` | `manage.py runserver` | `mix phx.server` | `./run.sh`, three nodes (Chapters 2, 4) |
| Routes | `config/routes.rb` | `urls.py` | `router.ex` | `haplak::routes!` and the router (Chapter 2) |
| Pages | controllers and views | views and templates | LiveViews | `LiveView` structs (Chapter 2) |
| Templates | ERB | Django templates | HEEx | `.heex`, checked when the crate builds (Chapter 2) |
| Components | partials, View&shy;Component | `{% include %}`, inclusion tags | function components, LiveComponents | `<.name>` components, as structs, and `LiveComponent`s (Chapter 16) |
| Forms and validation | form helpers, model validations | `forms.Form` | changesets | `FormData` and the form's checks, live (Chapter 5) |
| Models | Active Record | the ORM | Ecto schemas | `#[haplak::model]` structs (Chapter 3) |
| Queries | `where`, scopes | querysets | `Ecto.Query` | `get`, `range` and `range_by` on keys and indexes (Chapters 3, 11) |
| The newest, `LIMIT`, counts | `order(..).limit(20)`, `count` | `order_by(..)[:20]`, `count()` | `limit`, `Repo.aggregate` | `last_n_by`, `first_n_by`, `count`, `count_by` (Chapter 11) |
| Totals and averages (`SUM`, `GROUP BY`) | `sum`, `group(..).sum` | `aggregate(Sum(..))`, `annotate` | `Repo.aggregate`, `group_by` | `#[sum]` and `#[sum(by = index)]` on a field, read with `sum`, `sum_by` and `sum_each`; an average is a sum over `count_by` (Chapter 11), and `GROUP BY` in `query!` reads the same totals (Appendix G) |
| The smallest and largest (`MIN`, `MAX`) | `minimum`, `maximum` | `aggregate(Min(..))` | `Repo.aggregate(.., :min)` | `min_by`, `max_by` on an index, or `first_by`, `last_by` for the row (Chapter 11); `MIN` and `MAX` in `query!` (Appendix G) |
| The next page, by key | a gem (`pagy`) | REST framework's cursor pagination | a library (`paginator`) | `after` and `before` on an index (Chapter 11) |
| Indexes over several columns, partial ones | `add_index` | `Meta.indexes` | `create index` | `index(fields(a, b))`, `index(name = "..", by = function)` on the model (Chapter 11) |
| Deleting what belongs to a row | `dependent: :destroy` | `on_delete=CASCADE` | `on_delete: :delete_all` | `#[reference(on_delete = "cascade")]` (Chapters 6, 13) |
| A row with worked-out columns (a view) | a SQL view, a gem (`scenic`) | `annotate` | `select_merge` | a `db_view` struct, read by key, by index or in a query, and watched (Chapter 6) |
| A rule about the data (`CHECK`) | a check constraint | `Meta` constraints | a check constraint | `#[at_least(..)]` or `#[at_most(..)]`, which can compare a field with a total of another table's rows (Chapter 6) |
| Looking at the data | `rails console`, `dbconsole` | `manage.py shell`, the admin | `iex -S mix` | `shop console`, and the data pages for admins (Chapters 3, 22) |
| Associations | `belongs_to`, `has_many` | `ForeignKey` | `belongs_to`, `has_many` | a `Ref<M>` field, checked by the database, followed with `tx.follow`; `tx.belonging_to::<B>(&row)` for the other direction (Chapters 6, 8, 9, 13) |
| Ids | `id` column | `AutoField` | `id` column (`:id`) | an `id` field you write, `#[primary_key(serial)]`, and `tx.insert_serial` (Chapter 3) |
| Transactions | `transaction do` | `atomic()` | `Repo.transaction` | `db.write(..)` (Chapter 3) |
| Migrations | `db/migrate` | `migrations/` | `priv/repo/migrations` | a new model version and `migrate_from` (Chapter 14) |
| Seeds | `db/seeds.rb` | fixtures | `seeds.exs` | `App::on_start` work that fills an empty catalogue (Chapter 3) |
| Users and logging in | Devise, `has_secure_password` | `django.contrib.auth` | `phx.gen.auth` | haplak-auth (Chapters 7, 8, 13) |
| Two-factor login | `devise-two-factor`, `rotp` | `django-otp`, `django-two-factor-auth` | `nimble_totp` | haplak's `auth-totp` feature, and `admins_need_2fa` (Chapter 21) |
| Background jobs | Active Job, Sidekiq | Celery | Oban | a row with a `#[deadline]`, handed to a function when its time passes (Chapter 10) |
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
connection pool, and no N+1 queries to fear, since reading a row is a lookup in memory or on
local disk. But there are no ad hoc queries: you read by primary key, by a secondary key you
declared (an index), or by scanning a range of either, and anything else you compute in Rust
(Chapter 11). If you think in SQL, type the query into the console's `rust` command, and it
writes those reads for you (Chapter 11); or keep the SQL in your code, with `query!`, which
compiles it to the same reads (Appendix G). For reports and analysis, export to PostgreSQL
(Chapter 15, Appendix D) and use SQL there.

Models have surrogate keys here too, but no `id` appears by itself: you write the field. A
table's `id` column (MariaDB's `AUTO_INCREMENT`, PostgreSQL's `SERIAL` or identity column) is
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

### A job is a row with a deadline

There's no separate job queue or worker. A row says when something should be done to it, in
a field marked `#[deadline]`, and once that time passes the database hands the row to a
function of yours, in a transaction, on one node. If that node dies, another does it. A
scheduled task is a row whose function moves its deadline to the next time (Chapter 10).

### No uniqueness by luck

Uniqueness comes from a key: a primary key, or a unique index
(`#[index(unique)]`), checked by every node as it applies each change. A product's
code has a unique index, so two nodes can't both add `teapot-cosy` (Chapter 5), and so do a
user's name (Chapter 7) and their email address, stored in lower case (Chapter 13). In a
transaction, "is it taken?" and "take it" are one step, checked again when the change is
applied, so there's no gap between them for another node to fill.

### Links between tables are typed, and checked

A field that names another table's row is a `Ref<Product>` or a `Ref<User>`, not a bare id
(Chapter 6). It's stored as the key, but the compiler knows which table it names, so
following it can't reach the wrong table: something no `belongs_to` or `ForeignKey` stops
before the code runs. And it's checked by default: every node refuses a transaction that
would leave it naming a row that's gone. So `tx.follow(&line.product)` gives the product, not
an `Option`. In Rails, Django
and Ecto the model's association and the database's constraint are two things, and the
constraint is a migration you have to remember to write.

There's no `has_many` to declare either: `tx.belonging_to::<OrderLine>(&order)` finds the
rows naming a row, through the one field that links them, found from the types (or `all_by`,
on the field you mean, when there are two).

Removing a row a `Ref` names is refused (`RESTRICT`), and an `Option<Ref>` is set to `None`
instead (`SET NULL`). A `Ref` marked `on_delete = "cascade"` takes its row with it
(`CASCADE`), as deleting a basket deletes its lines: Rails' `dependent: :destroy` does that
by loading the rows and running their callbacks, but here it's the database's, so no code
can forget it, and there are no callbacks. A reference that should outlive its row is an
`Id<M>`, which nothing checks: following it gives an `Option`.

### A list is a table

Nothing stops a model having a `Vec` of structs for a field, as a `jsonb` column would hold,
and coming from `accepts_nested_attributes_for` or embedded schemas you may reach for one.
The shop never does: a basket's lines are rows, keyed by the basket and the product. That's
what lets the database add them up, check their products and delete them with their basket,
and it costs less than it does elsewhere, since reading a basket's lines is one range of
local rows, not a query to a server. Appendix H says when a list in a row would do.

### Coming from Phoenix in particular

haplak-view speaks LiveView's own protocol to LiveView's own JavaScript (Chapter 23), so
`mount`, `handle_event`, `handle_info`, `handle_params`, `push_patch`, `live_session`,
`on_mount` and flash all mean what you expect. The differences: assigns are a struct's
fields, checked by the compiler (what `on_mount` assigns, it keeps with `ctx.put`, and a
view or layout reads with `ctx.get`); a route's action is named in the router, with
`live_action`, and read with `ctx.action()`; for `replace: true`, there are
`ctx.replace_patch` and `ctx.replace_navigate`, or `replace` on a link; there's no
`live_socket_id` to set, as haplak-auth closes a user's open pages itself when their
sessions end; `<.form>` adds its token against forgery when it has an `action`, as Phoenix's
does, but takes no `for`; templates are compiled into the binary; and PubSub is replaced by
database watches, which reach every page on every node because every node applies every
change. There's nothing to broadcast, and usually no message to handle: `ctx.watch` has the
page's `refresh` run when what it shows has changed (Chapter 4). `handle_info` is for the rest.

LiveComponents and streams are there too (Chapter 16), a little changed. A component's `mount`
is given its assigns, and `update` runs only when they've changed. It's put on a page with
`<.live_component kind={QuickView} id=.. assigns={..}/>`, and tells its page something with
`ctx.send_page`. A stream is a field, a `Stream<T>`, with `push`, `push_front`, `insert` and
`remove`, and its limit is set when it's made. `assign_async` is `ctx.load`, which gives an
`AsyncResult` to keep in a field and show with `<.async_result>`; `start_async` keeps its
name, and its result arrives in `handle_info`. `JS.toggle("#menu")` is `js::toggle("#menu")`.
Slots are written as in HEEx (`<:col :let={row}>`), and are a `Vec<Slot<T>>` field. A field
with `#[prop(default)]` is what `attr` with a default is, and one of type `Attrs` takes the
place of `:global`. A hook's `pushEvent` is answered with `ctx.reply`. What isn't there:
LiveViews inside others (`live_render`), `attach_hook`, long polling, colocated hooks and
temporary assigns.
