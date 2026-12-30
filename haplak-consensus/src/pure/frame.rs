//! Peer frames.  A signed frame is a JWS (RFC 7515) with a
//! detached, unencoded payload (RFC 7515 appendix F, RFC 7797), so that the
//! payload, the message, travels as plain JSON that can be read in a packet
//! capture.  Encrypted frames, and the handshakes that agree their keys, are
//! binary (see "Binary frames" below).
//!
//! A signed frame is two lines of text:
//!
//! ```text
//! eyJhbGciOiJIUzI1NiIsImI2NCI6ZmFsc2UsImNyaXQiOlsiYjY0Il19..<signature>
//! {"qpx":10,"cluster":"demo","from":1,"to":0,"inc":4,"stream":"udp","ctr":17,"ts":5000,"echo":0,"held":0,"clock":1764000000000,"msg":{"Status":{"len":12}}}
//! ```
//!
//! The first line is a compact JWS whose payload part is empty (detached):
//! BASE64URL(protected header), two dots, BASE64URL(signature).  The
//! protected header is always `{"alg":"HS256","b64":false,"crit":["b64"]}`,
//! and the signature is HMAC-SHA256(secret, line 1's first part ++ "." ++
//! line 2), as RFC 7797 defines for an unencoded payload.  A node drops a
//! frame with any other header, or without a valid signature.
//!
//! The second line, the JWS payload, is
//! the JSON envelope: the format version (`qpx`), the cluster's name, the
//! sender and receiver, the sender's incarnation, the stream (`udp` or
//! `tcp`) and the frame's counter on it, the round-trip timestamps (`ts`,
//! `echo`, `held`: see [`super::rtt`]), the sender's clock (`clock`, in ms:
//! see [`super::clock`]), `last`, only in a node's last frame (see [`GOODBYE`]), its floor promises in force (`promises`, as
//! `[[floor,from],..]`, left out when there are none: see [`super::floor`]),
//! its last few state digests (`digests`, as `[[slots,"16 hex digits"],..]`,
//! left out when it has none: see [`super::digest`]), and the message (see
//! [`super::codec`]).  The signature covers all of it, so a signed frame
//! cannot be moved to another cluster, another receiver or another place in
//! the sender's sequence; the replay window ([`super::replay`]) uses `inc`,
//! `stream` and `ctr` to drop repeats.  The JSON never contains a raw
//! newline, so the first newline always ends line 1.
//!
//! # Binary frames
//!
//! These start with a type byte (1, 2 or 4), so they are never mistaken for
//! a signed frame, which starts with `ey`.  Integers are little-endian.
//!
//! A handshake ([`Handshake`], 72 bytes): the type (1 `init`, 2 `reply`),
//! the format version ([`VERSION`]), two zero bytes, `from` and `to` (two
//! bytes each), the initiator's incarnation (4) and handshake id (8), both
//! copied into the reply, then the Noise message (52 bytes: a public key,
//! the sender's incarnation, encrypted, and a tag).  See
//! [`super::session`].
//!
//! A data frame ([`DataHeader`], 44 bytes, then the ciphertext and a 16-byte
//! AES-GCM tag): the type (4), the format version, flags (bit 0: the
//! payload is zstd-compressed; bit 1: this is the sender's last frame, see
//! [`GOODBYE`]), the stream (0 UDP, 1 TCP), the 12-byte
//! session id, the counter (8), the round-trip timestamps `ts`, `echo`
//! and `held` (4 each: see [`super::rtt`]), and the sender's `clock` (8, in
//! ms: see [`super::clock`]).  The header is the AES-GCM additional
//! data, and the nonce is three zero bytes, the stream and the counter
//! (big-endian).  The session stands for the cluster, sender, receiver and
//! the sender's incarnation, all fixed by its handshake.  The plaintext is
//! the sender's floor promises, its last few state digests, and then the
//! message, as postcard
//! ([`super::codec::encode_binary`]), compressed when that makes it smaller
//! ([`pack`]).

use super::digest::Digest;
use super::floor::Promise;
use super::mac;
use super::msg::Msg;
use super::rtt::Stamp;
use super::types::NodeId;
use serde::{Deserialize, Serialize};

/// The payload format, `qpx` in every frame.
pub const VERSION: u32 = 10;

/// Largest frame accepted over TCP (from peers, and from clients).  The
/// largest legitimate one is a message holding [`MAX_MESSAGE_BYTES`] of
/// commands whose text is all control characters, which JSON writes six
/// bytes each: about 24 MiB.
///
/// [`MAX_MESSAGE_BYTES`]: super::types::MAX_MESSAGE_BYTES
pub const MAX_FRAME: usize = 32 << 20;

/// Before a frame larger than this, a node that has just connected to a peer
/// sends a small one ([`super::link::Link::opener`]), so that the peer can
/// know who is connecting before it reads a large one.
/// A larger first frame is refused, so a node of haplak-consensus 0.4, which
/// doesn't send the small one, can't send this one anything large.
pub const FIRST_FRAME_MAX: usize = 64 << 10;

/// The protected header of a signed frame.
pub const SIGNED_HEADER: &str = r#"{"alg":"HS256","b64":false,"crit":["b64"]}"#;

/// Which counter sequence a frame belongs to.  Each has its own replay
/// window, so frames queued behind a slow TCP connection cannot fall out of
/// the window that busy UDP traffic moves along.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stream {
    #[serde(rename = "udp")]
    Datagram = 0,
    #[serde(rename = "tcp")]
    Tcp = 1,
    /// Files, on a connection of their own (see [`super::bulk`]).
    #[serde(rename = "bulk")]
    Bulk = 2,
}

/// What every data frame carries besides its message: the sender's floor
/// promises in force, and its last few state digests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extras {
    pub promises: Vec<Promise>,
    pub digests: Vec<Digest>,
}

/// A frame's envelope, without its message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub from: NodeId,
    pub to: NodeId,
    pub inc: u32,
    pub stream: Stream,
    /// The sender's count of its frames to `to` on `stream`, from 0 in each incarnation.
    pub ctr: u64,
    /// The round-trip timestamps.
    pub stamp: Stamp,
    /// The sender is stopping, and sends nothing more in this incarnation ([`GOODBYE`]).
    pub last: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeIn {
    qpx: u32,
    cluster: String,
    from: NodeId,
    to: NodeId,
    inc: u32,
    stream: Stream,
    ctr: u64,
    ts: u32,
    echo: u32,
    held: u32,
    clock: u64,
    #[serde(default)]
    last: bool,
    #[serde(default)]
    promises: Vec<Promise>,
    #[serde(default)]
    digests: Vec<(u64, String)>,
    msg: Msg,
}

/// The `"promises":[[floor,from],..],` and `"digests":[[slots,"hex"],..],`
/// parts of an envelope; each left out when there are none.
fn extras_json(e: &Extras) -> String {
    let mut out = String::new();
    if !e.promises.is_empty() {
        let list: Vec<String> = e.promises.iter().map(|(f, l)| format!("[{f},{l}]")).collect();
        out.push_str(&format!(r#""promises":[{}],"#, list.join(",")));
    }
    if !e.digests.is_empty() {
        let list: Vec<String> = e.digests.iter().map(|(s, d)| format!(r#"[{s},"{d:016x}"]"#)).collect();
        out.push_str(&format!(r#""digests":[{}],"#, list.join(",")));
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding (RFC 4648 section 5), as JWS uses it.
pub fn b64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..chunk.len() + 1 {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// The type byte of a handshake `init`.
pub const INIT: u8 = 1;
/// The type byte of a handshake `reply`.
pub const REPLY: u8 = 2;
/// The type byte of a data frame.
pub const DATA: u8 = 4;
/// Bytes of a handshake frame.
pub const HANDSHAKE_LEN: usize = 72;
/// Bytes of a handshake's Noise message: a public key, an incarnation and a tag.
pub const NOISE_LEN: usize = 52;
/// Bytes of a data frame's header.
pub const DATA_HEADER: usize = 44;
/// Bytes of an AES-GCM tag.
pub const TAG_LEN: usize = 16;
/// Bytes of a session id.
pub const SESSION_ID: usize = 12;
/// The data frame flag for a zstd-compressed payload.
pub const COMPRESSED: u8 = 1;
/// The data frame flag for a goodbye: the sender is stopping, and this is its
/// last frame.  A signed frame has `"last":true` instead.
///
/// It marks a frame, rather than being a message, so that it needs no new
/// [`VERSION`]: nodes of haplak-consensus 0.5 drop a frame with a flag or a
/// field that they don't know, and find out from the silence.
pub const GOODBYE: u8 = 2;
/// Payloads this long or longer are compressed, when that makes them smaller.
pub const COMPRESS_FROM: usize = 128;
/// zstd's compression level.
const ZSTD_LEVEL: i32 = 3;

/// A handshake frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handshake {
    /// [`INIT`] or [`REPLY`].
    pub kind: u8,
    pub from: NodeId,
    pub to: NodeId,
    /// The initiator's incarnation.
    pub inc: u32,
    /// The initiator's handshake id, counting up in each incarnation.
    pub hid: u64,
    pub noise: [u8; NOISE_LEN],
}

impl Handshake {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HANDSHAKE_LEN);
        out.extend_from_slice(&[self.kind, VERSION as u8, 0, 0]);
        out.extend_from_slice(&self.from.to_le_bytes());
        out.extend_from_slice(&self.to.to_le_bytes());
        out.extend_from_slice(&self.inc.to_le_bytes());
        out.extend_from_slice(&self.hid.to_le_bytes());
        out.extend_from_slice(&self.noise);
        out
    }

    /// A handshake frame of this version; `None` if `bytes` is not one.
    pub fn parse(bytes: &[u8]) -> Option<Handshake> {
        let b: &[u8; HANDSHAKE_LEN] = bytes.try_into().ok()?;
        if !matches!(b[0], INIT | REPLY) || b[1] != VERSION as u8 || b[2..4] != [0, 0] {
            return None;
        }
        Some(Handshake {
            kind: b[0],
            from: u16::from_le_bytes([b[4], b[5]]),
            to: u16::from_le_bytes([b[6], b[7]]),
            inc: u32::from_le_bytes(b[8..12].try_into().expect("4 bytes")),
            hid: u64::from_le_bytes(b[12..20].try_into().expect("8 bytes")),
            noise: b[20..].try_into().expect("52 bytes"),
        })
    }
}

/// The header of a data frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataHeader {
    pub flags: u8,
    pub stream: Stream,
    pub session: [u8; SESSION_ID],
    pub ctr: u64,
    pub stamp: Stamp,
}

impl DataHeader {
    pub fn encode(&self) -> [u8; DATA_HEADER] {
        let mut out = [0u8; DATA_HEADER];
        out[..4].copy_from_slice(&[DATA, VERSION as u8, self.flags, self.stream as u8]);
        out[4..16].copy_from_slice(&self.session);
        out[16..24].copy_from_slice(&self.ctr.to_le_bytes());
        out[24..28].copy_from_slice(&self.stamp.ts.to_le_bytes());
        out[28..32].copy_from_slice(&self.stamp.echo.to_le_bytes());
        out[32..36].copy_from_slice(&self.stamp.held.to_le_bytes());
        out[36..].copy_from_slice(&self.stamp.clock.to_le_bytes());
        out
    }

    /// The header of a data frame of this version, and the rest of the
    /// frame (ciphertext and tag); `None` if `bytes` is not one.
    pub fn parse(bytes: &[u8]) -> Option<(DataHeader, &[u8])> {
        if bytes.len() < DATA_HEADER + TAG_LEN || bytes[0] != DATA || bytes[1] != VERSION as u8 || bytes[2] & !(COMPRESSED | GOODBYE) != 0 {
            return None;
        }
        let stream = match bytes[3] {
            0 => Stream::Datagram,
            1 => Stream::Tcp,
            2 => Stream::Bulk,
            _ => return None,
        };
        let h = DataHeader {
            flags: bytes[2],
            stream,
            session: bytes[4..16].try_into().expect("12 bytes"),
            ctr: u64::from_le_bytes(bytes[16..24].try_into().expect("8 bytes")),
            stamp: Stamp {
                ts: u32_at(bytes, 24),
                echo: u32_at(bytes, 28),
                held: u32_at(bytes, 32),
                clock: u64::from_le_bytes(bytes[36..44].try_into().expect("8 bytes")),
            },
        };
        Some((h, &bytes[DATA_HEADER..]))
    }

    /// The AES-GCM nonce: three zero bytes, the stream, then the counter.
    pub fn nonce(&self) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[3] = self.stream as u8;
        n[4..].copy_from_slice(&self.ctr.to_be_bytes());
        n
    }
}

fn u32_at(bytes: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 bytes"))
}

/// What kind of frame `bytes` claims to be, from its first byte.
pub fn is_binary(bytes: &[u8]) -> bool {
    matches!(bytes.first(), Some(&(INIT | REPLY | DATA)))
}

/// What a frame carries besides its message, and the message, as the
/// plaintext of a data frame, with its flags: postcard (the promises, the
/// digest, then the message),
/// zstd-compressed if it is at least [`COMPRESS_FROM`] bytes and that makes
/// it smaller.
pub fn pack(extras: &Extras, msg: &Msg) -> (u8, Vec<u8>) {
    let mut plain = postcard::to_allocvec(&(&extras.promises, &extras.digests)).expect("extras serialise");
    plain.extend(super::codec::encode_binary(msg));
    if plain.len() >= COMPRESS_FROM
        && let Ok(packed) = zstd::bulk::compress(&plain, ZSTD_LEVEL)
        && packed.len() < plain.len()
    {
        return (COMPRESSED, packed);
    }
    (0, plain)
}

/// The extras and message in a data frame's plaintext; `None` if it is not one, or if
/// it would decompress to more than [`MAX_FRAME`] bytes.
pub fn unpack(flags: u8, bytes: &[u8]) -> Option<(Extras, Msg)> {
    let split = |plain: &[u8]| {
        let ((promises, digests), rest) = postcard::take_from_bytes::<(Vec<Promise>, Vec<Digest>)>(plain).ok()?;
        Some((Extras { promises, digests }, super::codec::decode_binary(rest)?))
    };
    if flags & COMPRESSED == 0 {
        return split(bytes);
    }
    let size = zstd::zstd_safe::get_frame_content_size(bytes).ok()??;
    if size > MAX_FRAME as u64 {
        return None;
    }
    let plain = zstd::bulk::decompress(bytes, size as usize).ok()?;
    (plain.len() as u64 == size).then_some(())?;
    split(&plain)
}

/// A signature's length in line 1: BASE64URL of 32 bytes.
const SIGNATURE_LEN: usize = 43;

/// Seals and opens one node's frames.
#[derive(Clone, Debug)]
pub struct Framer {
    secret: Vec<u8>,
    cluster: String,
    me: NodeId,
    /// BASE64URL of this node's protected header (they are all the same).
    header: String,
    /// The cluster's name as a JSON string.
    cluster_json: String,
    /// What every frame carries besides its message.
    extras: Extras,
}

/// Which stream a frame of `len` bytes goes on: UDP below `udp_limit`.
pub fn stream_for(len: usize, udp_limit: usize) -> Stream {
    if len < udp_limit { Stream::Datagram } else { Stream::Tcp }
}

impl Framer {
    pub fn new(secret: &[u8], cluster: &str, me: NodeId) -> Framer {
        let header = b64url(SIGNED_HEADER.as_bytes());
        let cluster_json = serde_json::to_string(cluster).expect("strings serialise");
        Framer { secret: secret.to_vec(), cluster: cluster.into(), me, header, cluster_json, extras: Extras::default() }
    }

    /// What every frame sealed from now on carries besides its message
    /// (floor promises only once durable: see [`super::floor`]).
    pub fn set_extras(&mut self, extras: &Extras) {
        self.extras = extras.clone();
    }

    /// The signature part of line 1 for `payload`.
    fn signature(&self, payload: &[u8]) -> String {
        let mut input = Vec::with_capacity(self.header.len() + 1 + payload.len());
        input.extend_from_slice(self.header.as_bytes());
        input.push(b'.');
        input.extend_from_slice(payload);
        b64url(&mac::hmac_sha256(&self.secret, &input))
    }

    /// The JSON envelope around an encoded message (the field order is part
    /// of the documented format).
    fn payload(&self, h: Header, msg_json: &str) -> Vec<u8> {
        let Header { from, to, inc, stream, ctr, stamp, last } = h;
        let stream = match stream {
            Stream::Datagram => "udp",
            Stream::Tcp => "tcp",
            Stream::Bulk => "bulk",
        };
        format!(
            r#"{{"qpx":{VERSION},"cluster":{},"from":{from},"to":{to},"inc":{inc},"stream":"{stream}","ctr":{ctr},"ts":{},"echo":{},"held":{},"clock":{},{}{}"msg":{msg_json}}}"#,
            self.cluster_json,
            stamp.ts,
            stamp.echo,
            stamp.held,
            stamp.clock,
            if last { r#""last":true,"# } else { "" },
            extras_json(&self.extras)
        )
        .into_bytes()
    }

    /// The frame carrying `msg` to `to`.
    pub fn seal(&self, to: NodeId, inc: u32, stream: Stream, ctr: u64, stamp: Stamp, msg: &Msg) -> Vec<u8> {
        self.sign(self.payload(Header { from: self.me, to, inc, stream, ctr, stamp, last: false }, &super::codec::encode(msg)))
    }

    /// As [`Framer::seal`], a datagram marked as the last this node sends ([`GOODBYE`]).
    pub fn seal_last(&self, to: NodeId, inc: u32, ctr: u64, stamp: Stamp, msg: &Msg) -> Vec<u8> {
        self.sign(self.payload(Header { from: self.me, to, inc, stream: Stream::Datagram, ctr, stamp, last: true }, &super::codec::encode(msg)))
    }

    /// The frame carrying `msg` to `to`, on the stream its size calls for
    /// ([`stream_for`]), numbered by that stream's counter in `ctrs`
    /// (indexed by [`Stream`]).  The message is encoded and signed once.
    pub fn seal_for(&self, to: NodeId, inc: u32, ctrs: [u64; 3], stamp: Stamp, msg: &Msg, udp_limit: usize) -> (Stream, Vec<u8>) {
        let json = super::codec::encode(msg);
        let on = |stream: Stream| Header { from: self.me, to, inc, stream, ctr: ctrs[stream as usize], stamp, last: false };
        let udp = self.payload(on(Stream::Datagram), &json);
        let stream = stream_for(self.header.len() + 3 + SIGNATURE_LEN + udp.len(), udp_limit);
        let payload = match stream {
            Stream::Datagram => udp,
            other => self.payload(on(other), &json),
        };
        (stream, self.sign(payload))
    }

    /// Line 1 (header and signature), a newline, then `payload`.
    fn sign(&self, payload: Vec<u8>) -> Vec<u8> {
        let sig = self.signature(&payload);
        let mut out = Vec::with_capacity(self.header.len() + 3 + sig.len() + payload.len());
        out.extend_from_slice(self.header.as_bytes());
        out.extend_from_slice(b"..");
        out.extend_from_slice(sig.as_bytes());
        out.push(b'\n');
        out.extend_from_slice(&payload);
        out
    }

    /// The header and message of a frame for this node in this cluster, if
    /// its signature is valid.
    pub fn open(&self, bytes: &[u8]) -> Option<(Header, Extras, Msg)> {
        let nl = bytes.iter().position(|&b| b == b'\n')?;
        let (line1, payload) = (std::str::from_utf8(&bytes[..nl]).ok()?, &bytes[nl + 1..]);
        let (header, sig) = line1.split_once("..")?;
        if header != self.header {
            return None; // unsigned, another algorithm, or not a frame
        }
        if !mac::ct_eq(self.signature(payload).as_bytes(), sig.as_bytes()) {
            return None;
        }
        let env: EnvelopeIn = serde_json::from_slice(payload).ok()?;
        if env.qpx != VERSION || env.cluster != self.cluster || env.to != self.me {
            return None;
        }
        let stamp = Stamp { ts: env.ts, echo: env.echo, held: env.held, clock: env.clock };
        let mut digests = Vec::with_capacity(env.digests.len());
        for (slots, hex) in env.digests {
            (hex.len() == 16).then_some(())?;
            digests.push((slots, u64::from_str_radix(&hex, 16).ok()?));
        }
        let extras = Extras { promises: env.promises, digests };
        Some((Header { from: env.from, to: env.to, inc: env.inc, stream: env.stream, ctr: env.ctr, stamp, last: env.last }, extras, env.msg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The timestamps of the frames below.
    const S: Stamp = Stamp { ts: 5000, echo: 0, held: 0, clock: 1_764_000_000_000 };

    /// Decodes base64url without padding; `None` if `text` is not that.
    fn b64url_decode(text: &str) -> Option<Vec<u8>> {
        if text.len() % 4 == 1 {
            return None;
        }
        let mut out = Vec::with_capacity(text.len() * 3 / 4);
        for chunk in text.as_bytes().chunks(4) {
            let mut n = 0u32;
            for (i, &c) in chunk.iter().enumerate() {
                n |= (B64.iter().position(|&b| b == c)? as u32) << (18 - 6 * i);
            }
            out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
        }
        // Reject non-canonical encodings (stray bits after the last byte).
        (b64url(&out) == text).then_some(out)
    }

    fn status() -> Msg {
        Msg::Status { len: 12, hello: false }
    }

    #[test]
    fn base64url() {
        // RFC 4648 section 10, without padding.
        for (plain, enc) in [("", ""), ("f", "Zg"), ("fo", "Zm8"), ("foo", "Zm9v"), ("foob", "Zm9vYg"), ("fooba", "Zm9vYmE"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(b64url(plain.as_bytes()), enc);
            assert_eq!(b64url_decode(enc).unwrap(), plain.as_bytes());
        }
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8", "the url-safe alphabet");
        assert_eq!(b64url_decode("Zh"), None, "stray bits");
        assert_eq!(b64url_decode("Z"), None);
        assert_eq!(b64url_decode("Zm9v="), None, "no padding");
    }

    /// The example of RFC 7797 section 4.2: HS256 over the unencoded payload
    /// "$.02", with the key of RFC 7515 appendix A.1.
    #[test]
    fn matches_rfc_7797() {
        let key = b64url_decode("AyM1SysPpbyDfgZld3umj1qzKObwVMkoqQ-EstJQLr_T-1qS0gZH75aKtMN3Yj0iPS4hcgUuTwjAzZr1Z9CAow").unwrap();
        let f = Framer::new(&key, "c", 0);
        assert_eq!(f.header, "eyJhbGciOiJIUzI1NiIsImI2NCI6ZmFsc2UsImNyaXQiOlsiYjY0Il19");
        assert_eq!(f.signature(b"$.02"), "A5dxf2s96_n5FLueVuW1Z_vh161FwXZC4YLPff6dmDY");
    }

    #[test]
    fn reads_as_documented() {
        let bytes = Framer::new(b"k", "demo", 1).seal(0, 4, Stream::Datagram, 17, S, &status());
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(
            text.split_once('\n').unwrap().1,
            r#"{"qpx":10,"cluster":"demo","from":1,"to":0,"inc":4,"stream":"udp","ctr":17,"ts":5000,"echo":0,"held":0,"clock":1764000000000,"msg":{"Status":{"len":12}}}"#
        );
        let signed = String::from_utf8(Framer::new(b"k", "demo", 1).seal(0, 4, Stream::Tcp, 0, S, &status())).unwrap();
        let (line1, line2) = signed.split_once('\n').unwrap();
        assert!(line1.starts_with("eyJhbGciOiJIUzI1NiIsImI2NCI6ZmFsc2UsImNyaXQiOlsiYjY0Il19.."), "{line1}");
        assert_eq!(line1.len(), 56 + 2 + 43, "header, two dots, 32-byte signature");
        assert!(line2.contains(r#""stream":"tcp","ctr":0"#), "{line2}");
        // Commands with newlines and dots stay on line 2.
        let cmd = crate::pure::types::Command::new(crate::pure::types::CmdId { node: 0, inc: 1, seq: 0 }, None, "a.b\nc..d");
        let bytes = Framer::new(b"k", "demo", 0).seal(1, 1, Stream::Tcp, 0, S, &Msg::Forward { cmds: vec![cmd.clone()] });
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(Framer::new(b"k", "demo", 1).open(&bytes).map(|(_, _, m)| m), Some(Msg::Forward { cmds: vec![cmd] }));
    }

    #[test]
    fn the_stream_follows_the_size_and_matches_seal() {
        let f = Framer::new(b"k", "demo", 1);
        let small = status();
        let len = f.seal(0, 4, Stream::Datagram, 7, S, &small).len();
        assert_eq!(f.seal_for(0, 4, [7, 9, 0], S, &small, len + 1), (Stream::Datagram, f.seal(0, 4, Stream::Datagram, 7, S, &small)));
        assert_eq!(f.seal_for(0, 4, [7, 9, 0], S, &small, len), (Stream::Tcp, f.seal(0, 4, Stream::Tcp, 9, S, &small)), "at the limit: TCP");
        // The hand-built envelope is what serde would write.
        let f = Framer::new(b"k", "a \"quoted\" name", 2);
        let bytes = f.seal(1, 3, Stream::Tcp, 5, S, &status());
        let payload: serde_json::Value = serde_json::from_slice(&bytes[bytes.iter().position(|&b| b == b'\n').unwrap() + 1..]).unwrap();
        assert_eq!(payload["cluster"], "a \"quoted\" name");
        assert!(Framer::new(b"k", "a \"quoted\" name", 1).open(&bytes).is_some());
    }

    #[test]
    fn signed_frames_round_trip_and_reject_tampering() {
        let a = Framer::new(b"s3cret", "c", 2);
        let b = Framer::new(b"s3cret", "c", 5);
        let sealed = a.seal(5, 1, Stream::Datagram, 7, S, &status());
        let (h, extras, msg) = b.open(&sealed).expect("opens");
        assert_eq!((h.from, h.to, h.inc, h.stream, h.ctr, extras, msg), (2, 5, 1, Stream::Datagram, 7, Extras::default(), status()));
        assert!(!String::from_utf8_lossy(&sealed).contains("promises") && !String::from_utf8_lossy(&sealed).contains("digests"), "none: left out");
        // Floor promises and the digest ride in the envelope, signed with the rest.
        let mut a = a;
        let extras = Extras { promises: vec![(1_764_000_000_000, 7), (1_764_000_000_500, 9)], digests: vec![(32, 0xcd), (48, 0xab)] };
        a.set_extras(&extras);
        let sealed = a.seal(5, 1, Stream::Datagram, 8, S, &status());
        assert!(String::from_utf8_lossy(&sealed).contains(r#""promises":[[1764000000000,7],[1764000000500,9]],"digests":[[32,"00000000000000cd"],[48,"00000000000000ab"]],"msg""#));
        assert_eq!(b.open(&sealed).map(|(_, e, _)| e), Some(extras));
        // Every byte is covered: changing any one of them is detected.
        for i in 0..sealed.len() {
            let mut forged = sealed.clone();
            forged[i] ^= 1;
            assert_eq!(b.open(&forged), None, "byte {i}");
        }
        assert_eq!(b.open(&sealed[..sealed.len() - 1]), None, "truncated");
        assert_eq!(Framer::new(b"other", "c", 5).open(&sealed), None, "wrong secret");
        assert_eq!(Framer::new(b"s3cret", "d", 5).open(&sealed), None, "wrong cluster");
        assert_eq!(Framer::new(b"s3cret", "c", 4).open(&sealed), None, "wrong receiver");
    }

    #[test]
    fn unsigned_frames_are_refused() {
        let node = Framer::new(b"s", "c", 1);
        let sealed = String::from_utf8(Framer::new(b"s", "c", 0).seal(1, 1, Stream::Datagram, 0, S, &status())).unwrap();
        assert!(node.open(sealed.as_bytes()).is_some());
        let (line1, payload) = sealed.split_once('\n').unwrap();
        let (header, sig) = line1.split_once("..").unwrap();
        // The unsigned header, without a signature or with one, and the signed one without.
        let none = b64url(br#"{"alg":"none","b64":false,"crit":["b64"]}"#);
        for (header, sig) in [(none.as_str(), ""), (&none, sig), (header, ""), (header, "AAAA")] {
            assert_eq!(node.open(format!("{header}..{sig}\n{payload}").as_bytes()), None, "{header}..{sig}");
        }
    }

    #[test]
    fn the_largest_legitimate_frame_fits() {
        use crate::pure::types::{wire_cost, CmdId, Command, Entry, CMD_OVERHEAD, MAX_MESSAGE_BYTES};
        // Four entries of one command each, as large as a fetch reply allows,
        // with text that JSON escapes as \u0001.
        let text = "\u{1}".repeat((MAX_MESSAGE_BYTES / 4) - 2 * CMD_OVERHEAD);
        let id = CmdId { node: NodeId::MAX, inc: u32::MAX, seq: u64::MAX };
        let entry = Entry { at: 0, by: NodeId::MAX, cmds: vec![Command { id, key: None, text, items: Vec::new() }] };
        let cost: usize = (0..4).map(|_| wire_cost(&entry.cmds[0]) + CMD_OVERHEAD).sum();
        assert!(cost <= MAX_MESSAGE_BYTES);
        let msg = Msg::Entries { start: u64::MAX, entries: vec![entry; 4] };
        let len = Framer::new(b"k", &"c".repeat(64), 0).seal(1, u32::MAX, Stream::Tcp, u64::MAX, S, &msg).len();
        assert!(len > 6 * (MAX_MESSAGE_BYTES - 1024) && len < MAX_FRAME, "{len}");
    }

    #[test]
    fn binary_frames_read_as_documented() {
        let hs = Handshake { kind: INIT, from: 0x0102, to: 3, inc: 7, hid: 9, noise: [0xaa; NOISE_LEN] };
        let bytes = hs.encode();
        assert_eq!(bytes.len(), HANDSHAKE_LEN);
        assert_eq!(&bytes[..20], &[1, 10, 0, 0, 2, 1, 3, 0, 7, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(Handshake::parse(&bytes), Some(hs));
        let reply = Handshake { kind: REPLY, ..hs };
        assert_eq!(Handshake::parse(&reply.encode()), Some(reply));
        for (i, v) in [(0, 3), (0, DATA), (1, 3), (2, 1), (3, 1)] {
            let mut bad = bytes.clone();
            bad[i] = v;
            assert_eq!(Handshake::parse(&bad), None, "byte {i} = {v}");
        }
        assert_eq!(Handshake::parse(&bytes[..71]), None);
        assert_eq!(Handshake::parse(&[&bytes[..], &[0]].concat()), None);

        let stamp = Stamp { ts: 0x0a0b0c0d, echo: 7, held: 0x0100, clock: 0x0102_0304_0506_0708 };
        let h = DataHeader { flags: COMPRESSED, stream: Stream::Tcp, session: [5; SESSION_ID], ctr: 0x0102, stamp };
        let mut frame = h.encode().to_vec();
        assert_eq!(frame.len(), DATA_HEADER);
        assert_eq!(&frame[..4], &[DATA, 10, 1, 1]);
        assert_eq!(&frame[16..24], &[2, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&frame[24..36], &[0x0d, 0x0c, 0x0b, 0x0a, 7, 0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(&frame[36..], &[8, 7, 6, 5, 4, 3, 2, 1], "the sender's clock");
        assert_eq!(h.nonce(), [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, 2]);
        assert_eq!(DataHeader::parse(&frame), None, "no room for a tag");
        frame.extend_from_slice(&[0; TAG_LEN]);
        assert_eq!(DataHeader::parse(&frame), Some((h, &[0u8; TAG_LEN][..])));
        for (i, v) in [(0, INIT), (1, 3), (2, 4), (3, 3)] {
            let mut bad = frame.clone();
            bad[i] = v;
            assert_eq!(DataHeader::parse(&bad), None, "byte {i} = {v}");
        }
        frame[2] = COMPRESSED | GOODBYE;
        assert_eq!(DataHeader::parse(&frame).map(|(h, _)| h.flags), Some(3));
        assert!(is_binary(&frame) && is_binary(&bytes));
        assert!(!is_binary(&Framer::new(b"k", "c", 0).seal(1, 1, Stream::Datagram, 0, S, &status())));
    }

    #[test]
    fn payloads_are_compressed_only_when_that_helps() {
        let (flags, small) = pack(&Extras::default(), &status());
        assert_eq!((flags, small.len()), (0, 5), "a heartbeat is five bytes: no promises, no digest, then three");
        assert_eq!(unpack(flags, &small), Some((Extras::default(), status())));
        let extras = Extras { promises: vec![(1_764_000_000_000, 7)], digests: vec![(16, 3), (32, 0x0102_0304_0506_0708)] };
        let (flags, with) = pack(&extras, &status());
        assert_eq!(unpack(flags, &with), Some((extras, status())), "promises and the digest ride before the message");
        let cmd = |seq| crate::pure::types::Command { id: crate::pure::types::CmdId { node: 0, inc: 1, seq }, key: None, text: format!("{{\"PaidIn\":{{\"pence\":{seq}}}}}"), items: Vec::new() };
        let batch = Msg::Forward { cmds: (0..16).map(cmd).collect() };
        let (flags, packed) = pack(&Extras::default(), &batch);
        assert_eq!(flags, COMPRESSED);
        assert!(packed.len() < crate::pure::codec::encode_binary(&batch).len() / 2, "{}", packed.len());
        assert_eq!(unpack(flags, &packed), Some((Extras::default(), batch.clone())));
        assert_eq!(unpack(0, &packed), None, "compressed bytes read as postcard");
        // A payload just past the threshold, of text zstd cannot shrink, is sent as it is.
        let mut rng = crate::pure::rng::Rng::from_key(&[1]);
        let noise: String = (0..130).map(|_| (b'!' + rng.below(90) as u8) as char).collect();
        let msg = Msg::Forward { cmds: vec![crate::pure::types::Command { text: noise, ..cmd(0) }] };
        assert_eq!(pack(&Extras::default(), &msg).0, 0);
        // A payload claiming to decompress past the cap is refused unread.
        let big = zstd::bulk::compress(&vec![0u8; MAX_FRAME + 1], 1).unwrap();
        assert!(big.len() < 4096);
        assert_eq!(unpack(COMPRESSED, &big), None);
        assert_eq!(unpack(COMPRESSED, &[1, 2, 3]), None);
    }

    #[test]
    fn other_versions_and_garbage_are_refused() {
        let f = Framer::new(b"k", "c", 1);
        let good = String::from_utf8(Framer::new(b"k", "c", 0).seal(1, 1, Stream::Datagram, 0, S, &status())).unwrap();
        assert!(f.open(good.as_bytes()).is_some());
        assert_eq!(f.open(good.replace(&format!("\"qpx\":{VERSION}"), "\"qpx\":5").as_bytes()), None, "another version");
        assert_eq!(f.open(good.replace("\"ctr\":0", "\"ctr\":0,\"x\":1").as_bytes()), None, "an unknown field");
        for len in 0..good.len() {
            assert_eq!(f.open(&good.as_bytes()[..len]), None, "{len} bytes");
        }
        assert_eq!(f.open(br#"{"Submit":{"text":"x"}}"#), None, "client JSON is not a frame");
        assert_eq!(f.open(&[0xff, 0xfe, b'\n', b'{']), None);
    }
}
