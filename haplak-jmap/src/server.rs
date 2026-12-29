//! The methods (RFC 8620 §5, RFC 8621, RFC 9425), called on a [`Store`] that the server's
//! application writes: what it keeps, and how, is its own affair.

use crate::pure::email::{self, BodyOptions, Meta, Searchable};
use crate::pure::error::{MethodError, SetError};
use crate::pure::query::{self, Comparator, Filter, Window};
use crate::pure::request::{self, Invocation, MAIL, QUOTA, Request, Response, SUBMISSION, VACATION};
use crate::pure::session::{Limits, Who};
use crate::pure::size::Room;
use crate::pure::{build, date, patch, snippet};
use axum::http::request::Parts;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};

/// Why someone can't log in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Wrong,
    LockedOut,
    Unavailable,
}

/// What went wrong in a store, not by the client's doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// `/changes` from a state too old to say.
    CannotCalculateChanges,
    Unavailable,
    Failed(String),
}

impl From<Problem> for MethodError {
    fn from(p: Problem) -> MethodError {
        match p {
            Problem::CannotCalculateChanges => MethodError::cannot_calculate_changes(),
            Problem::Unavailable => MethodError::server_unavailable(),
            Problem::Failed(why) => MethodError::server_fail(why),
        }
    }
}

/// The kinds of object whose changes a client follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mailbox,
    Email,
    Thread,
    Identity,
    EmailSubmission,
    Quota,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Mailbox, Kind::Email, Kind::Thread, Kind::Identity, Kind::EmailSubmission, Kind::Quota];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Mailbox => "Mailbox",
            Kind::Email => "Email",
            Kind::Thread => "Thread",
            Kind::Identity => "Identity",
            Kind::EmailSubmission => "EmailSubmission",
            Kind::Quota => "Quota",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailboxInfo {
    pub id: String,
    /// Its own name, not its parent's.
    pub name: String,
    pub parent_id: Option<String>,
    /// `inbox`, `drafts`, and the rest (RFC 8457).
    pub role: Option<String>,
    pub sort_order: u32,
    pub total_emails: u32,
    pub unread_emails: u32,
    pub total_threads: u32,
    pub unread_threads: u32,
    pub may_delete: bool,
    pub may_rename: bool,
}

/// What changed since a state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub new_state: String,
    pub has_more: bool,
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub destroyed: Vec<String>,
    /// For mailboxes: only their counts changed.
    pub counts_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub email: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quota {
    pub used: u64,
    pub limit: u64,
}

/// What the account says while away (RFC 8621 §8): one of it, `singleton`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vacation {
    pub is_enabled: bool,
    /// From and until when (seconds since 1970), if it says.
    pub from_date: Option<i64>,
    pub to_date: Option<i64>,
    pub subject: Option<String>,
    pub text_body: Option<String>,
    pub html_body: Option<String>,
}

/// A message handed on to be sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submitted {
    pub id: String,
    pub send_at: i64,
}

/// Who may log in, and to what.
pub trait Server: Send + Sync + 'static {
    type Store: Store;
    /// `request` says who asks, for the server to find their address in.
    fn login(&self, request: &Parts, username: &str, password: &str) -> impl Future<Output = Result<Self::Store, Refused>> + Send;
}

type Answer<T> = Result<T, Problem>;

/// One account's mail, for one request (or one WebSocket).
pub trait Store: Send + 'static {
    fn who(&self) -> Who;
    /// The account's state: one string for every kind of object, which changes whenever
    /// anything does.
    fn state(&mut self) -> impl Future<Output = Answer<String>> + Send;
    fn mailboxes(&mut self) -> impl Future<Output = Answer<Vec<MailboxInfo>>> + Send;
    /// What changed since `since`, at most `most` ids in all.
    fn changes(&mut self, kind: Kind, since: &str, most: usize) -> impl Future<Output = Answer<Changes>> + Send;
    fn create_mailbox(&mut self, name: &str, parent: Option<&str>) -> impl Future<Output = Result<String, SetError>> + Send;
    /// Renames a mailbox, or moves it to another parent.
    fn update_mailbox(&mut self, id: &str, name: &str, parent: Option<&str>) -> impl Future<Output = Result<(), SetError>> + Send;
    fn destroy_mailbox(&mut self, id: &str, with_emails: bool) -> impl Future<Output = Result<(), SetError>> + Send;
    /// Every email in a mailbox, or in the account.
    fn emails(&mut self, mailbox: Option<&str>) -> impl Future<Output = Answer<Vec<Meta>>> + Send;
    /// Those of these emails that there are.
    fn email(&mut self, ids: &[String]) -> impl Future<Output = Answer<Vec<Meta>>> + Send;
    /// A message's bytes, or an upload's.
    fn blob(&mut self, id: &str) -> impl Future<Output = Answer<Option<Vec<u8>>>> + Send;
    /// The emails of each of these threads that there are, oldest first.
    fn threads(&mut self, ids: &[String]) -> impl Future<Output = Answer<Vec<(String, Vec<String>)>>> + Send;
    fn update_email(&mut self, id: &str, keywords: Option<&BTreeSet<String>>, mailbox: Option<&str>) -> impl Future<Output = Result<(), SetError>> + Send;
    fn destroy_email(&mut self, id: &str) -> impl Future<Output = Result<(), SetError>> + Send;
    /// Adds a message to a mailbox.
    fn append(&mut self, raw: Vec<u8>, mailbox: &str, keywords: &BTreeSet<String>) -> impl Future<Output = Result<Meta, SetError>> + Send;
    /// Keeps bytes for a while, for a later call to use: their blob id.
    fn upload(&mut self, bytes: Vec<u8>) -> impl Future<Output = Answer<String>> + Send;
    fn identities(&mut self) -> impl Future<Output = Answer<Vec<Identity>>> + Send;
    /// Sends a message, as it is to be sent (its `Bcc` taken out), to `to`.
    fn submit(&mut self, identity: &Identity, email: &Meta, raw: Vec<u8>, from: &str, to: &[String]) -> impl Future<Output = Result<Submitted, SetError>> + Send;
    fn quota(&mut self) -> impl Future<Output = Answer<Quota>> + Send;
    /// The vacation response.
    fn vacation(&mut self) -> impl Future<Output = Answer<Vacation>> + Send;
    fn set_vacation(&mut self, vacation: Vacation) -> impl Future<Output = Result<(), SetError>> + Send;
    /// Returns when the account's state may have changed.
    fn changed(&mut self) -> impl Future<Output = ()> + Send;
    /// Whether the password logged in with is still good.
    fn still(&mut self) -> impl Future<Output = bool> + Send;
    /// Seconds since 1970, for the `Date` of messages made here.
    fn now(&self) -> i64;
    /// Something random, for message ids and boundaries.
    fn unique(&self) -> String;
}

const MAILBOX_PROPERTIES: [&str; 11] = ["id", "name", "parentId", "role", "sortOrder", "totalEmails", "unreadEmails", "totalThreads", "unreadThreads", "myRights", "isSubscribed"];
const IDENTITY_PROPERTIES: [&str; 8] = ["id", "name", "email", "replyTo", "bcc", "textSignature", "htmlSignature", "mayDelete"];
const QUOTA_PROPERTIES: [&str; 7] = ["id", "resourceType", "used", "hardLimit", "scope", "name", "types"];
const QUOTA_ID: &str = "Q0";
const VACATION_PROPERTIES: [&str; 7] = ["id", "isEnabled", "fromDate", "toDate", "subject", "textBody", "htmlBody"];
const VACATION_ID: &str = "singleton";

fn vacation_json(v: &Vacation) -> Map<String, Value> {
    let date = |d: Option<i64>| d.map(crate::pure::date::utc);
    obj(json!({ "id": VACATION_ID, "isEnabled": v.is_enabled, "fromDate": date(v.from_date), "toDate": date(v.to_date), "subject": v.subject, "textBody": v.text_body, "htmlBody": v.html_body }))
}

/// A vacation response from its JSON, as patched.
fn vacation_of(o: &Map<String, Value>) -> Result<Vacation, SetError> {
    let bad = |p: &str| SetError::invalid_properties(&[p], format!("{p} isn't right"));
    let text = |p: &str| match o.get(p) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(bad(p)),
    };
    let date = |p: &str| text(p)?.map(|d| crate::pure::date::parse(&d).ok_or_else(|| bad(p))).transpose();
    if o.get("id").and_then(Value::as_str) != Some(VACATION_ID) || o.keys().any(|k| !VACATION_PROPERTIES.contains(&k.as_str())) {
        return Err(bad("id"));
    }
    let is_enabled = o.get("isEnabled").and_then(Value::as_bool).ok_or_else(|| bad("isEnabled"))?;
    Ok(Vacation { is_enabled, from_date: date("fromDate")?, to_date: date("toDate")?, subject: text("subject")?, text_body: text("textBody")?, html_body: text("htmlBody")? })
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// The ids asked for: `None` for all.
fn ids(args: &Map<String, Value>, key: &str, most: u32) -> Result<Option<Vec<String>>, MethodError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(list)) => {
            if list.len() > most as usize {
                return Err(MethodError::request_too_large());
            }
            list.iter().map(|v| v.as_str().map(String::from).ok_or_else(|| MethodError::invalid_arguments(format!("{key} is a list of ids")))).collect::<Result<_, _>>().map(Some)
        }
        _ => Err(MethodError::invalid_arguments(format!("{key} is a list of ids"))),
    }
}

/// The properties asked for, each one known, with `id` always.
fn properties(args: &Map<String, Value>, key: &str, known: impl Fn(&str) -> bool, default: &[&str], with_id: bool) -> Result<Vec<String>, MethodError> {
    let mut wanted: Vec<String> = match args.get(key) {
        None | Some(Value::Null) => default.iter().map(|p| p.to_string()).collect(),
        Some(Value::Array(list)) => list.iter().map(|v| v.as_str().map(String::from).ok_or_else(|| MethodError::invalid_arguments(format!("{key} is a list")))).collect::<Result<_, _>>()?,
        _ => return Err(MethodError::invalid_arguments(format!("{key} is a list"))),
    };
    if let Some(bad) = wanted.iter().find(|p| !known(p)) {
        return Err(MethodError::invalid_arguments(format!("{bad} isn't a property here")));
    }
    if with_id && !wanted.iter().any(|p| p == "id") {
        wanted.insert(0, "id".into());
    }
    Ok(wanted)
}

fn picked(all: Map<String, Value>, wanted: &[String]) -> Value {
    Value::Object(all.into_iter().filter(|(k, _)| wanted.contains(k)).collect())
}

fn mailbox_json(m: &MailboxInfo) -> Map<String, Value> {
    obj(json!({
        "id": m.id, "name": m.name, "parentId": m.parent_id, "role": m.role, "sortOrder": m.sort_order,
        "totalEmails": m.total_emails, "unreadEmails": m.unread_emails, "totalThreads": m.total_threads, "unreadThreads": m.unread_threads,
        "myRights": { "mayReadItems": true, "mayAddItems": true, "mayRemoveItems": true, "maySetSeen": true, "maySetKeywords": true, "mayCreateChild": true, "mayRename": m.may_rename, "mayDelete": m.may_delete, "maySubmit": true },
        "isSubscribed": true,
    }))
}

/// A keyword as JMAP keeps it: lower case, and of the characters IMAP allows.
fn keyword(k: &str) -> Option<String> {
    let ok = (1..=255).contains(&k.len()) && k.bytes().all(|b| (0x21..0x7f).contains(&b) && !b"(){]%*\"\\".contains(&b));
    ok.then(|| k.to_lowercase())
}

/// What a `/set` did.
#[derive(Default)]
struct Outcome {
    created: Map<String, Value>,
    not_created: Map<String, Value>,
    updated: Map<String, Value>,
    not_updated: Map<String, Value>,
    destroyed: Vec<String>,
    not_destroyed: Map<String, Value>,
}

impl Outcome {
    fn response(self, account: &str, old: &str, new: &str) -> Map<String, Value> {
        let or_null = |m: Map<String, Value>| if m.is_empty() { Value::Null } else { Value::Object(m) };
        obj(json!({
            "accountId": account, "oldState": old, "newState": new,
            "created": or_null(self.created), "updated": or_null(self.updated), "destroyed": if self.destroyed.is_empty() { Value::Null } else { json!(self.destroyed) },
            "notCreated": or_null(self.not_created), "notUpdated": or_null(self.not_updated), "notDestroyed": or_null(self.not_destroyed),
        }))
    }
}

/// The parts of a `/set`'s arguments, checked.
struct SetArgs {
    create: Objects,
    update: Objects,
    destroy: Vec<String>,
}

/// Objects by id: what to create, or to update.
type Objects = Vec<(String, Map<String, Value>)>;

fn set_args(args: &Map<String, Value>, limits: &Limits) -> Result<SetArgs, MethodError> {
    let pairs = |key: &str| -> Result<Objects, MethodError> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Object(m)) => m.iter().map(|(k, v)| v.as_object().map(|o| (k.clone(), o.clone())).ok_or_else(|| MethodError::invalid_arguments(format!("Each of {key} is an object")))).collect(),
            _ => Err(MethodError::invalid_arguments(format!("{key} is an object"))),
        }
    };
    let s = SetArgs { create: pairs("create")?, update: pairs("update")?, destroy: ids(args, "destroy", u32::MAX)?.unwrap_or_default() };
    if s.create.len() + s.update.len() + s.destroy.len() > limits.max_objects_in_set as usize {
        return Err(MethodError::request_too_large());
    }
    Ok(s)
}

/// One request's calls, on one store.
pub struct Calls<'a, S: Store> {
    pub store: &'a mut S,
    pub limits: &'a Limits,
    using: Vec<String>,
    /// Creation ids, and the ids they were given.
    created: HashMap<String, String>,
    account: String,
    /// What is left of the most that the whole answer may take.
    room: Room,
}

/// Answers a request.
pub async fn handle<S: Store>(store: &mut S, limits: &Limits, request: Request) -> Response {
    let who = store.who();
    let given = request.created_ids.is_some();
    let mut calls = Calls { account: who.account_id.clone(), store, limits, using: request.using, created: request.created_ids.unwrap_or_default(), room: Room::new(limits.max_response_bytes) };
    let mut responses: Vec<Invocation> = Vec::new();
    for call in request.method_calls {
        let result = match request::resolve(call.arguments, &responses, calls.room) {
            Ok(args) => calls.call(&call.name, args).await,
            Err(e) => Err(e),
        };
        match result.and_then(|answers| calls.count(answers)) {
            Ok(answers) => responses.extend(answers.into_iter().map(|(name, args)| Invocation::new(name, args, call.call_id.clone()))),
            Err(e) => responses.push(Invocation::error(&e, &call.call_id)),
        }
    }
    Response { method_responses: responses, created_ids: given.then_some(calls.created), session_state: crate::pure::session::state(&who, limits) }
}

type Answered = Vec<(String, Map<String, Value>)>;
type Answers = Result<Answered, MethodError>;

impl<S: Store> Calls<'_, S> {
    /// Takes the room that a call's answers need. What only reads is refused if there isn't
    /// enough; what has changed something is answered, or the client wouldn't know.
    fn count(&mut self, answers: Answered) -> Answers {
        for (name, answer) in &answers {
            match name.as_str() {
                // Counted as it was made.
                "Email/get" => {}
                n if n.ends_with("/set") || n.ends_with("/import") => self.room.take_anyway(answer),
                _ => self.room.take_map(answer)?,
            }
        }
        Ok(answers)
    }

    async fn call(&mut self, name: &str, args: Map<String, Value>) -> Answers {
        let (kind, method) = name.split_once('/').ok_or_else(MethodError::unknown_method)?;
        let needed = match kind {
            "Core" => request::CORE,
            "Mailbox" | "Thread" | "Email" | "SearchSnippet" => MAIL,
            "Identity" | "EmailSubmission" => SUBMISSION,
            "Quota" => QUOTA,
            "VacationResponse" => VACATION,
            _ => return Err(MethodError::unknown_method()),
        };
        if !self.using.iter().any(|u| u == needed) {
            return Err(MethodError::unknown_method());
        }
        if kind != "Core" && args.get("accountId").and_then(Value::as_str) != Some(self.account.as_str()) {
            return Err(MethodError::account_not_found());
        }
        let one = |r: Result<Map<String, Value>, MethodError>| r.map(|m| vec![(name.to_string(), m)]);
        match (kind, method) {
            ("Core", "echo") => Ok(vec![(name.to_string(), args)]),
            ("Mailbox", "get") => one(self.mailbox_get(&args).await),
            ("Mailbox", "query") => one(self.mailbox_query(&args).await),
            ("Mailbox", "set") => one(self.mailbox_set(&args).await),
            ("Thread", "get") => one(self.thread_get(&args).await),
            ("Email", "get") => one(self.email_get(&args).await),
            ("Email", "query") => one(self.email_query(&args).await),
            ("Email", "set") => one(self.email_set(&args).await),
            ("Email", "import") => one(self.email_import(&args).await),
            ("SearchSnippet", "get") => one(self.snippets(&args).await),
            ("Identity", "get") => one(self.identity_get(&args).await),
            ("Identity", "set") => one(self.refuse_set(&args, "Identities are the account's addresses, and change with them").await),
            ("EmailSubmission", "get") => one(self.submission_get(&args).await),
            ("EmailSubmission", "query") => one(self.empty_query(&args).await),
            ("EmailSubmission", "set") => self.submission_set(&args).await,
            ("Quota", "get") => one(self.quota_get(&args).await),
            ("Quota", "query") => one(self.quota_query(&args).await),
            ("VacationResponse", "get") => one(self.vacation_get(&args).await),
            ("VacationResponse", "set") => one(self.vacation_set(&args).await),
            (_, "changes") => {
                let kind = Kind::ALL.into_iter().find(|k| k.name() == kind).ok_or_else(MethodError::unknown_method)?;
                one(self.changes(kind, &args).await)
            }
            ("Mailbox" | "Email" | "EmailSubmission" | "Quota", "queryChanges") => Err(MethodError::cannot_calculate_changes()),
            _ => Err(MethodError::unknown_method()),
        }
    }

    fn resolve(&self, id: &str) -> Option<String> {
        request::created(id, &self.created)
    }

    async fn changes(&mut self, kind: Kind, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let since = args.get("sinceState").and_then(Value::as_str).ok_or_else(|| MethodError::invalid_arguments("sinceState is needed"))?;
        let most = match args.get("maxChanges") {
            None | Some(Value::Null) => 1000,
            Some(v) => v.as_u64().filter(|n| *n > 0).ok_or_else(|| MethodError::invalid_arguments("maxChanges is a number above 0"))? as usize,
        };
        let c = self.store.changes(kind, since, most).await?;
        let mut out = obj(json!({
            "accountId": self.account, "oldState": since, "newState": c.new_state, "hasMoreChanges": c.has_more,
            "created": c.created, "updated": c.updated, "destroyed": c.destroyed,
        }));
        if kind == Kind::Mailbox {
            out.insert("updatedProperties".into(), if c.counts_only { json!(["totalEmails", "unreadEmails", "totalThreads", "unreadThreads"]) } else { Value::Null });
        }
        Ok(out)
    }

    async fn mailbox_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?;
        let props = properties(args, "properties", |p| MAILBOX_PROPERTIES.contains(&p), &MAILBOX_PROPERTIES, true)?;
        let state = self.store.state().await?;
        let all = self.store.mailboxes().await?;
        let (list, not_found) = match wanted {
            None => (all.iter().map(|m| picked(mailbox_json(m), &props)).collect::<Vec<_>>(), Vec::new()),
            Some(ids) => {
                let (mut list, mut missing) = (Vec::new(), Vec::new());
                for id in ids {
                    match all.iter().find(|m| m.id == id) {
                        Some(m) => list.push(picked(mailbox_json(m), &props)),
                        None => missing.push(id),
                    }
                }
                (list, missing)
            }
        };
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": list, "notFound": not_found })))
    }

    async fn mailbox_query(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let filter = args.get("filter").filter(|f| !f.is_null()).map(Filter::parse).transpose()?;
        let sort = query::sort(args.get("sort"), &["sortOrder", "name"])?;
        let window = Window::parse(args)?;
        let state = self.store.state().await?;
        let all = self.store.mailboxes().await?;
        let mut found: Vec<&MailboxInfo> = Vec::new();
        for m in &all {
            let keep = match &filter {
                None => true,
                Some(f) => f.test(&mut |c: &Map<String, Value>| {
                    for (key, value) in c {
                        let ok = match key.as_str() {
                            "parentId" => m.parent_id.as_deref() == value.as_str(),
                            "name" => m.name.to_lowercase().contains(&value.as_str().unwrap_or_default().to_lowercase()),
                            "role" => m.role.as_deref() == value.as_str(),
                            "hasAnyRole" => m.role.is_some() == value.as_bool().unwrap_or(true),
                            "isSubscribed" => value.as_bool().unwrap_or(true),
                            _ => return Err(MethodError::unsupported_filter(format!("{key} isn't a condition offered"))),
                        };
                        if !ok {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })?,
            };
            if keep {
                found.push(m);
            }
        }
        // Each mailbox's path, for sorting as a tree.
        let path = |m: &MailboxInfo| -> Vec<(u32, String)> {
            let mut path = vec![(m.sort_order, m.name.to_lowercase())];
            let mut at = m.parent_id.clone();
            while let Some(p) = at.and_then(|id| all.iter().find(|x| x.id == id)) {
                path.insert(0, (p.sort_order, p.name.to_lowercase()));
                at = p.parent_id.clone();
                if path.len() > 100 {
                    break;
                }
            }
            path
        };
        let as_tree = args.get("sortAsTree").and_then(Value::as_bool).unwrap_or(false);
        found.sort_by(|a, b| {
            if as_tree {
                return path(a).cmp(&path(b));
            }
            for c in &sort {
                let o = match c.property.as_str() {
                    "sortOrder" => a.sort_order.cmp(&b.sort_order),
                    _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                };
                let o = if c.ascending { o } else { o.reverse() };
                if o.is_ne() {
                    return o;
                }
            }
            std::cmp::Ordering::Equal
        });
        let all_ids: Vec<String> = found.iter().map(|m| m.id.clone()).collect();
        let (position, page) = window.apply(&all_ids, self.limits.max_query_results as usize)?;
        let mut out = obj(json!({ "accountId": self.account, "queryState": state, "canCalculateChanges": false, "position": position, "ids": page }));
        if args.get("calculateTotal").and_then(Value::as_bool) == Some(true) {
            out.insert("total".into(), json!(all_ids.len()));
        }
        Ok(out)
    }

    async fn check_state(&mut self, args: &Map<String, Value>) -> Result<String, MethodError> {
        let state = self.store.state().await?;
        if let Some(want) = args.get("ifInState").and_then(Value::as_str)
            && want != state
        {
            return Err(MethodError::state_mismatch());
        }
        Ok(state)
    }

    async fn mailbox_set(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let old = self.check_state(args).await?;
        let s = set_args(args, self.limits)?;
        let with_emails = args.get("onDestroyRemoveEmails").and_then(Value::as_bool).unwrap_or(false);
        let mut out = Outcome::default();
        // Parents first: a mailbox may be inside one made in the same call.
        let mut waiting = s.create;
        let mut creates = Vec::new();
        while !waiting.is_empty() {
            let pending: Vec<String> = waiting.iter().map(|(cid, _)| cid.clone()).collect();
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|(_, m)| {
                let parent = m.get("parentId").and_then(Value::as_str).and_then(|p| p.strip_prefix('#'));
                parent.is_none_or(|p| !pending.iter().any(|c| c == p))
            });
            if ready.is_empty() {
                // A loop: those left are made in any order, and fail.
                creates.extend(rest);
                break;
            }
            creates.extend(ready);
            waiting = rest;
        }
        for (cid, m) in creates {
            let made = async {
                for key in m.keys() {
                    if !matches!(key.as_str(), "name" | "parentId" | "role" | "sortOrder" | "isSubscribed") {
                        return Err(SetError::invalid_properties(&[key.as_str()], "This can't be set"));
                    }
                }
                if !m.get("role").is_none_or(Value::is_null) {
                    return Err(SetError::invalid_properties(&["role"], "Only the account's own mailboxes have roles"));
                }
                let name = m.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).ok_or_else(|| SetError::invalid_properties(&["name"], "A mailbox needs a name"))?;
                if name.len() > self.limits.max_size_mailbox_name as usize {
                    return Err(SetError::invalid_properties(&["name"], "That name is too long"));
                }
                let parent = match m.get("parentId").and_then(Value::as_str) {
                    Some(p) => Some(self.resolve(p).ok_or_else(|| SetError::invalid_properties(&["parentId"], "No such mailbox was made"))?),
                    None => None,
                };
                self.store.create_mailbox(name, parent.as_deref()).await
            };
            match made.await {
                Ok(id) => {
                    self.created.insert(cid.clone(), id.clone());
                    let info = MailboxInfo { id: id.clone(), name: String::new(), may_delete: true, may_rename: true, ..MailboxInfo::default() };
                    let mut given = mailbox_json(&info);
                    given.retain(|k, _| matches!(k.as_str(), "id" | "totalEmails" | "unreadEmails" | "totalThreads" | "unreadThreads" | "myRights" | "isSubscribed" | "sortOrder" | "role"));
                    out.created.insert(cid, Value::Object(given));
                }
                Err(e) => drop(out.not_created.insert(cid, e.to_json())),
            }
        }
        for (id, update) in s.update {
            let Some(id) = self.resolve(&id) else {
                out.not_updated.insert(id, SetError::not_found().to_json());
                continue;
            };
            let done = async {
                let all = self.store.mailboxes().await.map_err(|_| SetError::new("serverFail", "Try again later"))?;
                let current = all.iter().find(|m| m.id == id).ok_or_else(SetError::not_found)?;
                for (key, value) in &update {
                    let same = match key.as_str() {
                        "name" | "parentId" | "isSubscribed" => true,
                        "role" => value.as_str() == current.role.as_deref(),
                        "sortOrder" => value.as_u64() == Some(current.sort_order as u64),
                        _ => false,
                    };
                    if !same {
                        return Err(SetError::invalid_properties(&[key.as_str()], "This can't be changed"));
                    }
                }
                let name = match update.get("name") {
                    Some(n) => n.as_str().filter(|n| !n.trim().is_empty()).ok_or_else(|| SetError::invalid_properties(&["name"], "A mailbox needs a name"))?.to_string(),
                    None => current.name.clone(),
                };
                let parent = match update.get("parentId") {
                    None => current.parent_id.clone(),
                    Some(Value::Null) => None,
                    Some(Value::String(p)) => Some(self.resolve(p).ok_or_else(|| SetError::invalid_properties(&["parentId"], "No such mailbox was made"))?),
                    Some(_) => return Err(SetError::invalid_properties(&["parentId"], "This is an id, or null")),
                };
                if name == current.name && parent == current.parent_id {
                    return Ok(());
                }
                self.store.update_mailbox(&id, &name, parent.as_deref()).await
            };
            match done.await {
                Ok(()) => drop(out.updated.insert(id, Value::Null)),
                Err(e) => drop(out.not_updated.insert(id, e.to_json())),
            }
        }
        for id in s.destroy {
            let Some(id) = self.resolve(&id) else {
                out.not_destroyed.insert(id, SetError::not_found().to_json());
                continue;
            };
            match self.store.destroy_mailbox(&id, with_emails).await {
                Ok(()) => out.destroyed.push(id),
                Err(e) => drop(out.not_destroyed.insert(id, e.to_json())),
            }
        }
        let new = self.store.state().await?;
        Ok(out.response(&self.account, &old, &new))
    }

    async fn thread_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?.ok_or_else(MethodError::request_too_large)?;
        let state = self.store.state().await?;
        let found = self.store.threads(&wanted).await?;
        let not_found: Vec<&String> = wanted.iter().filter(|w| !found.iter().any(|(id, _)| id == *w)).collect();
        let list: Vec<Value> = found.iter().map(|(id, emails)| json!({ "id": id, "emailIds": emails })).collect();
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": list, "notFound": not_found })))
    }

    async fn email_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?;
        let props = properties(args, "properties", email::known, &email::PROPERTIES, true)?;
        let flag = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
        let body = BodyOptions {
            properties: properties(args, "bodyProperties", email::known_body, &email::BODY_PROPERTIES, false)?,
            text: flag("fetchTextBodyValues"),
            html: flag("fetchHTMLBodyValues"),
            all: flag("fetchAllBodyValues"),
            max_bytes: args.get("maxBodyValueBytes").and_then(Value::as_u64).unwrap_or(0) as usize,
        };
        let state = self.store.state().await?;
        let metas = match &wanted {
            Some(ids) => self.store.email(ids).await?,
            None => {
                let all = self.store.emails(None).await?;
                if all.len() > self.limits.max_objects_in_get as usize {
                    return Err(MethodError::request_too_large());
                }
                all
            }
        };
        let bytes = email::needs_bytes(&props);
        // Kept only if the call succeeds: one refused leaves the room to those after it.
        let mut room = self.room;
        let mut list = Vec::new();
        for meta in &metas {
            let raw = if bytes { self.store.blob(&meta.blob_id).await? } else { None };
            let parsed = raw.as_deref().and_then(email::parse);
            list.push(Value::Object(email::get(meta, parsed.as_ref(), &props, &body, &mut room)?));
        }
        self.room = room;
        let not_found: Vec<String> = wanted.unwrap_or_default().into_iter().filter(|w| !metas.iter().any(|m| m.id == *w)).collect();
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": list, "notFound": not_found })))
    }

    async fn email_query(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let filter = args.get("filter").filter(|f| !f.is_null()).map(Filter::parse).transpose()?;
        if let Some(f) = &filter {
            for c in f.conditions() {
                email::check_condition(c)?;
            }
        }
        let sort = query::sort(args.get("sort"), &email::SORTS)?;
        let sort = if sort.is_empty() { vec![Comparator { property: "receivedAt".into(), ascending: false, keyword: None }] } else { sort };
        let window = Window::parse(args)?;
        let collapse = args.get("collapseThreads").and_then(Value::as_bool).unwrap_or(false);
        let state = self.store.state().await?;
        let conditions = filter.as_ref().map(Filter::conditions).unwrap_or_default();
        let threads_matter = collapse || conditions.iter().any(|c| c.keys().any(|k| k.contains("InThread"))) || sort.iter().any(|c| c.property.contains("InThread"));
        // Asked of one mailbox, if every result must be in it, and threads don't matter.
        let mailbox = filter.as_ref().and_then(|f| f.required().iter().find_map(|c| c.get("inMailbox").and_then(Value::as_str).map(String::from)));
        let all = self.store.emails(if threads_matter { None } else { mailbox.as_deref() }).await?;
        let mut threads: HashMap<&str, Vec<&Meta>> = HashMap::new();
        for m in &all {
            threads.entry(&m.thread_id).or_default().push(m);
        }
        let needs_text = conditions.iter().any(|c| email::needs_text(c)) || sort.iter().any(|c| email::sort_needs_text(&c.property));
        // What needs no bytes, first.
        let required = filter.as_ref().map(Filter::required).unwrap_or_default();
        let mut candidates: Vec<&Meta> = Vec::new();
        for m in &all {
            let thread = &threads[m.thread_id.as_str()];
            let mut keep = true;
            for c in &required {
                if email::test(c, m, thread, None)? == Some(false) {
                    keep = false;
                    break;
                }
            }
            if keep {
                candidates.push(m);
            }
        }
        let mut texts: HashMap<String, Searchable> = HashMap::new();
        if needs_text {
            for m in &candidates {
                let raw = self.store.blob(&m.blob_id).await?.unwrap_or_default();
                let text = email::parse(&raw).map(|p| email::searchable(&p)).unwrap_or_default();
                texts.insert(m.id.clone(), text);
            }
        }
        let mut found: Vec<&Meta> = Vec::new();
        for m in candidates {
            let keep = match &filter {
                None => true,
                Some(f) => f.test(&mut |c: &Map<String, Value>| email::test(c, m, &threads[m.thread_id.as_str()], texts.get(&m.id)).map(|r| r.unwrap_or(false)))?,
            };
            if keep {
                found.push(m);
            }
        }
        let has = |m: &Meta, k: &Option<String>| m.keywords.contains(k.as_deref().unwrap_or_default());
        found.sort_by(|a, b| {
            for c in &sort {
                let (ta, tb) = (texts.get(&a.id), texts.get(&b.id));
                let o = match c.property.as_str() {
                    "receivedAt" => a.received_at.cmp(&b.received_at),
                    "size" => a.size.cmp(&b.size),
                    "from" => ta.map(|t| &t.first_from).cmp(&tb.map(|t| &t.first_from)),
                    "to" => ta.map(|t| &t.first_to).cmp(&tb.map(|t| &t.first_to)),
                    "subject" => ta.map(|t| &t.base_subject).cmp(&tb.map(|t| &t.base_subject)),
                    "sentAt" => ta.and_then(|t| t.sent_at).cmp(&tb.and_then(|t| t.sent_at)),
                    "hasKeyword" => has(a, &c.keyword).cmp(&has(b, &c.keyword)),
                    "allInThreadHaveKeyword" => threads[a.thread_id.as_str()].iter().all(|m| has(m, &c.keyword)).cmp(&threads[b.thread_id.as_str()].iter().all(|m| has(m, &c.keyword))),
                    _ => threads[a.thread_id.as_str()].iter().any(|m| has(m, &c.keyword)).cmp(&threads[b.thread_id.as_str()].iter().any(|m| has(m, &c.keyword))),
                };
                let o = if c.ascending { o } else { o.reverse() };
                if o.is_ne() {
                    return o;
                }
            }
            b.id.cmp(&a.id)
        });
        if collapse {
            let mut seen = BTreeSet::new();
            found.retain(|m| seen.insert(m.thread_id.clone()));
        }
        let all_ids: Vec<String> = found.iter().map(|m| m.id.clone()).collect();
        let (position, page) = window.apply(&all_ids, self.limits.max_query_results as usize)?;
        let mut out = obj(json!({ "accountId": self.account, "queryState": state, "canCalculateChanges": false, "position": position, "ids": page, "collapseThreads": collapse }));
        if args.get("calculateTotal").and_then(Value::as_bool) == Some(true) {
            out.insert("total".into(), json!(all_ids.len()));
        }
        if let Some(limit) = window.limit.filter(|l| *l > self.limits.max_query_results as usize) {
            out.insert("limit".into(), json!(limit.min(self.limits.max_query_results as usize)));
        }
        Ok(out)
    }

    /// The one mailbox, and the keywords, of an email being made.
    fn placed(&self, e: &Map<String, Value>) -> Result<(String, BTreeSet<String>), SetError> {
        let boxes = e.get("mailboxIds").and_then(Value::as_object).ok_or_else(|| SetError::invalid_properties(&["mailboxIds"], "An email needs a mailbox"))?;
        let boxes: Vec<&String> = boxes.iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k).collect();
        let mailbox = match boxes.as_slice() {
            [one] => self.resolve(one).ok_or_else(|| SetError::invalid_properties(&["mailboxIds"], "No such mailbox was made"))?,
            [] => return Err(SetError::invalid_properties(&["mailboxIds"], "An email needs a mailbox")),
            _ => return Err(SetError::new("tooManyMailboxes", "An email is in one mailbox here")),
        };
        let mut keywords = BTreeSet::new();
        for (k, v) in e.get("keywords").and_then(Value::as_object).into_iter().flatten() {
            if v.as_bool() == Some(true) {
                keywords.insert(keyword(k).ok_or_else(|| SetError::invalid_properties(&["keywords"], format!("{k} can't be a keyword")))?);
            }
        }
        Ok((mailbox, keywords))
    }

    async fn email_set(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let old = self.check_state(args).await?;
        let s = set_args(args, self.limits)?;
        let mut out = Outcome::default();
        for (cid, e) in s.create {
            match self.create_email(&e).await {
                Ok(meta) => {
                    self.created.insert(cid.clone(), meta.id.clone());
                    out.created.insert(cid, json!({ "id": meta.id, "blobId": meta.blob_id, "threadId": meta.thread_id, "size": meta.size }));
                }
                Err(e) => drop(out.not_created.insert(cid, e.to_json())),
            }
        }
        for (id, update) in s.update {
            let id = self.resolve(&id).unwrap_or(id);
            match self.update_email(&id, &update).await {
                Ok(()) => drop(out.updated.insert(id, Value::Null)),
                Err(e) => drop(out.not_updated.insert(id, e.to_json())),
            }
        }
        for id in s.destroy {
            let id = self.resolve(&id).unwrap_or(id);
            match self.store.destroy_email(&id).await {
                Ok(()) => out.destroyed.push(id),
                Err(e) => drop(out.not_destroyed.insert(id, e.to_json())),
            }
        }
        let new = self.store.state().await?;
        Ok(out.response(&self.account, &old, &new))
    }

    async fn create_email(&mut self, e: &Map<String, Value>) -> Result<Meta, SetError> {
        let (mailbox, keywords) = self.placed(e)?;
        let mut blobs = HashMap::new();
        let mut missing = Vec::new();
        for id in build::blobs(e) {
            match self.store.blob(&id).await {
                Ok(Some(b)) => drop(blobs.insert(id, b)),
                _ => missing.push(id),
            }
        }
        if !missing.is_empty() {
            return Err(SetError::blob_not_found(missing));
        }
        if blobs.values().map(|b| b.len() as u64).sum::<u64>() > self.limits.max_size_attachments {
            return Err(SetError::new("tooLarge", "Its attachments are too large"));
        }
        let from = e.get("from").and_then(|f| f[0]["email"].as_str()).unwrap_or_default();
        let domain = from.rsplit_once('@').map_or("localhost", |(_, d)| d);
        let unique = self.store.unique();
        let raw = build::message(e, &blobs, self.store.now(), &format!("{unique}@{domain}"), &format!("=_{unique}"))?;
        self.store.append(raw, &mailbox, &keywords).await
    }

    async fn update_email(&mut self, id: &str, update: &Map<String, Value>) -> Result<(), SetError> {
        let meta = self.store.email(&[id.to_string()]).await.map_err(|_| SetError::new("serverFail", "Try again later"))?.into_iter().next().ok_or_else(SetError::not_found)?;
        for key in update.keys() {
            let property = key.split('/').next().unwrap_or_default();
            if property != "keywords" && property != "mailboxIds" {
                return Err(SetError::invalid_properties(&[property], "Only keywords and mailboxIds can change"));
            }
        }
        let mut now = obj(json!({
            "keywords": meta.keywords.iter().map(|k| (k.clone(), json!(true))).collect::<Map<String, Value>>(),
            "mailboxIds": { meta.mailbox_id.clone(): true },
        }));
        // Patches name keywords in any case, and mailboxes by creation id.
        let mut fixed = Map::new();
        for (key, value) in update {
            let key = match key.split_once('/') {
                Some(("keywords", k)) => format!("keywords/{}", keyword(k).ok_or_else(|| SetError::invalid_properties(&["keywords"], format!("{k} can't be a keyword")))?),
                Some(("mailboxIds", m)) => format!("mailboxIds/{}", self.resolve(m).unwrap_or_else(|| m.to_string())),
                _ => key.clone(),
            };
            fixed.insert(key, value.clone());
        }
        patch::apply(&mut now, &fixed)?;
        if let Some(Value::Object(boxes)) = now.get_mut("mailboxIds") {
            let fixed: Map<String, Value> = boxes.iter().map(|(k, v)| (self.resolve(k).unwrap_or_else(|| k.clone()), v.clone())).collect();
            *boxes = fixed;
        }
        let (mailbox, keywords) = self.placed(&now)?;
        let keywords = (keywords != meta.keywords).then_some(keywords);
        let mailbox = (mailbox != meta.mailbox_id).then_some(mailbox);
        if keywords.is_none() && mailbox.is_none() {
            return Ok(());
        }
        self.store.update_email(id, keywords.as_ref(), mailbox.as_deref()).await
    }

    async fn email_import(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let old = self.check_state(args).await?;
        let emails = args.get("emails").and_then(Value::as_object).ok_or_else(|| MethodError::invalid_arguments("emails is an object"))?;
        if emails.len() > self.limits.max_objects_in_set as usize {
            return Err(MethodError::request_too_large());
        }
        let (mut created, mut not_created) = (Map::new(), Map::new());
        for (cid, e) in emails {
            let done = async {
                let e = e.as_object().ok_or_else(|| SetError::invalid_properties(&[], "Each is an object"))?;
                let blob = e.get("blobId").and_then(Value::as_str).ok_or_else(|| SetError::invalid_properties(&["blobId"], "A blob to import is needed"))?;
                let raw = self.store.blob(blob).await.ok().flatten().ok_or_else(|| SetError::blob_not_found(vec![blob.to_string()]))?;
                if email::parse(&raw).is_none() {
                    return Err(SetError::new("invalidEmail", "That isn't an email message"));
                }
                let (mailbox, keywords) = self.placed(e)?;
                self.store.append(raw, &mailbox, &keywords).await
            };
            match done.await {
                Ok(meta) => {
                    self.created.insert(cid.clone(), meta.id.clone());
                    created.insert(cid.clone(), json!({ "id": meta.id, "blobId": meta.blob_id, "threadId": meta.thread_id, "size": meta.size }));
                }
                Err(e) => drop(not_created.insert(cid.clone(), e.to_json())),
            }
        }
        let new = self.store.state().await?;
        let or_null = |m: Map<String, Value>| if m.is_empty() { Value::Null } else { Value::Object(m) };
        Ok(obj(json!({ "accountId": self.account, "oldState": old, "newState": new, "created": or_null(created), "notCreated": or_null(not_created) })))
    }

    async fn snippets(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let filter = args.get("filter").filter(|f| !f.is_null()).map(Filter::parse).transpose()?;
        let wanted = ids(args, "emailIds", self.limits.max_objects_in_get)?.ok_or_else(|| MethodError::invalid_arguments("emailIds is needed"))?;
        let terms = filter.as_ref().map(snippet::terms).unwrap_or_default();
        let metas = self.store.email(&wanted).await?;
        let mut list = Vec::new();
        for m in &metas {
            let raw = self.store.blob(&m.blob_id).await?.unwrap_or_default();
            let (subject, preview) = match email::parse(&raw) {
                Some(p) => {
                    let body: String = p.text_bodies().collect::<Vec<_>>().join("\n");
                    (snippet::subject(p.subject().unwrap_or_default(), &terms), snippet::preview(&body, &terms))
                }
                None => (None, None),
            };
            list.push(json!({ "emailId": m.id, "subject": subject, "preview": preview }));
        }
        let not_found: Vec<&String> = wanted.iter().filter(|w| !metas.iter().any(|m| m.id == **w)).collect();
        Ok(obj(json!({ "accountId": self.account, "list": list, "notFound": if not_found.is_empty() { Value::Null } else { json!(not_found) } })))
    }

    async fn identity_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?;
        let props = properties(args, "properties", |p| IDENTITY_PROPERTIES.contains(&p), &IDENTITY_PROPERTIES, true)?;
        let state = self.store.state().await?;
        let all = self.store.identities().await?;
        let json = |i: &Identity| obj(json!({ "id": i.id, "name": i.name, "email": i.email, "replyTo": null, "bcc": null, "textSignature": "", "htmlSignature": "", "mayDelete": false }));
        let list: Vec<Value> = all.iter().filter(|i| wanted.as_ref().is_none_or(|w| w.contains(&i.id))).map(|i| picked(json(i), &props)).collect();
        let not_found: Vec<String> = wanted.unwrap_or_default().into_iter().filter(|w| !all.iter().any(|i| i.id == *w)).collect();
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": list, "notFound": not_found })))
    }

    async fn refuse_set(&mut self, args: &Map<String, Value>, why: &str) -> Result<Map<String, Value>, MethodError> {
        let old = self.check_state(args).await?;
        let s = set_args(args, self.limits)?;
        let mut out = Outcome::default();
        for (cid, _) in s.create {
            out.not_created.insert(cid, SetError::forbidden(why).to_json());
        }
        for (id, _) in s.update {
            out.not_updated.insert(id, SetError::forbidden(why).to_json());
        }
        for id in s.destroy {
            out.not_destroyed.insert(id, SetError::forbidden(why).to_json());
        }
        Ok(out.response(&self.account, &old, &old))
    }

    async fn submission_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        // Submissions are sent at once, and not kept.
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?.unwrap_or_default();
        let state = self.store.state().await?;
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": [], "notFound": wanted })))
    }

    async fn empty_query(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let state = self.store.state().await?;
        let mut out = obj(json!({ "accountId": self.account, "queryState": state, "canCalculateChanges": false, "position": 0, "ids": [] }));
        if args.get("calculateTotal").and_then(Value::as_bool) == Some(true) {
            out.insert("total".into(), json!(0));
        }
        Ok(out)
    }

    async fn submission_set(&mut self, args: &Map<String, Value>) -> Answers {
        let old = self.check_state(args).await?;
        let s = set_args(args, self.limits)?;
        let mut out = Outcome::default();
        // Each submission made, and its email.
        let mut sent: Vec<(String, String, String)> = Vec::new();
        for (cid, sub) in s.create {
            match self.submit(&sub).await {
                Ok((done, email)) => {
                    self.created.insert(cid.clone(), done.id.clone());
                    out.created.insert(cid.clone(), json!({ "id": done.id, "sendAt": date::utc(done.send_at), "undoStatus": "final" }));
                    sent.push((cid, done.id, email));
                }
                Err(e) => drop(out.not_created.insert(cid, e.to_json())),
            }
        }
        for (id, _) in s.update {
            out.not_updated.insert(id, SetError::new("cannotUnsend", "It was sent at once").to_json());
        }
        for id in s.destroy {
            out.not_destroyed.insert(id, SetError::not_found().to_json());
        }
        let new = self.store.state().await?;
        let mut answers = vec![("EmailSubmission/set".to_string(), out.response(&self.account, &old, &new))];

        // Then, what to do with the emails of those that were sent: one implicit Email/set.
        let email_of = |key: &str| -> Option<String> {
            let key = key.strip_prefix('#').map_or(key, |k| k);
            sent.iter().find(|(cid, id, _)| cid == key || id == key).map(|(_, _, e)| e.clone())
        };
        let mut update = Map::new();
        for (key, patch) in args.get("onSuccessUpdateEmail").and_then(Value::as_object).into_iter().flatten() {
            if let Some(email) = email_of(key) {
                update.insert(email, patch.clone());
            }
        }
        let destroy: Vec<Value> = args.get("onSuccessDestroyEmail").and_then(Value::as_array).into_iter().flatten().filter_map(|k| email_of(k.as_str()?)).map(Value::String).collect();
        if !update.is_empty() || !destroy.is_empty() {
            let email_args = obj(json!({ "accountId": self.account, "update": update, "destroy": destroy }));
            answers.push(("Email/set".to_string(), self.email_set(&email_args).await?));
        }
        Ok(answers)
    }

    async fn submit(&mut self, sub: &Map<String, Value>) -> Result<(Submitted, String), SetError> {
        for key in sub.keys() {
            if !matches!(key.as_str(), "identityId" | "emailId" | "envelope") {
                return Err(SetError::invalid_properties(&[key.as_str()], "This can't be set"));
            }
        }
        let identity_id = sub.get("identityId").and_then(Value::as_str).ok_or_else(|| SetError::invalid_properties(&["identityId"], "Whom it is from is needed"))?;
        let identities = self.store.identities().await.map_err(|_| SetError::new("serverFail", "Try again later"))?;
        let identity = identities.into_iter().find(|i| i.id == identity_id).ok_or_else(|| SetError::invalid_properties(&["identityId"], "No such identity"))?;
        let email_id = sub.get("emailId").and_then(Value::as_str).and_then(|e| self.resolve(e)).ok_or_else(|| SetError::invalid_properties(&["emailId"], "Which email is needed"))?;
        let meta = self.store.email(std::slice::from_ref(&email_id)).await.ok().and_then(|m| m.into_iter().next()).ok_or_else(|| SetError::invalid_properties(&["emailId"], "No such email"))?;
        let raw = self.store.blob(&meta.blob_id).await.ok().flatten().ok_or_else(|| SetError::invalid_properties(&["emailId"], "No such email"))?;
        let (from, to) = match sub.get("envelope").filter(|e| !e.is_null()) {
            Some(env) => {
                let from = env["mailFrom"]["email"].as_str().ok_or_else(|| SetError::invalid_properties(&["envelope"], "mailFrom needs an email"))?.to_string();
                let to: Option<Vec<String>> = env["rcptTo"].as_array().map(|r| r.iter().filter_map(|a| a["email"].as_str().map(String::from)).collect());
                (from, to.ok_or_else(|| SetError::invalid_properties(&["envelope"], "rcptTo is a list"))?)
            }
            None => (identity.email.clone(), build::recipients(&raw)),
        };
        if to.is_empty() {
            return Err(SetError::new("noRecipients", "It is to nobody"));
        }
        let raw = build::without_bcc(&raw);
        let done = self.store.submit(&identity, &meta, raw, &from, &to).await?;
        Ok((done, email_id))
    }

    async fn quota_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?;
        let props = properties(args, "properties", |p| QUOTA_PROPERTIES.contains(&p) || p == "warnLimit" || p == "softLimit" || p == "description", &QUOTA_PROPERTIES, true)?;
        let state = self.store.state().await?;
        let q = self.store.quota().await?;
        let quota = obj(json!({ "id": QUOTA_ID, "resourceType": "octets", "used": q.used, "hardLimit": q.limit, "scope": "account", "name": "Mail", "types": ["Email"], "warnLimit": null, "softLimit": null, "description": null }));
        let want_it = wanted.as_ref().is_none_or(|w| w.iter().any(|i| i == QUOTA_ID));
        let list: Vec<Value> = if want_it { vec![picked(quota, &props)] } else { Vec::new() };
        let not_found: Vec<String> = wanted.unwrap_or_default().into_iter().filter(|w| w != QUOTA_ID).collect();
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": list, "notFound": not_found })))
    }

    async fn vacation_get(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let wanted = ids(args, "ids", self.limits.max_objects_in_get)?;
        let props = properties(args, "properties", |p| VACATION_PROPERTIES.contains(&p), &VACATION_PROPERTIES, true)?;
        let state = self.store.state().await?;
        let v = self.store.vacation().await?;
        let want_it = wanted.as_ref().is_none_or(|w| w.iter().any(|i| i == VACATION_ID));
        let list: Vec<Value> = if want_it { vec![picked(vacation_json(&v), &props)] } else { Vec::new() };
        let not_found: Vec<String> = wanted.unwrap_or_default().into_iter().filter(|w| w != VACATION_ID).collect();
        Ok(obj(json!({ "accountId": self.account, "state": state, "list": list, "notFound": not_found })))
    }

    /// Only `singleton` is there, to update: it can't be made or destroyed.
    async fn vacation_set(&mut self, args: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let old = self.check_state(args).await?;
        let s = set_args(args, self.limits)?;
        let mut out = Outcome::default();
        let singleton = || SetError::new("singleton", "There is only the one").to_json();
        for (cid, _) in s.create {
            out.not_created.insert(cid, singleton());
        }
        for id in s.destroy {
            out.not_destroyed.insert(id, singleton());
        }
        for (id, update) in s.update {
            if id != VACATION_ID {
                out.not_updated.insert(id, SetError::not_found().to_json());
                continue;
            }
            let mut now = vacation_json(&self.store.vacation().await?);
            let done = match crate::pure::patch::apply(&mut now, &update).and_then(|_| vacation_of(&now)) {
                Ok(v) => self.store.set_vacation(v).await,
                Err(e) => Err(e),
            };
            match done {
                Ok(()) => drop(out.updated.insert(id, Value::Null)),
                Err(e) => drop(out.not_updated.insert(id, e.to_json())),
            }
        }
        let new = self.store.state().await?;
        Ok(out.response(&self.account, &old, &new))
    }

    async fn quota_query(&mut self, _: &Map<String, Value>) -> Result<Map<String, Value>, MethodError> {
        let state = self.store.state().await?;
        Ok(obj(json!({ "accountId": self.account, "queryState": state, "canCalculateChanges": false, "position": 0, "ids": [QUOTA_ID] })))
    }
}

/// A push of the account's state, for every kind (RFC 8620 §7.1).
pub fn state_change(account: &str, state: &str) -> Value {
    let changed: Map<String, Value> = Kind::ALL.iter().map(|k| (k.name().to_string(), json!(state))).chain(["EmailDelivery", "VacationResponse"].map(|k| (k.to_string(), json!(state)))).collect();
    json!({ "@type": "StateChange", "changed": { account: changed } })
}
