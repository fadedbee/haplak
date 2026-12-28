//! Messages made from an Email object (RFC 8621 §4.6), as `Email/set` makes drafts; and what
//! `EmailSubmission/set` sends of one (§7.5).

use super::date;
use super::email::{Form, HeaderProperty};
use super::error::SetError;
use base64::Engine;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Properties the server sets, which a client may not.
const SERVER_SET: [&str; 6] = ["id", "blobId", "threadId", "size", "hasAttachment", "preview"];

/// Properties a client may give.
const GIVEN: [&str; 21] = [
    "mailboxIds", "keywords", "receivedAt", "messageId", "inReplyTo", "references", "sender", "from", "to", "cc", "bcc", "replyTo", "subject", "sentAt", "headers", "bodyStructure", "bodyValues",
    "textBody", "htmlBody", "attachments", "header",
];

/// The blobs an Email object's parts are made of.
pub fn blobs(email: &Map<String, Value>) -> Vec<String> {
    fn walk(part: &Value, out: &mut Vec<String>) {
        if let Some(b) = part["blobId"].as_str() {
            out.push(b.to_string());
        }
        for sub in part["subParts"].as_array().into_iter().flatten() {
            walk(sub, out);
        }
    }
    let mut out = Vec::new();
    for key in ["bodyStructure", "textBody", "htmlBody", "attachments"] {
        match &email.get(key) {
            Some(Value::Array(parts)) => parts.iter().for_each(|p| walk(p, &mut out)),
            Some(part) => walk(part, &mut out),
            None => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

fn bad(property: &str, why: &str) -> SetError {
    SetError::invalid_properties(&[property], why)
}

/// Text for a header field: as it is if it can be, else in encoded words (RFC 2047).
fn encoded(text: &str) -> String {
    if text.bytes().all(|b| (0x20..0x7f).contains(&b)) && !text.contains("=?") {
        return text.to_string();
    }
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in text.chars() {
        if chunk.len() + c.len_utf8() > 45 {
            words.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    words.push(chunk);
    words.iter().map(|w| format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(w))).collect::<Vec<_>>().join("\r\n ")
}

fn display_name(name: &str) -> String {
    let atext = |c: char| c.is_ascii_alphanumeric() || " !#$%&'*+-/=?^_`{|}~".contains(c);
    if name.chars().all(atext) {
        name.to_string()
    } else if name.is_ascii() {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        encoded(name)
    }
}

fn no_breaks(property: &str, text: &str) -> Result<(), SetError> {
    if text.contains(['\r', '\n']) { Err(bad(property, "A header field's value can't have a line break")) } else { Ok(()) }
}

fn addresses(property: &str, value: &Value) -> Result<String, SetError> {
    let list = value.as_array().ok_or_else(|| bad(property, "This is a list of addresses"))?;
    let mut all = Vec::new();
    for a in list {
        let email = a["email"].as_str().filter(|e| e.contains('@') && !e.contains(['<', '>', ' ', ','])).ok_or_else(|| bad(property, "Each address needs an email"))?;
        no_breaks(property, email)?;
        match a["name"].as_str().filter(|n| !n.trim().is_empty()) {
            Some(name) => {
                no_breaks(property, name)?;
                all.push(format!("{} <{email}>", display_name(name.trim())));
            }
            None => all.push(email.to_string()),
        }
    }
    Ok(all.join(",\r\n "))
}

fn message_ids(property: &str, value: &Value) -> Result<String, SetError> {
    let ids = value.as_array().ok_or_else(|| bad(property, "This is a list of message identifiers"))?;
    let mut all = Vec::new();
    for id in ids {
        let id = id.as_str().filter(|i| i.contains('@') && !i.contains(['<', '>', ' ']) && i.is_ascii()).ok_or_else(|| bad(property, "Each message identifier is left@right"))?;
        no_breaks(property, id)?;
        all.push(format!("<{id}>"));
    }
    Ok(all.join(" "))
}

/// A header field's value in a form, as it is written.
fn in_form(property: &str, form: Form, value: &Value) -> Result<String, SetError> {
    match form {
        Form::Raw => {
            let raw = value.as_str().ok_or_else(|| bad(property, "This is text"))?;
            no_breaks(property, raw)?;
            if !raw.is_ascii() {
                return Err(bad(property, "A raw value is ASCII"));
            }
            Ok(raw.trim_start().to_string())
        }
        Form::Text => {
            let text = value.as_str().ok_or_else(|| bad(property, "This is text"))?;
            no_breaks(property, text)?;
            Ok(encoded(text))
        }
        Form::Addresses => addresses(property, value),
        Form::MessageIds => message_ids(property, value),
        Form::Date => {
            let at = value.as_str().and_then(date::parse).ok_or_else(|| bad(property, "This is a date"))?;
            Ok(date::rfc5322(at))
        }
        Form::Urls => {
            let urls = value.as_array().ok_or_else(|| bad(property, "This is a list of URLs"))?;
            let urls: Option<Vec<String>> = urls.iter().map(|u| u.as_str().filter(|u| u.is_ascii() && !u.contains(['<', '>', '\r', '\n', ' '])).map(|u| format!("<{u}>"))).collect();
            Ok(urls.ok_or_else(|| bad(property, "Each URL is ASCII"))?.join(", "))
        }
        Form::GroupedAddresses => Err(bad(property, "Groups can't be written here")),
    }
}

/// Body text, normalised to CRLF, and how it is written: as it is if it can be, else
/// quoted-printable.
fn text_body(text: &str) -> (&'static str, Vec<u8>) {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let plain = text.is_ascii() && text.lines().all(|l| l.len() <= 998) && !text.contains('\0');
    if plain {
        return ("7bit", text.replace('\n', "\r\n").into_bytes());
    }
    let mut out = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.extend_from_slice(b"\r\n");
        }
        let bytes = line.as_bytes();
        let mut width = 0;
        for (j, &b) in bytes.iter().enumerate() {
            let last = j + 1 == bytes.len();
            let literal = (b'!'..=b'~').contains(&b) && b != b'=' || (b == b' ' || b == b'\t') && !last;
            let piece = if literal { vec![b] } else { format!("={b:02X}").into_bytes() };
            if width + piece.len() > 75 {
                out.extend_from_slice(b"=\r\n");
                width = 0;
            }
            width += piece.len();
            out.extend_from_slice(&piece);
        }
    }
    ("quoted-printable", out)
}

fn base64_lines(bytes: &[u8]) -> Vec<u8> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut out = Vec::new();
    for chunk in encoded.as_bytes().chunks(76) {
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// A part to write: what a client gave, or what was made of it.
struct Writer<'a> {
    values: Option<&'a Map<String, Value>>,
    blobs: &'a HashMap<String, Vec<u8>>,
    boundary: &'a str,
    made: usize,
}

impl Writer<'_> {
    fn part(&mut self, part: &Value, out: &mut Vec<u8>) -> Result<(), SetError> {
        let property = "bodyStructure";
        let kind = part["type"].as_str().unwrap_or(if part.get("subParts").is_some() { "multipart/mixed" } else { "text/plain" }).to_lowercase();
        if !kind.contains('/') || kind.contains(['\r', '\n', ';', ' ']) {
            return Err(bad(property, "A part's type is type/subtype"));
        }
        let mut fields = Vec::new();
        if let Some(sub) = part["subParts"].as_array() {
            if !kind.starts_with("multipart/") {
                return Err(bad(property, "Only a multipart has parts"));
            }
            self.made += 1;
            let boundary = format!("{}-{}", self.boundary, self.made);
            fields.push(format!("Content-Type: {kind};\r\n boundary=\"{boundary}\""));
            write_fields(out, &fields);
            for s in sub {
                out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
                self.part(s, out)?;
            }
            out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            return Ok(());
        }
        let name = part["name"].as_str();
        let charset = part["charset"].as_str();
        let (encoding, body) = match (part["partId"].as_str(), part["blobId"].as_str()) {
            (Some(id), None) => {
                let value = self.values.and_then(|v| v.get(id)).ok_or_else(|| bad("bodyValues", "A part's partId must be in bodyValues"))?;
                if value["isEncodingProblem"].as_bool() == Some(true) || value["isTruncated"].as_bool() == Some(true) {
                    return Err(bad("bodyValues", "A value to write can't be truncated, nor have an encoding problem"));
                }
                if !kind.starts_with("text/") {
                    return Err(bad(property, "A part from bodyValues is text"));
                }
                let (e, b) = text_body(value["value"].as_str().unwrap_or_default());
                fields.push(format!("Content-Type: {kind}; charset={}", if e == "7bit" { "us-ascii" } else { "utf-8" }));
                (e, b)
            }
            (None, Some(blob)) => {
                let bytes = self.blobs.get(blob).ok_or_else(|| SetError::blob_not_found(vec![blob.to_string()]))?;
                let mut ct = format!("Content-Type: {kind}");
                if let Some(c) = charset.filter(|c| c.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))) {
                    ct.push_str(&format!("; charset={c}"));
                }
                if let Some(n) = name {
                    no_breaks(property, n)?;
                    ct.push_str(&format!(";\r\n name=\"{}\"", encoded(n).replace('"', "")));
                }
                fields.push(ct);
                ("base64", base64_lines(bytes))
            }
            _ => return Err(bad(property, "A part has a partId or a blobId, not both")),
        };
        fields.push(format!("Content-Transfer-Encoding: {encoding}"));
        let disposition = part["disposition"].as_str().map(str::to_lowercase).or_else(|| name.map(|_| "attachment".to_string()));
        if let Some(d) = disposition {
            if !matches!(d.as_str(), "attachment" | "inline") {
                return Err(bad(property, "A disposition is attachment or inline"));
            }
            match name {
                Some(n) => fields.push(format!("Content-Disposition: {d};\r\n filename=\"{}\"", encoded(n).replace('"', ""))),
                None => fields.push(format!("Content-Disposition: {d}")),
            }
        }
        if let Some(cid) = part["cid"].as_str() {
            no_breaks(property, cid)?;
            fields.push(format!("Content-ID: <{}>", cid.trim_matches(['<', '>'])));
        }
        if let Some(l) = part["location"].as_str() {
            no_breaks(property, l)?;
            fields.push(format!("Content-Location: {l}"));
        }
        if let Some(langs) = part["language"].as_array() {
            let langs: Vec<&str> = langs.iter().filter_map(Value::as_str).filter(|l| l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).collect();
            fields.push(format!("Content-Language: {}", langs.join(", ")));
        }
        write_fields(out, &fields);
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&body);
        Ok(())
    }
}

fn write_fields(out: &mut Vec<u8>, fields: &[String]) {
    for f in fields {
        out.extend_from_slice(f.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

/// The body structure for textBody, htmlBody and attachments (RFC 8621 §4.6).
fn structure(email: &Map<String, Value>) -> Result<Value, SetError> {
    let one = |key: &str| -> Result<Option<Value>, SetError> {
        match email.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(parts)) if parts.len() <= 1 => Ok(parts.first().cloned()),
            Some(_) => Err(bad(key, "At most one part")),
        }
    };
    let text = one("textBody")?.map(|mut t| {
        t.as_object_mut().map(|o| o.entry("type").or_insert("text/plain".into()));
        t
    });
    let html = one("htmlBody")?.map(|mut h| {
        h.as_object_mut().map(|o| o.entry("type").or_insert("text/html".into()));
        h
    });
    let attachments: Vec<Value> = email.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    let (inline, attached): (Vec<Value>, Vec<Value>) = attachments.into_iter().partition(|a| a["cid"].is_string() && a["disposition"].as_str() == Some("inline"));
    let html = match (html, inline.is_empty()) {
        (Some(h), false) => Some(serde_json::json!({ "type": "multipart/related", "subParts": ([h].into_iter().chain(inline).collect::<Vec<_>>()) })),
        (h, _) => h,
    };
    let body = match (text, html) {
        (Some(t), Some(h)) => serde_json::json!({ "type": "multipart/alternative", "subParts": [t, h] }),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => serde_json::json!({ "type": "text/plain", "partId": "\0empty" }),
    };
    Ok(match attached.is_empty() {
        true => body,
        false => serde_json::json!({ "type": "multipart/mixed", "subParts": ([body].into_iter().chain(attached).collect::<Vec<_>>()) }),
    })
}

/// A message, from an Email object being made, at `now`, with `message_id` if it gives
/// none, and multipart boundaries beginning with `boundary`. `blobs` holds what the object's
/// parts refer to (see [`blobs`]).
pub fn message(email: &Map<String, Value>, blobs: &HashMap<String, Vec<u8>>, now: i64, message_id: &str, boundary: &str) -> Result<Vec<u8>, SetError> {
    for key in email.keys() {
        if SERVER_SET.contains(&key.as_str()) {
            return Err(bad(key, "The server sets this"));
        }
        if !GIVEN.contains(&key.as_str()) && HeaderProperty::parse(key).is_none() {
            return Err(bad(key, "This isn't an Email property"));
        }
    }
    if email.contains_key("bodyStructure") && ["textBody", "htmlBody", "attachments"].iter().any(|k| email.contains_key(*k)) {
        return Err(bad("bodyStructure", "Either bodyStructure, or textBody, htmlBody and attachments"));
    }
    let mut fields: Vec<String> = Vec::new();
    let mut named = |name: &str, value: String| fields.push(format!("{name}: {value}"));
    let date = match email.get("sentAt") {
        Some(Value::String(s)) => date::parse(s).ok_or_else(|| bad("sentAt", "This is a date"))?,
        _ => now,
    };
    named("Date", date::rfc5322(date));
    for (property, name) in [("from", "From"), ("sender", "Sender"), ("replyTo", "Reply-To"), ("to", "To"), ("cc", "Cc"), ("bcc", "Bcc")] {
        if let Some(v) = email.get(property).filter(|v| !v.is_null()) {
            named(name, addresses(property, v)?);
        }
    }
    if let Some(Value::String(s)) = email.get("subject") {
        no_breaks("subject", s)?;
        named("Subject", encoded(s));
    }
    match email.get("messageId") {
        Some(v) if !v.is_null() => named("Message-ID", message_ids("messageId", v)?),
        _ => named("Message-ID", format!("<{message_id}>")),
    }
    for (property, name) in [("inReplyTo", "In-Reply-To"), ("references", "References")] {
        if let Some(v) = email.get(property).filter(|v| !v.is_null()) {
            named(name, message_ids(property, v)?);
        }
    }
    for (key, value) in email {
        let Some(h) = HeaderProperty::parse(key) else { continue };
        if h.name.to_lowercase().starts_with("content-") {
            return Err(bad(key, "Content fields are given by the body"));
        }
        let values: Vec<&Value> = if h.all { value.as_array().map(|a| a.iter().collect()).unwrap_or_default() } else { vec![value] };
        for v in values {
            named(&h.name, in_form(key, h.form, v)?);
        }
    }
    for h in email.get("headers").and_then(Value::as_array).into_iter().flatten() {
        let (Some(name), Some(value)) = (h["name"].as_str(), h["value"].as_str()) else { return Err(bad("headers", "Each is a name and a value")) };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic() && b != b':') || name.to_lowercase().starts_with("content-") {
            return Err(bad("headers", "A field's name is printable ASCII, and not a Content one"));
        }
        named(name, in_form("headers", Form::Raw, &Value::String(value.to_string()))?);
    }
    fields.push("MIME-Version: 1.0".into());

    let structure = match email.get("bodyStructure") {
        Some(s) => s.clone(),
        None => structure(email)?,
    };
    let mut values = email.get("bodyValues").and_then(Value::as_object).cloned().unwrap_or_default();
    values.insert("\0empty".into(), serde_json::json!({ "value": "" }));
    let mut out = Vec::new();
    write_fields(&mut out, &fields);
    let mut writer = Writer { values: Some(&values), blobs, boundary, made: 0 };
    writer.part(&structure, &mut out)?;
    Ok(out)
}

/// A message with its `Bcc` fields taken out, as it is sent.
pub fn without_bcc(raw: &[u8]) -> Vec<u8> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 2).or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 1)).unwrap_or(raw.len());
    let (head, body) = raw.split_at(end);
    let mut out = Vec::with_capacity(raw.len());
    let mut dropping = false;
    for line in head.split_inclusive(|b| *b == b'\n') {
        let folded = line.first().is_some_and(|b| *b == b' ' || *b == b'\t');
        if !folded {
            dropping = line.len() >= 4 && line[..4].eq_ignore_ascii_case(b"bcc:");
        }
        if !dropping {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(body);
    out
}

/// Whom a message is for, by its `To`, `Cc` and `Bcc` fields: each once.
pub fn recipients(raw: &[u8]) -> Vec<String> {
    let Some(m) = super::email::parse(raw) else { return Vec::new() };
    let h = m.headers();
    let mut all: Vec<String> = Vec::new();
    for list in [h.to(), h.cc(), h.bcc()].into_iter().flatten() {
        for a in list.mailboxes().filter_map(|m| m.address()) {
            if !all.iter().any(|x| x.eq_ignore_ascii_case(a)) {
                all.push(a.to_string());
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn email(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn a_draft_with_text_and_an_attachment() {
        let e = email(json!({
            "mailboxIds": {"M2": true},
            "from": [{"name": "Ann Smith", "email": "ann@example.test"}],
            "to": [{"name": "Zoë", "email": "zoe@example.test"}, {"email": "bob@example.test"}],
            "bcc": [{"email": "cat@example.test"}],
            "subject": "Café?",
            "inReplyTo": ["x@example.test"],
            "header:X-Mailer:asText": "Tests",
            "textBody": [{"partId": "1", "type": "text/plain"}],
            "bodyValues": {"1": {"value": "Shall we meet at the café?\nAt one.\n"}},
            "attachments": [{"blobId": "U1", "type": "application/pdf", "name": "map.pdf"}],
        }));
        assert_eq!(blobs(&e), ["U1"]);
        let made = message(&e, &HashMap::from([("U1".to_string(), b"%PDF-1.4\n".to_vec())]), 1_797_574_689, "new@example.test", "b").unwrap();
        let text = String::from_utf8(made.clone()).unwrap();
        assert!(text.starts_with("Date: Fri, 18 Dec 2026 06:18:09 +0000\r\nFrom: Ann Smith <ann@example.test>\r\n"), "{text}");
        assert!(text.contains("Message-ID: <new@example.test>\r\nIn-Reply-To: <x@example.test>\r\n") && text.contains("X-Mailer: Tests\r\n"), "{text}");
        assert!(text.contains("Content-Type: multipart/mixed;\r\n boundary=\"b-1\""), "{text}");

        // As anyone else reads it.
        let m = super::super::email::parse(&made).unwrap();
        assert_eq!(m.subject(), Some("Café?"));
        assert_eq!(m.to().unwrap().first().unwrap().name(), Some("Zoë"));
        assert_eq!(m.body_text(0).as_deref(), Some("Shall we meet at the café?\r\nAt one.\r\n"));
        let pdf = m.attachments().next().unwrap();
        assert_eq!((pdf.attachment_name(), pdf.decoded().as_ref()), (Some("map.pdf"), &b"%PDF-1.4\n"[..]));

        // What is sent has no Bcc, though she is a recipient.
        assert_eq!(recipients(&made), ["zoe@example.test", "bob@example.test", "cat@example.test"]);
        let sent = without_bcc(&made);
        assert!(!String::from_utf8_lossy(&sent).contains("cat@example.test"));
        assert_eq!(sent.len() + "Bcc: cat@example.test\r\n".len(), made.len());
    }

    #[test]
    fn text_and_html_are_alternatives() {
        let e = email(json!({
            "from": [{"email": "ann@example.test"}],
            "textBody": [{"partId": "t"}],
            "htmlBody": [{"partId": "h"}],
            "bodyValues": {"t": {"value": "Hi"}, "h": {"value": "<p>Hi</p>"}},
        }));
        let made = message(&e, &HashMap::new(), 0, "a@b", "x").unwrap();
        let m = super::super::email::parse(&made).unwrap();
        assert!(m.root_part().is_content_type("multipart", "alternative"));
        assert_eq!((m.body_text(0).as_deref(), m.body_html(0).as_deref()), (Some("Hi"), Some("<p>Hi</p>")));
    }

    #[test]
    fn what_a_client_may_not_give() {
        let ok = json!({"from": [{"email": "ann@example.test"}]});
        assert!(message(&email(ok.clone()), &HashMap::new(), 0, "a@b", "x").is_ok());
        for (extra, property) in [
            (json!({"id": "x"}), "id"),
            (json!({"subject": "a\r\nBcc: x@y"}), "subject"),
            (json!({"to": [{"email": "nobody"}]}), "to"),
            (json!({"header:Content-Type": "text/html"}), "header:Content-Type"),
            (json!({"nothing": 1}), "nothing"),
            (json!({"textBody": [{"partId": "1"}]}), "bodyValues"),
        ] {
            let mut e = email(ok.clone());
            e.extend(email(extra));
            let error = message(&e, &HashMap::new(), 0, "a@b", "x").unwrap_err();
            assert_eq!((error.kind, error.properties.as_slice()), ("invalidProperties", &[property.to_string()][..]));
        }
        let mut e = email(ok);
        e.insert("attachments".into(), json!([{"blobId": "gone"}]));
        assert_eq!(message(&e, &HashMap::new(), 0, "a@b", "x").unwrap_err().kind, "blobNotFound");
    }

    #[test]
    fn long_or_unusual_text_is_quoted_printable() {
        let (e, b) = text_body("naïve = ok \nend");
        assert_eq!(e, "quoted-printable");
        assert_eq!(String::from_utf8(b).unwrap(), "na=C3=AFve =3D ok=20\r\nend");
        let (_, b) = text_body(&"é".repeat(60));
        assert!(String::from_utf8(b).unwrap().split("\r\n").all(|l| l.len() <= 76));
        assert_eq!(encoded("plain"), "plain");
        assert!(encoded("Zoë").starts_with("=?UTF-8?B?"));
        assert_eq!(display_name("Smith, Ann"), "\"Smith, Ann\"");
    }
}
