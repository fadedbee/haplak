//! Email objects (RFC 8621 §4): their properties, read from the message's bytes with
//! mail-parser, and what the store knows of them; and the conditions and sorts of
//! `Email/query`.

use super::date;
use super::error::MethodError;
use super::size::Room;
use mail_parser::{AddressList, HeaderForm, HeaderValue, Headers, Message, MessageParser, MessagePart, PartKind};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// What the store knows of an email, without its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    pub id: String,
    /// The message's bytes, as served. It holds no `_`, which the ids of its parts' blobs add.
    pub blob_id: String,
    pub thread_id: String,
    /// The one mailbox it is in.
    pub mailbox_id: String,
    /// In lower case: `$seen`, `$flagged`, and the rest.
    pub keywords: BTreeSet<String>,
    pub size: u64,
    pub received_at: i64,
}

/// Given when no properties are asked for.
pub const PROPERTIES: [&str; 24] = [
    "id", "blobId", "threadId", "mailboxIds", "keywords", "size", "receivedAt", "messageId", "inReplyTo", "references", "sender", "from", "to", "cc", "bcc", "replyTo", "subject", "sentAt",
    "hasAttachment", "preview", "bodyValues", "textBody", "htmlBody", "attachments",
];

/// The properties that need no bytes.
const META: [&str; 7] = ["id", "blobId", "threadId", "mailboxIds", "keywords", "size", "receivedAt"];

/// Every other property there is, but `header:` ones.
const OTHERS: [&str; 3] = ["headers", "bodyStructure", "references"];

/// A body part's properties, when none are asked for.
pub const BODY_PROPERTIES: [&str; 10] = ["partId", "blobId", "size", "name", "type", "charset", "disposition", "cid", "language", "location"];

const BODY_OTHERS: [&str; 2] = ["headers", "subParts"];

/// Whether `property` is one of an Email's.
pub fn known(property: &str) -> bool {
    PROPERTIES.contains(&property) || OTHERS.contains(&property) || HeaderProperty::parse(property).is_some()
}

pub fn known_body(property: &str) -> bool {
    BODY_PROPERTIES.contains(&property) || BODY_OTHERS.contains(&property) || HeaderProperty::parse(property).is_some()
}

/// Whether any of `properties` needs the message's bytes.
pub fn needs_bytes(properties: &[String]) -> bool {
    properties.iter().any(|p| !META.contains(&p.as_str()))
}

/// `header:Name`, with its form, and whether all of them are wanted, or the last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderProperty {
    pub name: String,
    pub form: Form,
    pub all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Raw,
    Text,
    Addresses,
    GroupedAddresses,
    MessageIds,
    Date,
    Urls,
}

impl HeaderProperty {
    pub fn parse(property: &str) -> Option<HeaderProperty> {
        let mut parts = property.strip_prefix("header:")?.split(':');
        let name = parts.next().filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_graphic() && b != b':'))?;
        let (mut form, mut all) = (Form::Raw, false);
        let rest: Vec<&str> = parts.collect();
        for (i, part) in rest.iter().enumerate() {
            match *part {
                "all" if i + 1 == rest.len() => all = true,
                "asRaw" if i == 0 => form = Form::Raw,
                "asText" if i == 0 => form = Form::Text,
                "asAddresses" if i == 0 => form = Form::Addresses,
                "asGroupedAddresses" if i == 0 => form = Form::GroupedAddresses,
                "asMessageIds" if i == 0 => form = Form::MessageIds,
                "asDate" if i == 0 => form = Form::Date,
                "asURLs" if i == 0 => form = Form::Urls,
                _ => return None,
            }
        }
        Some(HeaderProperty { name: name.to_string(), form, all })
    }
}

/// How bodies are given.
#[derive(Clone, Debug)]
pub struct BodyOptions {
    pub properties: Vec<String>,
    pub text: bool,
    pub html: bool,
    pub all: bool,
    /// Values are cut at this many bytes (0: never).
    pub max_bytes: usize,
}

impl Default for BodyOptions {
    fn default() -> BodyOptions {
        BodyOptions { properties: BODY_PROPERTIES.iter().map(|p| p.to_string()).collect(), text: false, html: false, all: false, max_bytes: 0 }
    }
}

/// A message's bytes, parsed.
pub fn parse(raw: &[u8]) -> Option<Message<'_>> {
    MessageParser::new().parse(raw)
}

/// The properties asked for of an email, from what the store knows of it and its bytes
/// (needed only if [`needs_bytes`] says so). They must fit in `room`, and use it up.
pub fn get(meta: &Meta, message: Option<&Message>, properties: &[String], body: &BodyOptions, room: &mut Room) -> Result<Map<String, Value>, MethodError> {
    let mut out = Map::new();
    for property in properties {
        let value = match property.as_str() {
            "id" => json!(meta.id),
            "blobId" => json!(meta.blob_id),
            "threadId" => json!(meta.thread_id),
            "mailboxIds" => json!({ meta.mailbox_id.clone(): true }),
            "keywords" => Value::Object(meta.keywords.iter().map(|k| (k.clone(), json!(true))).collect()),
            "size" => json!(meta.size),
            "receivedAt" => json!(date::utc(meta.received_at)),
            _ => match message {
                Some(m) => from_message(m, &meta.blob_id, property, body, *room)?,
                None => Value::Null,
            },
        };
        room.take_entry(property, &value)?;
        out.insert(property.clone(), value);
    }
    Ok(out)
}

fn from_message(m: &Message, blob_id: &str, property: &str, body: &BodyOptions, mut room: Room) -> Result<Value, MethodError> {
    let headers = m.headers();
    let one = |p| part(p, blob_id, &body.properties, false, &mut room);
    Ok(match property {
        "messageId" => header(headers, "Message-ID", Form::MessageIds, false),
        "inReplyTo" => header(headers, "In-Reply-To", Form::MessageIds, false),
        "references" => header(headers, "References", Form::MessageIds, false),
        "sender" => header(headers, "Sender", Form::Addresses, false),
        "from" => header(headers, "From", Form::Addresses, false),
        "to" => header(headers, "To", Form::Addresses, false),
        "cc" => header(headers, "Cc", Form::Addresses, false),
        "bcc" => header(headers, "Bcc", Form::Addresses, false),
        "replyTo" => header(headers, "Reply-To", Form::Addresses, false),
        "subject" => header(headers, "Subject", Form::Text, false),
        "sentAt" => header(headers, "Date", Form::Date, false),
        "hasAttachment" => json!(m.has_attachments()),
        "preview" => json!(m.body_preview(256).unwrap_or_default().trim()),
        "headers" => all_headers(headers),
        "bodyStructure" => part(m.root_part(), blob_id, &body.properties, true, &mut room)?,
        "textBody" => Value::Array(m.text_body().map(one).collect::<Result<_, _>>()?),
        "htmlBody" => Value::Array(m.html_body().map(one).collect::<Result<_, _>>()?),
        "attachments" => Value::Array(m.attachments().map(one).collect::<Result<_, _>>()?),
        "bodyValues" => body_values(m, body),
        other => match HeaderProperty::parse(other) {
            Some(h) => header(headers, &h.name, h.form, h.all),
            None => Value::Null,
        },
    })
}

fn addresses(list: Option<AddressList>) -> Value {
    match list {
        Some(list) => Value::Array(list.mailboxes().map(|m| json!({ "name": m.name(), "email": m.address().unwrap_or_default() })).collect()),
        None => Value::Null,
    }
}

fn groups(list: Option<AddressList>) -> Value {
    match list {
        Some(list) => Value::Array(
            list.groups()
                .map(|(name, run)| json!({ "name": name, "addresses": run.map(|m| json!({ "name": m.name(), "email": m.address().unwrap_or_default() })).collect::<Vec<_>>() }))
                .collect(),
        ),
        None => Value::Null,
    }
}

/// The value of one header field, in a form.
fn one(h: &mail_parser::Header, form: Form) -> Value {
    let raw = h.raw_value();
    let raw = raw.strip_suffix(b"\r\n").or_else(|| raw.strip_suffix(b"\n")).unwrap_or(raw);
    match form {
        Form::Raw => json!(String::from_utf8_lossy(raw)),
        Form::Text => match h.parse_as(HeaderForm::Text).value() {
            HeaderValue::Text(t) => json!(t),
            _ => json!(""),
        },
        Form::Addresses => addresses(h.parse_as(HeaderForm::Addresses).value().as_address()),
        Form::GroupedAddresses => groups(h.parse_as(HeaderForm::Addresses).value().as_address()),
        Form::MessageIds => match h.parse_as(HeaderForm::MessageIds).value().as_text_list() {
            Some(ids) if !ids.is_empty() => Value::Array(ids.iter().map(|i| json!(i)).collect()),
            _ => Value::Null,
        },
        Form::Date => h.parse_as(HeaderForm::Date).value().as_datetime().map_or(Value::Null, |d| json!(d.to_rfc3339())),
        Form::Urls => {
            let text = String::from_utf8_lossy(raw);
            let urls: Vec<String> = text.split(',').filter_map(|u| u.trim().strip_prefix('<')?.split_once('>').map(|(u, _)| u.trim().to_string())).collect();
            if urls.is_empty() { Value::Null } else { json!(urls) }
        }
    }
}

/// A header field of `headers`, by name: the last, or all of them.
pub fn header(headers: Headers, name: &str, form: Form, all: bool) -> Value {
    let found: Vec<mail_parser::Header> = headers.all(name).collect();
    if all {
        Value::Array(found.iter().map(|h| one(h, form)).collect())
    } else {
        found.last().map_or(Value::Null, |h| one(h, form))
    }
}

fn all_headers(headers: Headers) -> Value {
    Value::Array(headers.iter().map(|h| json!({ "name": h.raw_name(), "value": one(&h, Form::Raw) })).collect())
}

/// The id of a part's blob: the message's, and the part's number.
pub fn part_blob(blob_id: &str, part: u32) -> String {
    format!("{blob_id}_{part}")
}

/// The message's blob and the part's number, of a part's blob id.
pub fn split_part_blob(blob_id: &str) -> Option<(&str, u32)> {
    let (message, part) = blob_id.split_once('_')?;
    Some((message, part.parse().ok()?))
}

/// A part's decoded bytes.
pub fn part_bytes(m: &Message, id: u32) -> Option<Vec<u8>> {
    let p = m.part(id)?;
    if p.is_multipart() {
        return None;
    }
    Some(p.decoded().into_owned())
}

fn media_type(p: &MessagePart) -> String {
    match p.content_type() {
        Some(ct) => match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub).to_lowercase(),
            None => ct.ctype().to_lowercase(),
        },
        None if p.is_message() => "message/rfc822".into(),
        None => "text/plain".into(),
    }
}

/// A body part (RFC 8621 §4.1.4), with those inside it, if `deep`.
/// `room` is counted as each property is made: a message may have many parts, and each part
/// is asked for as many properties as the client likes.
fn part(p: MessagePart, blob_id: &str, properties: &[String], deep: bool, room: &mut Room) -> Result<Value, MethodError> {
    let multipart = p.is_multipart();
    let within = |room: &mut Room| Ok::<_, MethodError>(Value::Array(p.children().map(|c| part(c, blob_id, properties, true, room)).collect::<Result<_, _>>()?));
    let mut out = Map::new();
    let kind = media_type(&p);
    for property in properties {
        let value = match property.as_str() {
            "partId" if multipart => Value::Null,
            "partId" => json!(p.id().to_string()),
            "blobId" if multipart => Value::Null,
            "blobId" => json!(part_blob(blob_id, p.id())),
            "size" if multipart => json!(0),
            "size" => json!(p.decoded_len()),
            "headers" => all_headers(p.headers()),
            "name" => json!(p.attachment_name()),
            "type" => json!(kind),
            "charset" => match p.content_type().and_then(|c| c.attribute("charset")) {
                Some(c) => json!(c.to_lowercase()),
                None if kind.starts_with("text/") => json!("us-ascii"),
                None => Value::Null,
            },
            "disposition" => p.content_disposition().map_or(Value::Null, |d| json!(d.ctype().to_lowercase())),
            "cid" => json!(p.content_id()),
            "language" => p.content_language().map_or(Value::Null, |l| Value::Array(l.iter().map(|x| json!(x)).collect())),
            "location" => json!(p.content_location()),
            // The parts within count themselves.
            "subParts" if multipart && deep => {
                out.insert(property.clone(), within(room)?);
                continue;
            }
            "subParts" => Value::Null,
            other => match HeaderProperty::parse(other) {
                Some(h) => header(p.headers(), &h.name, h.form, h.all),
                None => continue,
            },
        };
        room.take_entry(property, &value)?;
        out.insert(property.clone(), value);
    }
    if deep && multipart && !out.contains_key("subParts") {
        out.insert("subParts".into(), within(room)?);
    }
    Ok(Value::Object(out))
}

fn body_values(m: &Message, body: &BodyOptions) -> Value {
    let mut ids: Vec<u32> = Vec::new();
    if body.text || body.all {
        ids.extend(m.text_body().map(|p| p.id()));
    }
    if body.html || body.all {
        ids.extend(m.html_body().map(|p| p.id()));
    }
    if body.all {
        ids.extend(m.parts().filter(|p| matches!(p.kind(), PartKind::Text | PartKind::Html)).map(|p| p.id()));
    }
    let mut out = Map::new();
    for id in ids {
        let Some(p) = m.part(id) else { continue };
        if out.contains_key(&id.to_string()) || !matches!(p.kind(), PartKind::Text | PartKind::Html) {
            continue;
        }
        let (text, problems) = p.text_checked().unwrap_or_default();
        let (value, truncated) = cut(&text, body.max_bytes);
        out.insert(id.to_string(), json!({ "value": value, "isEncodingProblem": !problems.is_empty() || p.has_problems(), "isTruncated": truncated }));
    }
    Value::Object(out)
}

/// `text`, cut to at most `max` bytes (0: not cut), at a character's end.
fn cut(text: &str, max: usize) -> (&str, bool) {
    if max == 0 || text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// What a message's text conditions and sorts look at, lower-cased.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Searchable {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    /// Each field's name and text.
    pub headers: Vec<(String, String)>,
    pub has_attachment: bool,
    pub sent_at: Option<i64>,
    /// For sorting: the first name or address of each.
    pub first_from: String,
    pub first_to: String,
    /// The subject without `Re:` and the like.
    pub base_subject: String,
}

/// The most of a body that conditions look at.
const MOST_BODY: usize = 1 << 20;

fn written(list: Option<AddressList>) -> String {
    list.map(|l| l.mailboxes().map(|m| format!("{} <{}>", m.name().unwrap_or_default(), m.address().unwrap_or_default())).collect::<Vec<_>>().join(", ")).unwrap_or_default().to_lowercase()
}

fn first(list: Option<AddressList>) -> String {
    list.and_then(|l| l.first()).map(|m| m.name().filter(|n| !n.is_empty()).or(m.address()).unwrap_or_default().to_lowercase()).unwrap_or_default()
}

/// A subject without the `Re:`, `Fwd:` and `Fw:` at its start, nor `[list]` tags before them.
pub fn base_subject(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_lowercase();
        let stripped = ["re:", "fwd:", "fw:"].iter().find_map(|p| lower.starts_with(p).then(|| s[p.len()..].trim_start()));
        let stripped = stripped.or_else(|| (s.starts_with('[') && s.contains(']')).then(|| s[s.find(']').unwrap() + 1..].trim_start()));
        match stripped {
            Some(rest) if rest.len() < s.len() => s = rest,
            _ => return s.to_string(),
        }
    }
}

pub fn searchable(m: &Message) -> Searchable {
    let h = m.headers();
    let mut body = String::new();
    for text in m.text_bodies() {
        if body.len() > MOST_BODY {
            break;
        }
        body.push_str(&text);
        body.push('\n');
    }
    let subject = h.subject().unwrap_or_default().to_string();
    Searchable {
        from: written(h.from()),
        to: written(h.to()),
        cc: written(h.cc()),
        bcc: written(h.bcc()),
        subject: subject.to_lowercase(),
        body: cut(&body, MOST_BODY).0.to_lowercase(),
        headers: h.iter().map(|f| (f.raw_name().to_lowercase(), match f.parse_as(HeaderForm::Text).value() { HeaderValue::Text(t) => t.to_lowercase(), _ => String::new() })).collect(),
        has_attachment: m.has_attachments(),
        sent_at: h.date().map(|d| d.to_timestamp()),
        first_from: first(h.from()),
        first_to: first(h.to()),
        base_subject: base_subject(&subject).to_lowercase(),
    }
}

/// The conditions an email filter may have.
const CONDITIONS: [&str; 22] = [
    "inMailbox", "inMailboxOtherThan", "before", "after", "minSize", "maxSize", "allInThreadHaveKeyword", "someInThreadHaveKeyword", "noneInThreadHaveKeyword", "hasKeyword", "notKeyword",
    "hasAttachment", "text", "from", "to", "cc", "bcc", "subject", "body", "header", "attachmentName", "attachmentType",
];

/// The conditions that need the message's bytes.
const TEXT_CONDITIONS: [&str; 9] = ["hasAttachment", "text", "from", "to", "cc", "bcc", "subject", "body", "header"];

/// Checks a filter's conditions are all ones known, and offered.
pub fn check_condition(c: &Map<String, Value>) -> Result<(), MethodError> {
    for key in c.keys() {
        if !CONDITIONS.contains(&key.as_str()) || key.starts_with("attachment") {
            return Err(MethodError::unsupported_filter(format!("{key} isn't a condition offered")));
        }
    }
    Ok(())
}

pub fn needs_text(c: &Map<String, Value>) -> bool {
    c.keys().any(|k| TEXT_CONDITIONS.contains(&k.as_str()))
}

fn string<'v>(c: &'v Map<String, Value>, key: &str) -> Result<&'v str, MethodError> {
    c[key].as_str().ok_or_else(|| MethodError::invalid_arguments(format!("{key} is a string")))
}

/// Whether an email meets a condition: `None` if that needs its bytes and none were given.
/// `thread` is every email of its thread.
pub fn test(c: &Map<String, Value>, meta: &Meta, thread: &[&Meta], text: Option<&Searchable>) -> Result<Option<bool>, MethodError> {
    let has = |m: &Meta, k: &str| m.keywords.contains(&k.to_lowercase());
    for (key, value) in c {
        let ok = match key.as_str() {
            "inMailbox" => meta.mailbox_id == string(c, key)?,
            "inMailboxOtherThan" => {
                let ids = value.as_array().ok_or_else(|| MethodError::invalid_arguments("inMailboxOtherThan is a list"))?;
                !ids.iter().any(|i| i.as_str() == Some(&meta.mailbox_id))
            }
            "before" => meta.received_at < date::parse(string(c, key)?).ok_or_else(|| MethodError::invalid_arguments("before is a UTCDate"))?,
            "after" => meta.received_at >= date::parse(string(c, key)?).ok_or_else(|| MethodError::invalid_arguments("after is a UTCDate"))?,
            "minSize" => meta.size >= value.as_u64().ok_or_else(|| MethodError::invalid_arguments("minSize is a number"))?,
            "maxSize" => meta.size < value.as_u64().ok_or_else(|| MethodError::invalid_arguments("maxSize is a number"))?,
            "hasKeyword" => has(meta, string(c, key)?),
            "notKeyword" => !has(meta, string(c, key)?),
            "allInThreadHaveKeyword" => thread.iter().all(|m| has(m, string(c, key).unwrap_or_default())),
            "someInThreadHaveKeyword" => thread.iter().any(|m| has(m, string(c, key).unwrap_or_default())),
            "noneInThreadHaveKeyword" => !thread.iter().any(|m| has(m, string(c, key).unwrap_or_default())),
            _ => {
                let Some(t) = text else { return Ok(None) };
                match key.as_str() {
                    "hasAttachment" => t.has_attachment == value.as_bool().ok_or_else(|| MethodError::invalid_arguments("hasAttachment is true or false"))?,
                    "text" => {
                        let s = string(c, key)?.to_lowercase();
                        [&t.from, &t.to, &t.cc, &t.bcc, &t.subject, &t.body].iter().any(|f| f.contains(&s))
                    }
                    "from" => t.from.contains(&string(c, key)?.to_lowercase()),
                    "to" => t.to.contains(&string(c, key)?.to_lowercase()),
                    "cc" => t.cc.contains(&string(c, key)?.to_lowercase()),
                    "bcc" => t.bcc.contains(&string(c, key)?.to_lowercase()),
                    "subject" => t.subject.contains(&string(c, key)?.to_lowercase()),
                    "body" => t.body.contains(&string(c, key)?.to_lowercase()),
                    "header" => {
                        let parts = value.as_array().filter(|p| (1..=2).contains(&p.len())).ok_or_else(|| MethodError::invalid_arguments("header is [name] or [name, value]"))?;
                        let name = parts[0].as_str().unwrap_or_default().to_lowercase();
                        let want = parts.get(1).and_then(Value::as_str).map(str::to_lowercase);
                        t.headers.iter().any(|(n, v)| *n == name && want.as_ref().is_none_or(|w| v.contains(w)))
                    }
                    _ => return Err(MethodError::unsupported_filter(format!("{key} isn't a condition offered"))),
                }
            }
        };
        if !ok {
            return Ok(Some(false));
        }
    }
    Ok(Some(true))
}

/// The sorts offered.
pub const SORTS: [&str; 9] = ["receivedAt", "size", "from", "to", "subject", "sentAt", "hasKeyword", "allInThreadHaveKeyword", "someInThreadHaveKeyword"];

/// Whether sorting by `property` needs the messages' bytes.
pub fn sort_needs_text(property: &str) -> bool {
    matches!(property, "from" | "to" | "subject" | "sentAt")
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = concat!(
        "From: Ann Smith <ann@example.test>\r\n",
        "To: bob@example.test, \"Cat\" <cat@example.test>\r\n",
        "Subject: =?UTF-8?Q?Caf=C3=A9?= plans\r\n",
        "Date: Fri, 18 Dec 2026 07:18:09 +0100\r\n",
        "Message-ID: <one@example.test>\r\n",
        "References: <a@x> <b@x>\r\n",
        "List-Unsubscribe: <mailto:off@example.test>, <https://example.test/off>\r\n",
        "Content-Type: multipart/mixed; boundary=\"b\"\r\n",
        "\r\n",
        "--b\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "\r\n",
        "Shall we meet at the café?\r\n",
        "--b\r\n",
        "Content-Type: application/pdf; name=map.pdf\r\n",
        "Content-Disposition: attachment; filename=map.pdf\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "\r\n",
        "JVBERi0xLjQK\r\n",
        "--b--\r\n",
    );

    fn meta() -> Meta {
        Meta { id: "E1".into(), blob_id: "B1".into(), thread_id: "T1".into(), mailbox_id: "M1".into(), keywords: ["$seen".to_string()].into(), size: RAW.len() as u64, received_at: 1_797_574_689 }
    }

    fn all(properties: &[&str]) -> Vec<String> {
        properties.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn properties_come_from_the_store_and_the_bytes() {
        let m = parse(RAW.as_bytes()).unwrap();
        let body = BodyOptions { text: true, ..BodyOptions::default() };
        let got = get(&meta(), Some(&m), &all(&PROPERTIES), &body, &mut Room::new(100_000)).unwrap();
        assert_eq!(got["mailboxIds"], json!({"M1": true}));
        assert_eq!(got["keywords"], json!({"$seen": true}));
        assert_eq!(got["receivedAt"], json!("2026-12-18T06:18:09Z"));
        assert_eq!(got["from"], json!([{"name": "Ann Smith", "email": "ann@example.test"}]));
        assert_eq!(got["to"], json!([{"name": null, "email": "bob@example.test"}, {"name": "Cat", "email": "cat@example.test"}]));
        assert_eq!(got["cc"], Value::Null);
        assert_eq!(got["subject"], json!("Café plans"));
        assert_eq!(got["sentAt"], json!("2026-12-18T07:18:09+01:00"));
        assert_eq!(got["messageId"], json!(["one@example.test"]));
        assert_eq!(got["references"], json!(["a@x", "b@x"]));
        assert_eq!(got["inReplyTo"], Value::Null);
        assert_eq!(got["hasAttachment"], json!(true));
        assert_eq!(got["preview"], json!("Shall we meet at the café?"));
        let text = &got["textBody"][0];
        assert_eq!((text["type"].as_str(), text["charset"].as_str()), (Some("text/plain"), Some("utf-8")));
        let id = text["partId"].as_str().unwrap();
        assert_eq!(got["bodyValues"][id]["value"], json!("Shall we meet at the café?"));
        let pdf = &got["attachments"][0];
        assert_eq!((pdf["name"].as_str(), pdf["type"].as_str(), pdf["disposition"].as_str(), pdf["size"].as_u64()), (Some("map.pdf"), Some("application/pdf"), Some("attachment"), Some(9)));
        let (blob, part) = split_part_blob(pdf["blobId"].as_str().unwrap()).unwrap();
        assert_eq!((blob, part_bytes(&m, part).unwrap()), ("B1", b"%PDF-1.4\n".to_vec()));

        let structure = get(&meta(), Some(&m), &all(&["bodyStructure"]), &BodyOptions::default(), &mut Room::new(100_000)).unwrap();
        assert_eq!(get(&meta(), Some(&m), &all(&["bodyStructure"]), &BodyOptions::default(), &mut Room::new(500)).unwrap_err().kind, "requestTooLarge");
        let root = &structure["bodyStructure"];
        assert_eq!((root["type"].as_str(), root["partId"].clone(), root["subParts"].as_array().unwrap().len()), (Some("multipart/mixed"), Value::Null, 2));
    }

    #[test]
    fn header_properties_in_each_form() {
        let m = parse(RAW.as_bytes()).unwrap();
        let wanted = all(&["header:Subject", "header:Subject:asText", "header:to:asAddresses", "header:To:asGroupedAddresses", "header:List-Unsubscribe:asURLs", "header:Date:asDate", "header:X-None", "header:References:asMessageIds:all"]);
        assert!(wanted.iter().all(|w| known(w)));
        let got = get(&meta(), Some(&m), &wanted, &BodyOptions::default(), &mut Room::new(100_000)).unwrap();
        assert_eq!(got["header:Subject"], json!(" =?UTF-8?Q?Caf=C3=A9?= plans"));
        assert_eq!(got["header:Subject:asText"], json!("Café plans"));
        assert_eq!(got["header:to:asAddresses"][1]["email"], json!("cat@example.test"));
        assert_eq!(got["header:To:asGroupedAddresses"][0]["name"], Value::Null);
        assert_eq!(got["header:To:asGroupedAddresses"][0]["addresses"].as_array().unwrap().len(), 2);
        assert_eq!(got["header:List-Unsubscribe:asURLs"], json!(["mailto:off@example.test", "https://example.test/off"]));
        assert_eq!(got["header:Date:asDate"], json!("2026-12-18T07:18:09+01:00"));
        assert_eq!(got["header:X-None"], Value::Null);
        assert_eq!(got["header:References:asMessageIds:all"], json!([["a@x", "b@x"]]));
        for bad in ["header:", "header:To:asNothing", "header:To:all:asText", "nothing"] {
            assert!(!known(bad), "{bad}");
        }
        assert!(!needs_bytes(&all(&["id", "keywords"])) && needs_bytes(&all(&["id", "subject"])));
    }

    #[test]
    fn conditions_and_their_text() {
        let m = parse(RAW.as_bytes()).unwrap();
        let t = searchable(&m);
        assert_eq!((t.first_from.as_str(), t.base_subject.as_str()), ("ann smith", "café plans"));
        let meta = meta();
        let other = Meta { keywords: BTreeSet::new(), ..meta.clone() };
        let thread = [&meta, &other];
        let yes = |c: Value| test(c.as_object().unwrap(), &meta, &thread, Some(&t)).unwrap().unwrap();
        assert!(yes(json!({"inMailbox": "M1", "hasKeyword": "$Seen"})));
        assert!(!yes(json!({"inMailbox": "M1", "notKeyword": "$seen"})));
        assert!(yes(json!({"inMailboxOtherThan": ["M2"], "after": "2026-12-18T00:00:00Z", "before": "2026-12-19T00:00:00Z"})));
        assert!(yes(json!({"someInThreadHaveKeyword": "$seen"})) && !yes(json!({"allInThreadHaveKeyword": "$seen"})));
        assert!(yes(json!({"text": "CAFÉ"})) && yes(json!({"from": "ann@"})) && yes(json!({"to": "cat"})) && yes(json!({"body": "meet"})));
        assert!(!yes(json!({"subject": "meet"})) && yes(json!({"hasAttachment": true})));
        assert!(yes(json!({"header": ["Message-ID"]})) && yes(json!({"header": ["subject", "plans"]})) && !yes(json!({"header": ["X-None"]})));
        assert_eq!(test(json!({"text": "x"}).as_object().unwrap(), &meta, &thread, None).unwrap(), None);
        assert!(check_condition(json!({"attachmentName": "x"}).as_object().unwrap()).is_err());
        assert!(check_condition(json!({"text": "x", "inMailbox": "M1"}).as_object().unwrap()).is_ok());
        assert_eq!(base_subject("Re: [list] Fwd: RE: Hello"), "Hello");
    }
}
