//! What FETCH serves of a message: its ENVELOPE and BODYSTRUCTURE, from mail-parser's view of
//! it, and the sections of `BODY[...]`.

use imap_codec::imap_types::body::{BasicFields, Body, BodyStructure, Disposition, Language, Location, MultiPartExtensionData, SinglePartExtensionData, SpecificFields};
use imap_codec::imap_types::core::{IString, Literal, NString, Vec1};
use imap_codec::imap_types::envelope::{Address, Envelope};
use imap_codec::imap_types::fetch::{Part, Section};
use mail_parser::{Message, MessageParser, MessagePart, MessageRef};

/// A string, quoted if it can be, else a literal.
fn istring(s: impl AsRef<[u8]>) -> IString<'static> {
    let s = s.as_ref();
    IString::try_from(s.to_vec()).unwrap_or_else(|_| IString::Literal(Literal::unvalidated(s.to_vec())))
}

fn nstring(s: Option<impl AsRef<[u8]>>) -> NString<'static> {
    NString(s.map(istring))
}

/// Bytes, as a literal whatever they are.
pub fn data(bytes: &[u8]) -> NString<'static> {
    NString(Some(IString::Literal(Literal::unvalidated(bytes.to_vec()))))
}

/// Parses a message, which may be anything.
pub fn parse(raw: &[u8]) -> Message<'_> {
    MessageParser::new().parse(raw).unwrap_or_default()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() { char::from(B64[((n >> (18 - 6 * i)) & 63) as usize]) } else { '=' });
        }
    }
    out
}

/// A display name as a header would carry it: encoded (RFC 2047) if it isn't ASCII, as
/// mail-parser has decoded it.
fn encoded(name: &str) -> String {
    if name.is_ascii() { name.to_string() } else { format!("=?utf-8?b?{}?=", base64(name.as_bytes())) }
}

/// A header field's raw value, unfolded and trimmed: `None` if there isn't one.
fn raw_field(headers: &[u8], name: &str) -> Option<String> {
    fields(headers).into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, whole)| {
        let value = &whole[whole.iter().position(|b| *b == b':').map_or(whole.len(), |i| i + 1)..];
        String::from_utf8_lossy(value).replace("\r\n", "").replace('\n', "").trim().to_string()
    })
}

/// A header block's fields: each one's name, and the whole field with its line ends.
pub fn fields(headers: &[u8]) -> Vec<(String, &[u8])> {
    let mut all: Vec<(String, &[u8])> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < headers.len() {
        let end = headers[i..].iter().position(|b| *b == b'\n').map_or(headers.len(), |p| i + p + 1);
        let line = &headers[i..end];
        let blank = line == b"\r\n" || line == b"\n";
        let folded = matches!(line.first(), Some(b' ' | b'\t'));
        if !folded && i > start {
            push_field(&mut all, &headers[start..i]);
            start = i;
        }
        if blank {
            start = end;
            break;
        }
        i = end;
    }
    if i > start {
        push_field(&mut all, &headers[start..i.min(headers.len())]);
    }
    all
}

fn push_field<'a>(all: &mut Vec<(String, &'a [u8])>, field: &'a [u8]) {
    if let Some(colon) = field.iter().position(|b| *b == b':') {
        all.push((String::from_utf8_lossy(&field[..colon]).trim().to_string(), field));
    }
}

fn addresses(list: Option<mail_parser::AddressList<'_>>) -> Vec<Address<'static>> {
    let Some(list) = list else { return Vec::new() };
    let mut all = Vec::new();
    let mailbox = |name: Option<&str>, address: Option<&str>| {
        let address = address.unwrap_or_default();
        let (local, host) = address.rsplit_once('@').unwrap_or((address, ""));
        Address { name: nstring(name.map(encoded)), adl: NString(None), mailbox: nstring(Some(local)), host: nstring((!host.is_empty()).then_some(host)) }
    };
    for (group, run) in list.groups() {
        if let Some(group) = group {
            all.push(Address { name: NString(None), adl: NString(None), mailbox: nstring(Some(encoded(group))), host: NString(None) });
        }
        for m in run {
            all.push(mailbox(m.name(), m.address()));
        }
        if group.is_some() {
            all.push(Address { name: NString(None), adl: NString(None), mailbox: NString(None), host: NString(None) });
        }
    }
    all
}

/// A message's ENVELOPE, from its header (`headers` is the raw header block).
fn envelope_of(m: &MessageRef<'_>, headers: &[u8]) -> Envelope<'static> {
    let from = addresses(m.from());
    let or_from = |list: Vec<Address<'static>>| if list.is_empty() { from.clone() } else { list };
    Envelope {
        date: nstring(raw_field(headers, "Date")),
        subject: nstring(raw_field(headers, "Subject")),
        sender: or_from(addresses(m.sender())),
        reply_to: or_from(addresses(m.reply_to())),
        from: from.clone(),
        to: addresses(m.to()),
        cc: addresses(m.cc()),
        bcc: addresses(m.bcc()),
        in_reply_to: nstring(raw_field(headers, "In-Reply-To")),
        message_id: nstring(raw_field(headers, "Message-ID")),
    }
}

/// A message's ENVELOPE.
pub fn envelope(raw: &[u8]) -> Envelope<'static> {
    let m = parse(raw);
    let root = m.root_part();
    envelope_of(&root.message(), root.raw_headers())
}

fn lines(bytes: &[u8]) -> u32 {
    let n = bytes.iter().filter(|b| **b == b'\n').count();
    (n + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"))) as u32
}

fn parameters(attributes: impl Iterator<Item = (impl AsRef<str>, impl AsRef<str>)>) -> Vec<(IString<'static>, IString<'static>)> {
    attributes.map(|(k, v)| (istring(k.as_ref().to_uppercase()), istring(v.as_ref()))).collect()
}

/// The disposition, language and location that end a part's extension data.
fn disposition(part: &MessagePart<'_>) -> Option<Disposition<'static>> {
    let d = part.content_disposition().map(|d| (istring(d.ctype().to_uppercase()), parameters(d.attributes())));
    let language = part.content_language().map(|l| l.iter().map(istring).collect::<Vec<_>>()).unwrap_or_default();
    let location = nstring(part.content_location());
    Some(Disposition { disposition: d, tail: Some(Language { language, tail: Some(Location { location, extensions: Vec::new() }) }) })
}

fn structure(part: &MessagePart<'_>, extended: bool) -> BodyStructure<'static> {
    let ct = part.content_type();
    if part.is_multipart() {
        let children: Vec<_> = part.children().map(|c| structure(&c, extended)).collect();
        let subtype = ct.and_then(|c| c.subtype()).unwrap_or("mixed").to_uppercase();
        let extension_data = extended.then(|| MultiPartExtensionData { parameter_list: ct.map(|c| parameters(c.attributes())).unwrap_or_default(), tail: disposition(part) });
        // A multipart with no parts (malformed) is shown with one empty text part.
        let bodies = Vec1::try_from(children).unwrap_or_else(|_| Vec1::from(empty_text()));
        return BodyStructure::Multi { bodies, subtype: istring(subtype), extension_data };
    }
    let (ctype, subtype) = match ct {
        Some(c) => (c.ctype().to_uppercase(), c.subtype().unwrap_or("").to_uppercase()),
        None => ("TEXT".into(), "PLAIN".into()),
    };
    let mut params = ct.map(|c| parameters(c.attributes())).unwrap_or_default();
    if ct.is_none() {
        params.push((istring("CHARSET"), istring("us-ascii")));
    }
    let body = part.raw_body();
    let basic = BasicFields {
        parameter_list: params,
        id: nstring(part.content_id().map(|id| format!("<{}>", id.trim_matches(['<', '>'])))),
        description: nstring(part.content_description()),
        content_transfer_encoding: istring(part.content_transfer_encoding().unwrap_or("7BIT").to_uppercase()),
        size: body.len() as u32,
    };
    let specific = match part.nested() {
        Some(nested) if ctype == "MESSAGE" => {
            let root = nested.root_part();
            SpecificFields::Message { envelope: Box::new(envelope_of(&nested, root.raw_headers())), body_structure: Box::new(structure(&root, extended)), number_of_lines: lines(body) }
        }
        _ if ctype == "TEXT" => SpecificFields::Text { subtype: istring(subtype), number_of_lines: lines(body) },
        _ => SpecificFields::Basic { r#type: istring(ctype), subtype: istring(subtype) },
    };
    let extension_data = extended.then(|| SinglePartExtensionData { md5: NString(None), tail: disposition(part) });
    BodyStructure::Single { body: Body { basic, specific }, extension_data }
}

fn empty_text() -> BodyStructure<'static> {
    let basic = BasicFields { parameter_list: Vec::new(), id: NString(None), description: NString(None), content_transfer_encoding: istring("7BIT"), size: 0 };
    BodyStructure::Single { body: Body { basic, specific: SpecificFields::Text { subtype: istring("PLAIN"), number_of_lines: 0 } }, extension_data: None }
}

/// A message's BODYSTRUCTURE, or with `extended` false, its BODY.
pub fn body_structure(raw: &[u8], extended: bool) -> BodyStructure<'static> {
    structure(&parse(raw).root_part(), extended)
}

/// The part that a section's numbers lead to, from a message's root part.
fn find<'m>(root: MessagePart<'m>, numbers: &[u32]) -> Option<MessagePart<'m>> {
    let into = |part: MessagePart<'m>, n: u32| -> Option<MessagePart<'m>> {
        let container = match part.nested() {
            Some(nested) => nested.root_part(),
            None => part,
        };
        if container.is_multipart() {
            container.children().nth(n.checked_sub(1)? as usize)
        } else if n == 1 && !std::ptr::eq(container.raw(), part.raw()) {
            Some(container)
        } else {
            None
        }
    };
    let (first, rest) = numbers.split_first()?;
    let mut part = if root.is_multipart() {
        root.children().nth(first.checked_sub(1)? as usize)?
    } else if *first == 1 {
        root
    } else {
        return None;
    };
    for n in rest {
        part = into(part, *n)?;
    }
    Some(part)
}

/// The header block of the message a part holds (`message/rfc822`), or of the message itself.
fn message_of<'m>(root: MessagePart<'m>, part: Option<&Part>) -> Option<MessagePart<'m>> {
    match part {
        None => Some(root),
        Some(p) => find(root, &numbers(p))?.nested().map(|n| n.root_part()),
    }
}

fn numbers(p: &Part) -> Vec<u32> {
    p.0.as_ref().iter().map(|n| n.get()).collect()
}

/// Only those fields whose names are (or with `not`, aren't) in `names`, with the blank line
/// that ends a header.
fn filtered(headers: &[u8], names: &[String], not: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, field) in fields(headers) {
        if names.iter().any(|n| n.eq_ignore_ascii_case(&name)) != not {
            out.extend_from_slice(field);
            if !field.ends_with(b"\n") {
                out.extend_from_slice(b"\r\n");
            }
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// A section of a message, as `BODY[section]` serves it: empty if there's no such part.
pub fn section(raw: &[u8], section: Option<&Section<'_>>) -> Vec<u8> {
    let Some(section) = section else { return raw.to_vec() };
    let m = parse(raw);
    let root = m.root_part();
    let names = |list: &Vec1<imap_codec::imap_types::core::AString<'_>>| list.as_ref().iter().map(|n| String::from_utf8_lossy(n.as_ref()).into_owned()).collect::<Vec<_>>();
    let found = match section {
        Section::Part(p) => find(root, &numbers(p)).map(|part| part.raw_body().to_vec()),
        Section::Header(p) => message_of(root, p.as_ref()).map(|m| header_block(&m)),
        Section::HeaderFields(p, list) => message_of(root, p.as_ref()).map(|m| filtered(&header_block(&m), &names(list), false)),
        Section::HeaderFieldsNot(p, list) => message_of(root, p.as_ref()).map(|m| filtered(&header_block(&m), &names(list), true)),
        Section::Text(p) => message_of(root, p.as_ref()).map(|m| m.raw_body().to_vec()),
        Section::Mime(p) => find(root, &numbers(p)).map(|part| header_block(&part)),
    };
    found.unwrap_or_default()
}

/// A part's header, with the blank line after it.
fn header_block(part: &MessagePart<'_>) -> Vec<u8> {
    let mut h = part.raw_headers().to_vec();
    if !(h.ends_with(b"\r\n\r\n") || h.ends_with(b"\n\n")) {
        if !(h.is_empty() || h.ends_with(b"\n")) {
            h.extend_from_slice(b"\r\n");
        }
        h.extend_from_slice(b"\r\n");
    }
    h
}

/// The bytes of `<origin.count>`.
pub fn partial(bytes: &[u8], range: Option<(u32, std::num::NonZeroU32)>) -> Vec<u8> {
    match range {
        None => bytes.to_vec(),
        Some((origin, count)) => {
            let start = (origin as usize).min(bytes.len());
            let end = start.saturating_add(count.get() as usize).min(bytes.len());
            bytes[start..end].to_vec()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imap_codec::ResponseCodec;
    use imap_codec::encode::Encoder;
    use imap_codec::imap_types::fetch::MessageDataItem;
    use imap_codec::imap_types::response::{Data, Response};
    use std::num::NonZeroU32;

    const MIXED: &str = "From: =?utf-8?q?J=C3=B6rg?= <jorg@example.com>\r\nTo: undisclosed-recipients:;, Ann <ann@example.org>\r\nSubject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\nDate: Mon, 7 Feb 1994 21:52:25 -0800\r\nMessage-ID: <B27397-0100000@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\npreamble\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello,\r\nthere.\r\n--b1\r\nContent-Type: message/rfc822\r\n\r\nFrom: bob@example.net\r\nSubject: Inner\r\n\r\nInner body.\r\n--b1\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--b1--\r\n";

    fn encoded(item: MessageDataItem<'static>) -> String {
        let response = Response::Data(Data::Fetch { seq: NonZeroU32::new(1).unwrap(), items: Vec1::from(item) });
        String::from_utf8(ResponseCodec::default().encode(&response).dump()).unwrap()
    }

    #[test]
    fn a_message_is_described() {
        let env = encoded(MessageDataItem::Envelope(envelope(MIXED.as_bytes())));
        assert!(env.contains("\"Mon, 7 Feb 1994 21:52:25 -0800\" \"=?utf-8?q?Gr=C3=BC=C3=9Fe?=\""), "{env}");
        assert!(env.contains("((\"=?utf-8?b?SsO2cmc=?=\" NIL \"jorg\" \"example.com\"))"), "{env}");
        assert!(env.contains("((NIL NIL \"undisclosed-recipients\" NIL)(NIL NIL NIL NIL)(\"Ann\" NIL \"ann\" \"example.org\"))"), "{env}");
        assert!(env.contains("NIL \"<B27397-0100000@example.com>\""), "{env}");
        let body = encoded(MessageDataItem::BodyStructure(body_structure(MIXED.as_bytes(), true)));
        assert!(body.contains("(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" 14 2"), "{body}");
        assert!(body.contains("\"MESSAGE\" \"RFC822\" NIL NIL NIL \"7BIT\""), "{body}");
        assert!(body.contains("(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"us-ascii\") NIL NIL \"7BIT\" 11 1"), "{body}");
        assert!(body.contains("\"APPLICATION\" \"PDF\" (\"NAME\" \"a.pdf\") NIL NIL \"BASE64\" 8 NIL (\"ATTACHMENT\" (\"FILENAME\" \"a.pdf\"))"), "{body}");
        assert!(body.contains("\"MIXED\" (\"BOUNDARY\" \"b1\")"), "{body}");
        let plain = encoded(MessageDataItem::Body(body_structure(b"Subject: x\r\n\r\nHi\r\n", false)));
        assert!(plain.ends_with("BODY (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"us-ascii\") NIL NIL \"7BIT\" 4 1))\r\n"), "{plain}");
    }

    #[test]
    fn sections_are_found() {
        let raw = MIXED.as_bytes();
        let part = |n: &[u32]| Part(Vec1::try_from(n.iter().map(|n| NonZeroU32::new(*n).unwrap()).collect::<Vec<_>>()).unwrap());
        let get = |s: Section<'static>| String::from_utf8(section(raw, Some(&s))).unwrap();
        assert_eq!(get(Section::Part(part(&[1]))), "Hello,\r\nthere.");
        assert_eq!(get(Section::Header(Some(part(&[2])))), "From: bob@example.net\r\nSubject: Inner\r\n\r\n");
        assert_eq!(get(Section::Text(Some(part(&[2])))), "Inner body.");
        assert_eq!(get(Section::Part(part(&[2, 1]))), "Inner body.");
        assert_eq!(get(Section::Mime(part(&[3]))), "Content-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\n");
        assert_eq!(get(Section::Part(part(&[4]))), "");
        let fields = vec!["subject".try_into().unwrap(), "MESSAGE-ID".try_into().unwrap()];
        assert_eq!(get(Section::HeaderFields(None, Vec1::try_from(fields).unwrap())), "Subject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\nMessage-ID: <B27397-0100000@example.com>\r\n\r\n");
        assert!(get(Section::Text(None)).starts_with("preamble\r\n--b1\r\n"));
        // A message that isn't multipart is its own part 1.
        assert_eq!(String::from_utf8(section(b"Subject: x\r\n\r\nHi\r\n", Some(&Section::Part(part(&[1]))))).unwrap(), "Hi\r\n");
        assert_eq!(partial(b"0123456789", Some((8, NonZeroU32::new(5).unwrap()))), b"89");
    }
}
