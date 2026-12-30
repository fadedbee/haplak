//! Stateful components: parts of a page with a state and events of their own.
//!
//! A template puts one on the page with
//! `<.live_component kind={QuickView} id="quick" assigns={@chosen}/>`, which renders to an
//! [`Unplaced`](Dynamic::Unplaced) slot. Before the page is sent, the server
//! [`place`](Placed::place)s each: it mounts those that are new, updates those whose assigns have
//! changed, renders them, and drops those that are no longer there. A page's diff then holds only
//! the components that changed.

use crate::live_view::LiveContext;
use crate::pure::html::is_one_element;
use crate::pure::params::Params;
use crate::pure::rendered::{Dynamic, Opaque, Rendered, diff, share_statics};
use crate::stream::Sent;
use serde_json::{Map, Value, json};
use std::any::{Any, TypeId, type_name};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Part of a page with its own state, its own events, and its own part of each diff. Its
/// template must be one element, whose `phx-click` and other events come to it if they have
/// `phx-target={@myself}` (the page has the rest).
///
/// It's given the page's own context, so it can do what the page can (read the database, put a
/// flash, go elsewhere, load something): what it's sent, by its [`mailbox`](LiveContext::mailbox)
/// or [`start_async`](LiveContext::start_async), comes to its own `handle_info`. To tell the
/// page something, it has [`send_page`](LiveContext::send_page).
///
/// ```ignore
/// #[derive(haplak::Template)]
/// #[template("quick_view.heex")]
/// pub struct QuickView { product: Product, open: bool }
///
/// #[haplak::async_trait]
/// impl LiveComponent<App> for QuickView {
///     type Assigns = Product;
///
///     async fn mount(_: &mut LiveContext<App>, product: Product) -> Self {
///         QuickView { product, open: false }
///     }
///
///     async fn update(&mut self, _: &mut LiveContext<App>, product: Product) {
///         self.product = product;
///     }
///
///     async fn handle_event(&mut self, _: &mut LiveContext<App>, _: &str, _: &Params) {
///         self.open = !self.open;
///     }
///
///     fn render(&self, ctx: &LiveContext<App>) -> Rendered {
///         ctx.render(self)
///     }
/// }
/// ```
#[async_trait::async_trait]
pub trait LiveComponent<S: Send + Sync + 'static>: Sized + Send + 'static {
    /// What the page tells it.
    type Assigns: Clone + PartialEq + Send + Sync + 'static;

    /// Makes it, when the page first shows it.
    async fn mount(ctx: &mut LiveContext<S>, assigns: Self::Assigns) -> Self;

    /// The page tells it something else: its assigns are no longer those it last had. (There's
    /// no default, as to forget it would leave the component showing what it was first told.)
    async fn update(&mut self, ctx: &mut LiveContext<S>, assigns: Self::Assigns);

    /// An event from an element with `phx-target={@myself}`.
    async fn handle_event(&mut self, _ctx: &mut LiveContext<S>, _event: &str, _params: &Params) {}

    /// A message sent to its [`Mailbox`](crate::Mailbox).
    async fn handle_info(&mut self, _ctx: &mut LiveContext<S>, _message: Box<dyn Any + Send>) {}

    /// Something it watches has changed, as for the page's own
    /// [`refresh`](crate::LiveView::refresh).
    async fn refresh(&mut self, _ctx: &mut LiveContext<S>) {
        crate::live_view::no_refresh::<Self>("LiveComponent");
    }

    /// Runs after each of the others, but not when only the page has changed: whatever it shows
    /// of the page's should be in its assigns.
    fn render(&self, ctx: &LiveContext<S>) -> Rendered;
}

/// The slot for a stateful component: what `<.live_component>` makes. (A template can show one
/// made in code, too, with `{...}`.) Its `id` is its own among the page's components of its type,
/// and it keeps its state for as long as the page shows that id.
pub fn live_component<S: Send + Sync + 'static, C: LiveComponent<S>>(id: impl ToString, assigns: C::Assigns) -> Dynamic {
    let call: Call<S> = Call { id: id.to_string(), kind: Box::new(Kind::<C>(std::marker::PhantomData)), assigns: Arc::new(assigns) };
    Dynamic::Unplaced(Opaque(Arc::new(call)))
}

type Assigns = Arc<dyn Any + Send + Sync>;

struct Call<S> {
    id: String,
    kind: Box<dyn AnyKind<S>>,
    assigns: Assigns,
}

/// A component's assigns, as its own type.
fn own<S: Send + Sync + 'static, C: LiveComponent<S>>(assigns: &Assigns) -> C::Assigns {
    assigns.downcast_ref::<C::Assigns>().expect("the same type of component").clone()
}

/// A component's type, erased.
#[async_trait::async_trait]
trait AnyKind<S: Send + Sync + 'static>: Send + Sync {
    fn component(&self) -> TypeId;
    fn name(&self) -> &'static str;
    fn same(&self, a: &Assigns, b: &Assigns) -> bool;
    async fn mount(&self, ctx: &mut LiveContext<S>, assigns: &Assigns) -> Box<dyn AnyComponent<S>>;
}

struct Kind<C>(std::marker::PhantomData<fn() -> C>);

#[async_trait::async_trait]
impl<S: Send + Sync + 'static, C: LiveComponent<S>> AnyKind<S> for Kind<C> {
    fn component(&self) -> TypeId {
        TypeId::of::<C>()
    }
    fn name(&self) -> &'static str {
        type_name::<C>()
    }
    fn same(&self, a: &Assigns, b: &Assigns) -> bool {
        a.downcast_ref::<C::Assigns>() == b.downcast_ref::<C::Assigns>()
    }
    async fn mount(&self, ctx: &mut LiveContext<S>, assigns: &Assigns) -> Box<dyn AnyComponent<S>> {
        Box::new(C::mount(ctx, own::<S, C>(assigns)).await)
    }
}

/// A component, with its type erased.
#[async_trait::async_trait]
trait AnyComponent<S: Send + Sync + 'static>: Send {
    async fn update(&mut self, ctx: &mut LiveContext<S>, assigns: &Assigns);
    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params);
    async fn handle_info(&mut self, ctx: &mut LiveContext<S>, message: Box<dyn Any + Send>);
    async fn refresh(&mut self, ctx: &mut LiveContext<S>);
    fn render(&self, ctx: &LiveContext<S>) -> Rendered;
}

#[async_trait::async_trait]
impl<S: Send + Sync + 'static, C: LiveComponent<S>> AnyComponent<S> for C {
    async fn update(&mut self, ctx: &mut LiveContext<S>, assigns: &Assigns) {
        LiveComponent::update(self, ctx, own::<S, C>(assigns)).await
    }
    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        LiveComponent::handle_event(self, ctx, event, params).await
    }
    async fn handle_info(&mut self, ctx: &mut LiveContext<S>, message: Box<dyn Any + Send>) {
        LiveComponent::handle_info(self, ctx, message).await
    }
    async fn refresh(&mut self, ctx: &mut LiveContext<S>) {
        LiveComponent::refresh(self, ctx).await
    }
    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        LiveComponent::render(self, ctx)
    }
}

/// What happened in a component's part of the page.
pub(crate) enum Happened<'a> {
    Event(&'a str, &'a Params),
    Info(Box<dyn Any + Send>),
    Refresh,
}

struct One<S: Send + Sync + 'static> {
    component: Box<dyn AnyComponent<S>>,
    key: (TypeId, String),
    name: &'static str,
    assigns: Assigns,
    /// As it is now.
    rendered: Rendered,
    /// As the client has it, if that's otherwise.
    sent: Option<Option<Rendered>>,
    /// In a stream's entry, which the page's render forgets: kept until the client says it has
    /// gone.
    streamed: bool,
}

/// A page's stateful components.
pub(crate) struct Placed<S: Send + Sync + 'static> {
    last: u64,
    numbers: HashMap<(TypeId, String), u64>,
    live: BTreeMap<u64, One<S>>,
    /// Those whose state has changed since they were last rendered.
    stale: HashSet<u64>,
    /// Those the client is about to say have gone, unless they come back first.
    leaving: HashSet<u64>,
}

impl<S: Send + Sync + 'static> Default for Placed<S> {
    fn default() -> Self {
        Placed { last: 0, numbers: HashMap::new(), live: BTreeMap::new(), stale: HashSet::new(), leaving: HashSet::new() }
    }
}

/// A component that a render asks for, not yet mounted or updated.
struct Asked {
    number: u64,
    /// A `Call<S>`.
    call: Arc<dyn Any + Send + Sync>,
    streamed: bool,
}

/// Which components have been asked for, each by which part of the page (a component's number, if
/// one's).
type Seen = HashMap<u64, Option<u64>>;

impl<S: Send + Sync + 'static> Placed<S> {
    /// Tells a component what happened. Nothing, if it has gone.
    pub async fn tell(&mut self, ctx: &mut LiveContext<S>, number: u64, what: Happened<'_>) {
        let Some(one) = self.live.get_mut(&number) else { return };
        ctx.at = Some(number);
        match what {
            Happened::Event(event, params) => one.component.handle_event(ctx, event, params).await,
            Happened::Info(message) => one.component.handle_info(ctx, message).await,
            Happened::Refresh => one.component.refresh(ctx).await,
        }
        ctx.at = None;
        self.stale.insert(number);
    }

    /// Places the components of a page just rendered (and theirs), dropping those no longer on it.
    pub async fn place(&mut self, page: &mut Rendered, ctx: &mut LiveContext<S>) {
        let (mut queue, mut seen) = (VecDeque::new(), Seen::new());
        self.number(None, page, &mut queue, &mut seen);
        let mut changed = HashSet::new();
        loop {
            let number = if let Some(Asked { number, call, streamed }) = queue.pop_front() {
                let call = call.downcast_ref::<Call<S>>().expect("numbered as one");
                ctx.at = Some(number);
                match self.live.get_mut(&number) {
                    Some(one) => {
                        one.streamed |= streamed;
                        if call.kind.same(&one.assigns, &call.assigns) {
                            continue;
                        }
                        one.assigns = call.assigns.clone();
                        one.component.update(ctx, &call.assigns).await;
                    }
                    None => {
                        let component = call.kind.mount(ctx, &call.assigns).await;
                        let one = One {
                            component,
                            key: (call.kind.component(), call.id.clone()),
                            name: call.kind.name(),
                            assigns: call.assigns.clone(),
                            rendered: Rendered::fixed(&[""]),
                            sent: Some(None),
                            streamed,
                        };
                        self.live.insert(number, one);
                    }
                }
                number
            } else if let Some(number) = self.stale.iter().min().copied() {
                number
            } else {
                break;
            };
            self.stale.remove(&number);
            let Some(one) = self.live.get(&number) else { continue };
            ctx.at = Some(number);
            let mut new = one.component.render(ctx);
            // (Rendered again, it asks for its own again.)
            seen.retain(|_, by| *by != Some(number));
            self.number(Some(number), &mut new, &mut queue, &mut seen);
            let one = self.live.get_mut(&number).expect("rendered above");
            let old = std::mem::replace(&mut one.rendered, new);
            one.sent.get_or_insert(Some(old));
            changed.insert(number);
        }
        ctx.at = None;
        self.sweep(page, ctx);
        for one in changed.iter().filter_map(|n| self.live.get(n)) {
            let html = one.rendered.to_html_with(&|n| self.rendered(n));
            assert!(is_one_element(&html), "the component {} must be one element, always there, not {html:?}", one.name);
        }
    }

    /// Gives each component that `r` (the render of the part `by`) asks for its number, and puts
    /// it in the queue.
    fn number(&mut self, by: Option<u64>, r: &mut Rendered, queue: &mut VecDeque<Asked>, seen: &mut Seen) {
        r.each_slot(&mut |slot, streamed| {
            let Dynamic::Unplaced(call) = slot else { return };
            let any = call.0.clone();
            let call = any.downcast_ref::<Call<S>>().expect("a component whose LiveComponent<S> has the page's S");
            let number = *self.numbers.entry((call.kind.component(), call.id.clone())).or_insert_with(|| {
                self.last += 1;
                self.last
            });
            assert!(seen.insert(number, by).is_none(), "two components {} on the page have the id {:?}", call.kind.name(), call.id);
            self.leaving.remove(&number);
            *slot = Dynamic::Component(number);
            queue.push_back(Asked { number, call: any, streamed });
        });
    }

    /// Drops the components that neither the page, nor a stream, nor one of those shows.
    fn sweep(&mut self, page: &Rendered, ctx: &mut LiveContext<S>) {
        let mut waiting = page.components();
        waiting.extend(self.live.iter().filter(|(_, o)| o.streamed).map(|(n, _)| *n));
        let mut shown = HashSet::new();
        while let Some(n) = waiting.pop() {
            if shown.insert(n)
                && let Some(one) = self.live.get(&n)
            {
                waiting.extend(one.rendered.components());
            }
        }
        let numbers = &mut self.numbers;
        self.live.retain(|n, one| {
            let keep = shown.contains(n);
            if !keep {
                numbers.remove(&one.key);
                ctx.component_gone(*n);
            }
            keep
        });
    }

    fn rendered(&self, number: u64) -> Option<&Rendered> {
        self.live.get(&number).map(|o| &o.rendered)
    }

    /// The page's HTML, with its components'.
    pub fn html(&self, page: &Rendered) -> String {
        page.to_html_with(&|n| self.rendered(n))
    }

    /// Has a component render again: something it shows has changed.
    pub fn changed(&mut self, number: u64) {
        self.stale.insert(number);
    }

    pub fn has(&self, number: u64) -> bool {
        self.live.contains_key(&number)
    }

    /// The `"c"` of a diff: what changed since the last one.
    pub fn diff(&mut self) -> Option<Value> {
        let mut c = Map::new();
        for (n, one) in &mut self.live {
            let mut d = match one.sent.take() {
                None => continue,
                Some(None) => one.rendered.to_json(),
                Some(Some(old)) => match diff(&old, &one.rendered) {
                    Some(d) => d,
                    None => continue,
                },
            };
            // Marks its element as a component's, which the client then finds it by.
            if d.get("s").is_some() {
                d["r"] = json!(1);
            }
            share_statics(&mut d);
            one.rendered.forget_streams().iter().for_each(Sent::tell);
            c.insert(n.to_string(), d);
        }
        (!c.is_empty()).then_some(Value::Object(c))
    }

    /// The client is about to say that these have gone from the page.
    pub fn will_go(&mut self, numbers: &[u64]) {
        self.leaving.extend(numbers.iter().filter(|n| self.live.contains_key(n)));
    }

    /// The client says that these have gone: which it may forget.
    pub fn gone(&mut self, numbers: &[u64], page: &Rendered, ctx: &mut LiveContext<S>) -> Vec<u64> {
        for n in numbers {
            if self.leaving.remove(n)
                && let Some(one) = self.live.get_mut(n)
            {
                one.streamed = false;
            }
        }
        self.sweep(page, ctx);
        numbers.iter().filter(|n| !self.live.contains_key(n)).copied().collect()
    }
}
