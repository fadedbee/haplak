//! Just enough DER to read what renewal needs from a certificate: its
//! serial number, validity, public key, DNS names and authority key
//! identifier (the last two make the ARI certificate identifier of RFC
//! 9773).  Also the date arithmetic for X.509 and RFC 3339 times.

use super::b64;

/// What renewal needs to know about a certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertInfo {
    /// The serial number's content octets (as DER has them).
    pub serial: Vec<u8>,
    /// Unix seconds.
    pub not_before: i64,
    pub not_after: i64,
    /// The SubjectPublicKeyInfo, whole (tag and length included).
    pub spki: Vec<u8>,
    /// The subject alternative names of type dNSName, as written.
    pub names: Vec<String>,
    /// The authority key identifier's keyIdentifier, if present.
    pub aki: Option<Vec<u8>>,
}

impl CertInfo {
    /// The ARI certificate identifier (RFC 9773 section 4.1), if the
    /// certificate has an authority key identifier.
    pub fn ari_id(&self) -> Option<String> {
        Some(format!("{}.{}", b64::encode(self.aki.as_ref()?), b64::encode(&self.serial)))
    }
}

/// One TLV.
struct Tlv<'a> {
    tag: u8,
    /// The contents.
    value: &'a [u8],
    /// The whole encoding.
    raw: &'a [u8],
}

struct Reader<'a> {
    b: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b }
    }

    fn done(&self) -> bool {
        self.b.is_empty()
    }

    fn peek(&self) -> Option<u8> {
        self.b.first().copied()
    }

    fn next(&mut self) -> Result<Tlv<'a>, String> {
        let b = self.b;
        let (&tag, rest) = b.split_first().ok_or("DER truncated")?;
        let (&first, rest) = rest.split_first().ok_or("DER truncated")?;
        let (len, rest) = if first < 0x80 {
            (first as usize, rest)
        } else {
            let k = (first & 0x7f) as usize;
            if k == 0 || k > 4 || rest.len() < k {
                return Err("bad DER length".into());
            }
            (rest[..k].iter().fold(0usize, |n, &d| n << 8 | d as usize), &rest[k..])
        };
        if rest.len() < len {
            return Err("DER truncated".into());
        }
        let head = b.len() - rest.len();
        self.b = &rest[len..];
        Ok(Tlv { tag, value: &rest[..len], raw: &b[..head + len] })
    }

    fn expect(&mut self, tag: u8, what: &str) -> Result<Tlv<'a>, String> {
        let t = self.next()?;
        if t.tag != tag {
            return Err(format!("{what}: expected tag {tag:#04x}, found {:#04x}", t.tag));
        }
        Ok(t)
    }
}

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const BOOLEAN: u8 = 0x01;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
/// 2.5.29.17
const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
/// 2.5.29.35
const AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];

/// Reads a DER certificate.
pub fn cert_info(der: &[u8]) -> Result<CertInfo, String> {
    let cert = Reader::new(der).expect(SEQUENCE, "certificate")?;
    let mut tbs = Reader::new(Reader::new(cert.value).expect(SEQUENCE, "tbsCertificate")?.value);
    if tbs.peek() == Some(0xa0) {
        tbs.next()?; // version
    }
    let serial = tbs.expect(INTEGER, "serial")?.value.to_vec();
    tbs.expect(SEQUENCE, "signature algorithm")?;
    tbs.expect(SEQUENCE, "issuer")?;
    let mut validity = Reader::new(tbs.expect(SEQUENCE, "validity")?.value);
    let not_before = x509_time(&validity.next()?)?;
    let not_after = x509_time(&validity.next()?)?;
    tbs.expect(SEQUENCE, "subject")?;
    let spki = tbs.expect(SEQUENCE, "subject public key")?.raw.to_vec();
    let mut info = CertInfo { serial, not_before, not_after, spki, names: Vec::new(), aki: None };
    while !tbs.done() {
        let t = tbs.next()?;
        if t.tag != 0xa3 {
            continue; // unique identifiers
        }
        let mut exts = Reader::new(Reader::new(t.value).expect(SEQUENCE, "extensions")?.value);
        while !exts.done() {
            let mut ext = Reader::new(exts.expect(SEQUENCE, "extension")?.value);
            let oid = ext.expect(OID, "extension id")?.value;
            if ext.peek() == Some(BOOLEAN) {
                ext.next()?;
            }
            let value = ext.expect(OCTET_STRING, "extension value")?.value;
            if oid == SUBJECT_ALT_NAME {
                let mut names = Reader::new(Reader::new(value).expect(SEQUENCE, "subject alternative names")?.value);
                while !names.done() {
                    let n = names.next()?;
                    if n.tag == 0x82 {
                        info.names.push(String::from_utf8_lossy(n.value).into_owned());
                    }
                }
            } else if oid == AUTHORITY_KEY_ID {
                let mut aki = Reader::new(Reader::new(value).expect(SEQUENCE, "authority key identifier")?.value);
                while !aki.done() {
                    let f = aki.next()?;
                    if f.tag == 0x80 {
                        info.aki = Some(f.value.to_vec());
                    }
                }
            }
        }
    }
    Ok(info)
}

fn digits(s: &[u8]) -> Result<i64, String> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return Err(format!("bad time digits {:?}", String::from_utf8_lossy(s)));
    }
    Ok(s.iter().fold(0, |n, d| n * 10 + (d - b'0') as i64))
}

fn x509_time(t: &Tlv) -> Result<i64, String> {
    let v = t.value;
    let (year, rest) = match (t.tag, v.len()) {
        (UTC_TIME, 13) => {
            let yy = digits(&v[..2])?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &v[2..])
        }
        (GENERALIZED_TIME, 15) => (digits(&v[..4])?, &v[4..]),
        _ => return Err("unsupported certificate time".into()),
    };
    if rest[10] != b'Z' {
        return Err("certificate time not in UTC".into());
    }
    let f = |i: usize| digits(&rest[i..i + 2]);
    unix_time(year, f(0)?, f(2)?, f(4)?, f(6)?, f(8)?)
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix seconds of a UTC date and time, checking the fields' ranges.
pub fn unix_time(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64) -> Result<i64, String> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return Err("time out of range".into());
    }
    Ok(days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec)
}

/// Parses an RFC 3339 timestamp (`2025-01-02T03:04:05Z`, with optional
/// fractional seconds and a numeric offset) to unix seconds.
pub fn rfc3339(s: &str) -> Result<i64, String> {
    let b = s.as_bytes();
    let bad = || format!("bad timestamp {s:?}");
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return Err(bad());
    }
    let n = |r: std::ops::Range<usize>| digits(&b[r]).map_err(|_| bad());
    let mut t = unix_time(n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?)?;
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let k = frac.bytes().take_while(u8::is_ascii_digit).count();
        if k == 0 {
            return Err(bad());
        }
        rest = &frac[k..];
    }
    match rest.as_bytes() {
        [b'Z' | b'z'] => {}
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let off = digits(&[*h1, *h2]).map_err(|_| bad())? * 3600 + digits(&[*m1, *m2]).map_err(|_| bad())? * 60;
            t -= if *sign == b'+' { off } else { -off };
        }
        _ => return Err(bad()),
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, KeyIdMethod, KeyPair, PublicKeyData, SerialNumber, PKCS_ECDSA_P256_SHA256};

    #[test]
    fn dates() {
        assert_eq!(unix_time(1970, 1, 1, 0, 0, 0), Ok(0));
        assert_eq!(unix_time(2000, 3, 1, 0, 0, 0), Ok(951_868_800));
        assert_eq!(unix_time(2026, 11, 21, 12, 30, 15), Ok(1_795_264_215));
        assert_eq!(rfc3339("2026-11-21T12:30:15Z"), Ok(1_795_264_215));
        assert_eq!(rfc3339("2026-11-21T12:30:15.123456Z"), Ok(1_795_264_215));
        assert_eq!(rfc3339("2026-11-21T14:30:15+02:00"), Ok(1_795_264_215));
        assert_eq!(rfc3339("2026-11-21T10:00:15-02:30"), Ok(1_795_264_215));
        for bad in ["2026-11-21", "2026-11-21T12:30:15", "2026-13-21T12:30:15Z", "2026-11-21T12:30:15.Z", "x026-11-21T12:30:15Z"] {
            assert!(rfc3339(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_what_renewal_needs_from_a_certificate() {
        let issuer_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.key_identifier_method = KeyIdMethod::PreSpecified(vec![0xaa, 0xbb, 0xcc]);
        let issuer = rcgen::Issuer::new(ca, issuer_key);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut p = CertificateParams::new(vec!["www.cluster.example.com".to_string(), "node3.cluster.example.com".to_string()]).unwrap();
        p.serial_number = Some(SerialNumber::from_slice(&[0x00, 0x87, 0x65]));
        p.not_before = rcgen::date_time_ymd(2026, 11, 21);
        p.not_after = rcgen::date_time_ymd(2051, 1, 1);
        p.use_authority_key_identifier_extension = true;
        let cert = p.signed_by(&key, &issuer).unwrap();
        let info = cert_info(cert.der()).unwrap();
        assert_eq!(info.names, ["www.cluster.example.com", "node3.cluster.example.com"]);
        assert_eq!((info.not_before, info.not_after), (unix_time(2026, 11, 21, 0, 0, 0).unwrap(), unix_time(2051, 1, 1, 0, 0, 0).unwrap()), "UTCTime then GeneralizedTime");
        assert_eq!(info.aki.as_deref(), Some(&[0xaa, 0xbb, 0xcc][..]));
        assert_eq!(info.serial.last(), Some(&0x65));
        assert_eq!(info.spki, key.subject_public_key_info(), "the whole SubjectPublicKeyInfo");
        assert_eq!(info.ari_id().unwrap(), format!("qrvM.{}", b64::encode(&info.serial)));
        assert!(cert_info(&cert.der()[..40]).is_err());
    }
}
