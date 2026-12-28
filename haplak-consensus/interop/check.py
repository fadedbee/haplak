"""Checks haplak-consensus's encryption against an independent implementation of
Noise_NNpsk0_25519_AESGCM_SHA256 (from the Noise specification, revision 34),
built on the `cryptography` package, and decrypts a data frame with it.

Usage (from haplak-consensus/):
    cargo test --test interop_vector -- --ignored --nocapture 2>/dev/null | grep "^{" > /tmp/vector.json
    python3 -I interop/check.py /tmp/vector.json
"""
import hashlib, hmac, json, struct, subprocess, sys
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey, X25519PublicKey
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives import serialization

v = json.load(open(sys.argv[1]))
unhex = bytes.fromhex
raw = serialization.Encoding.Raw, serialization.PublicFormat.Raw

def H(b): return hashlib.sha256(b).digest()
def hm(k, d): return hmac.new(k, d, hashlib.sha256).digest()
def hkdf(ck, ikm, n):  # Noise's HKDF
    t = hm(ck, ikm); out = []; prev = b""
    for i in range(1, n + 1):
        prev = hm(t, prev + bytes([i])); out.append(prev)
    return out

class Sym:
    def __init__(s, prologue):
        name = b"Noise_NNpsk0_25519_AESGCM_SHA256"
        s.h = name if len(name) == 32 else H(name); s.ck = s.h; s.k = None; s.n = 0
        s.mix_hash(prologue)
    def mix_hash(s, d): s.h = H(s.h + d)
    def mix_key(s, ikm): s.ck, k = hkdf(s.ck, ikm, 2); s.k, s.n = k, 0
    def mix_key_and_hash(s, ikm):
        s.ck, th, k = hkdf(s.ck, ikm, 3); s.mix_hash(th); s.k, s.n = k, 0
    def nonce(s): return b"\0" * 4 + struct.pack(">Q", s.n)
    def enc(s, p):
        c = AESGCM(s.k).encrypt(s.nonce(), p, s.h); s.n += 1; s.mix_hash(c); return c
    def dec(s, c):
        p = AESGCM(s.k).decrypt(s.nonce(), c, s.h); s.n += 1; s.mix_hash(c); return p

# The pre-shared key: HKDF-SHA256 (RFC 5869) of the secret, empty salt.
prk = hm(b"\0" * 32, v["secret"].encode())
psk = hm(prk, b"haplak-consensus noise psk" + b"\x01")

init, reply = unhex(v["init"]), unhex(v["reply"])
kind, ver, _, frm, to, inc, hid = struct.unpack("<BBHHHIQ", init[:20])
assert (kind, ver) == (1, 9), (kind, ver)
cl = v["cluster"].encode()
prologue = b"haplak-consensus" + bytes([ver]) + struct.pack("<H", len(cl)) + cl + struct.pack("<HHIQ", frm, to, inc, hid)

ie = X25519PrivateKey.from_private_bytes(unhex(v["init_e"]))
re = X25519PrivateKey.from_private_bytes(unhex(v["reply_e"]))
ie_pub, re_pub = ie.public_key().public_bytes(*raw), re.public_key().public_bytes(*raw)

# Initiator, message 1: psk, e, payload (its incarnation).
a = Sym(prologue)
a.mix_key_and_hash(psk)
a.mix_hash(ie_pub); a.mix_key(ie_pub)
msg1 = ie_pub + a.enc(struct.pack("<I", inc))
assert msg1 == init[20:], "init differs"

# Responder reads it, and writes message 2: e, ee, payload.
b = Sym(prologue)
b.mix_key_and_hash(psk)
e = init[20:52]; b.mix_hash(e); b.mix_key(e)
assert b.dec(init[52:]) == struct.pack("<I", inc)
b.mix_hash(re_pub); b.mix_key(re_pub)
b.mix_key(re.exchange(X25519PublicKey.from_public_bytes(e)))
msg2 = re_pub + b.enc(struct.pack("<I", v["reply_inc"]))
assert reply[:20] == bytes([2, 9, 0, 0]) + struct.pack("<HHIQ", to, frm, inc, hid), "reply header"
assert msg2 == reply[20:], "reply differs"

# The initiator reads it; both split.
a.mix_hash(reply[20:52]); a.mix_key(reply[20:52])
a.mix_key(ie.exchange(X25519PublicKey.from_public_bytes(reply[20:52])))
assert a.dec(reply[52:]) == struct.pack("<I", v["reply_inc"])
assert a.h == b.h and a.ck == b.ck
k1, k2 = hkdf(a.ck, b"", 2)
session = a.h[:12]

# The data frame: a 44-byte header (with the round-trip timestamps ts, echo
# and held, and the sender's clock in ms), ciphertext, tag; AES-256-GCM with
# the header as AAD.
d = unhex(v["data"])
t, ver, flags, stream = d[:4]
assert (t, ver, stream) == (4, 9, 1) and d[4:16] == session, "data header"
ctr = struct.unpack("<Q", d[16:24])[0]
ts, echo, held, clock = struct.unpack("<IIIQ", d[24:44])
assert [ts, echo, held, clock] == v["stamp"], "stamp"
nonce = b"\0\0\0" + bytes([stream]) + struct.pack(">Q", ctr)
plain = AESGCM(k1).decrypt(nonce, d[44:], d[:44])
if flags & 1:
    plain = subprocess.run(["zstd", "-d", "-c"], input=plain, capture_output=True, check=True).stdout

# The plaintext: the sender's floor promises (postcard: a varint count, then
# each floor and slot as varints), its state digest, then the message.
def varint(b, i):
    n = shift = 0
    while True:
        n |= (b[i] & 0x7f) << shift; shift += 7; i += 1
        if b[i - 1] < 0x80: return n, i
count, i = varint(plain, 0)
promises = []
for _ in range(count):
    floor, i = varint(plain, i); slot, i = varint(plain, i); promises.append([floor, slot])
assert promises == v["promises"], "promises"
# Then the last few state digests: a varint count, then each slots and digest as varints.
count2, i = varint(plain, i)
digests = []
for _ in range(count2):
    slots, i = varint(plain, i); dg, i = varint(plain, i); digests.append([slots, f"{dg:016x}"])
assert digests == v["digests"], "digests"
assert plain[i:] == unhex(v["postcard"]), "payload"
print(f"OK: init and reply match byte for byte; session id {session.hex()}; "
      f"data frame (ctr {ctr}, stamp {ts}/{echo}/{held}/{clock}, {len(d)} bytes, flags {flags}) decrypts and decompresses to "
      f"{count} floor promises, {count2} digests and the {len(plain) - i}-byte postcard message")
