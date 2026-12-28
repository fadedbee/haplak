//! Prints a handshake and a data frame, for `interop/check.py` to check.

use haplak_consensus::pure::frame::{Handshake, Stream};
use haplak_consensus::pure::rng::Rng;
use haplak_consensus::pure::rtt::Stamp;
use haplak_consensus::pure::session::{Entropy, Sessions};

/// A test vector for checking against other implementations: run with
/// `cargo test --test interop_vector -- --ignored --nocapture`, and give
/// its output to `interop/check.py`.  Checked on 2026-11-24 against that
/// script's own implementation of the Noise specification (revision 34),
/// on Python's `cryptography` 43.0.0 (X25519, AES-GCM) and the `zstd`
/// command 1.5: the `init` and `reply` matched byte for byte, both sides
/// derived the same session id, and the data frame decrypted (with its
/// header as additional data) and decompressed to the message's postcard.
#[test]
#[ignore]
fn interop_vector() {
    let node = |me: u16, inc: u32| {
        Sessions::new(
            me,
            3,
            inc,
            "demo",
            b"s3cret",
            Box::new(Rng::from_key(&[me as u64, inc as u64])),
        )
    };
    let hs = |to: &mut Sessions, bytes: &[u8]| {
        to.on_handshake(0, &Handshake::parse(bytes).expect("a handshake"))
    };
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let seed = |me: u64, inc: u64| {
        let mut s = [0u8; 32];
        Rng::from_key(&[me, inc]).fill(&mut s);
        s
    };
    let (mut a, mut b) = (node(0, 4), node(1, 7));
    let init = a.start(0, 1).unwrap();
    let reply = hs(&mut b, &init).unwrap().send.remove(0);
    hs(&mut a, &reply).unwrap();
    let cmd = |seq| haplak_consensus::pure::types::Command {
        id: haplak_consensus::pure::types::CmdId {
            node: 0,
            inc: 4,
            seq,
        },
        key: None,
        text: format!("{{\"PaidIn\":{{\"pence\":{seq}}}}}"),
        items: Vec::new(),
    };
    let msg = haplak_consensus::pure::msg::Msg::Forward {
        cmds: (0..16).map(cmd).collect(),
    };
    let extras = haplak_consensus::pure::frame::Extras {
        promises: vec![(1_764_000_000_000, 41), (1_764_000_000_500, 44)],
        digests: vec![(32, 0x0a0b), (48, 0x1f2e_3d4c_5b6a_7988)],
    };
    let (flags, plain) = haplak_consensus::pure::frame::pack(&extras, &msg);
    let data = a
        .seal(
            0,
            1,
            Stream::Tcp,
            9,
            flags,
            Stamp {
                ts: 123_456_789,
                echo: 987_654,
                held: 3_210,
                clock: 1_764_000_000_000,
            },
            &plain,
        )
        .unwrap();
    println!(
        "{{\"secret\":\"s3cret\",\"cluster\":\"demo\",\"reply_inc\":7,\"stamp\":[123456789,987654,3210,1764000000000],\"promises\":[[1764000000000,41],[1764000000500,44]],\"digests\":[[32,\"0000000000000a0b\"],[48,\"1f2e3d4c5b6a7988\"]],\"init_e\":\"{}\",\"reply_e\":\"{}\",\"init\":\"{}\",\"reply\":\"{}\",\"data\":\"{}\",\"postcard\":\"{}\"}}",
        hex(&seed(0, 4)),
        hex(&seed(1, 7)),
        hex(&init),
        hex(&reply),
        hex(&data),
        hex(&haplak_consensus::pure::codec::encode_binary(&msg))
    );
}
