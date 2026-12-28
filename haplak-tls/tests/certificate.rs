//! Reading a certificate, made here with new keys (so not beside the pure code it tests).

use haplak_tls::pure::b64;
use haplak_tls::pure::der::{cert_info, unix_time};
use rcgen::{
    CertificateParams, KeyIdMethod, KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData, SerialNumber,
};

#[test]
fn reads_what_renewal_needs_from_a_certificate() {
    let issuer_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca.key_identifier_method = KeyIdMethod::PreSpecified(vec![0xaa, 0xbb, 0xcc]);
    let issuer = rcgen::Issuer::new(ca, issuer_key);
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut p = CertificateParams::new(vec![
        "www.cluster.example.com".to_string(),
        "node3.cluster.example.com".to_string(),
    ])
    .unwrap();
    p.serial_number = Some(SerialNumber::from_slice(&[0x00, 0x87, 0x65]));
    p.not_before = rcgen::date_time_ymd(2026, 11, 21);
    p.not_after = rcgen::date_time_ymd(2051, 1, 1);
    p.use_authority_key_identifier_extension = true;
    let cert = p.signed_by(&key, &issuer).unwrap();
    let info = cert_info(cert.der()).unwrap();
    assert_eq!(
        info.names,
        ["www.cluster.example.com", "node3.cluster.example.com"]
    );
    assert_eq!(
        (info.not_before, info.not_after),
        (
            unix_time(2026, 11, 21, 0, 0, 0).unwrap(),
            unix_time(2051, 1, 1, 0, 0, 0).unwrap()
        ),
        "UTCTime then GeneralizedTime"
    );
    assert_eq!(info.aki.as_deref(), Some(&[0xaa, 0xbb, 0xcc][..]));
    assert_eq!(info.serial.last(), Some(&0x65));
    assert_eq!(
        info.spki,
        key.subject_public_key_info(),
        "the whole SubjectPublicKeyInfo"
    );
    assert_eq!(
        info.ari_id().unwrap(),
        format!("qrvM.{}", b64::encode(&info.serial))
    );
    assert!(cert_info(&cert.der()[..40]).is_err());
}
