//! Translation and locale-aware formatting: [`I18n`] holds every locale's
//! catalogue (Project Fluent) and formatters (ICU4X), and a [`Lang`] is
//! one viewer's locale and time zone, which renders [`Message`]s, numbers,
//! amounts and times.
//!
//! Catalogues are `locales/{locale}/*.ftl` files in each crate, embedded
//! by [`catalogue!`](crate::catalogue) (which checks at build time that
//! every locale has the same messages).  A regional variant (`en-US`)
//! may define only the messages that differ from another locale of its
//! language (`en-GB`): it borrows the rest from that locale.  An app's [`I18n`] combines its
//! own with haplak-view's and any library's; each crate prefixes its keys
//! (haplak-view's are `view-*`), and a key defined twice is an error.
//!
//! Pure: the catalogues and ICU4X's data are compiled in.

use fixed_decimal::{Decimal, Sign};
use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::types::FluentNumber;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use icu_calendar::{Date, Gregorian};
use icu_datetime::FixedCalendarDateTimeFormatter;
use icu_datetime::fieldsets::{YMD, YMDT};
use icu_decimal::DecimalFormatter;
use icu_locale_core::Locale;
use icu_time::{DateTime, Time};
use intl_memoizer::Memoizable;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use haplak_message::{Arg, Message, Money};
use std::collections::BTreeSet;
use std::sync::Arc;
use unic_langid::LanguageIdentifier;

/// One crate's catalogue files: `(locale, path, source)`, made by
/// [`catalogue!`](crate::catalogue).
#[derive(Clone, Copy, Debug)]
pub struct Catalogue(pub &'static [(&'static str, &'static str, &'static str)]);

/// haplak-view's own messages (its components, errors and language names).
pub const CATALOGUE: Catalogue = haplak_view_macros::catalogue!();

/// Every locale's messages and formatters.
pub struct I18n {
    locales: Vec<Arc<LocaleData>>,
    default: usize,
}

struct LocaleData {
    tag: String,
    rtl: bool,
    bundle: FluentBundle<FluentResource>,
    /// The messages' keys (a bundle can't list them).
    keys: BTreeSet<String>,
    decimal: DecimalFormatter,
    datetime: FixedCalendarDateTimeFormatter<Gregorian, YMDT>,
    date: FixedCalendarDateTimeFormatter<Gregorian, YMD>,
    /// The locale's digits, 0 to 9.
    digits: [char; 10],
    group: char,
    decimal_sep: char,
    minus: String,
}

/// Scripts written right to left.
const RTL: &[&str] = &["ar", "fa", "he", "ur", "yi", "ps", "sd", "ug", "dv"];

impl I18n {
    /// The locales in `catalogues` (each crate's, haplak-view's included), with
    /// `default` the one used when nothing else matches, and for messages a
    /// locale lacks.  Fails on a file that doesn't parse, a key defined
    /// twice, or a locale ICU4X can't format.
    pub fn new(catalogues: &[Catalogue], default: &str) -> Result<I18n, String> {
        I18n::with_numbering(catalogues, default, &[])
    }

    /// As [`new`](Self::new), with some locales' numbering systems chosen:
    /// `("ar", "arab")` gives Arabic-Indic digits (١٢٣) in place of ICU4X's
    /// Latin ones for `ar`.
    pub fn with_numbering(catalogues: &[Catalogue], default: &str, numbering: &[(&str, &str)]) -> Result<I18n, String> {
        let mut tags: Vec<&str> = Vec::new();
        for c in catalogues {
            for (l, _, _) in c.0 {
                if !tags.contains(l) {
                    tags.push(l);
                }
            }
        }
        let default = tags.iter().position(|t| *t == default).ok_or_else(|| format!("no catalogue has the default locale {default}"))?;
        let mut locales = Vec::new();
        for tag in &tags {
            let mut files = Vec::new();
            for c in catalogues {
                files.extend(c.0.iter().filter(|(l, _, _)| l == tag).map(|(_, p, s)| (*p, *s)));
            }
            let nu = numbering.iter().find(|(t, _)| t == tag).map(|(_, n)| *n);
            locales.push(Arc::new(LocaleData::new(tag, nu, &files)?));
        }
        Ok(I18n { locales, default })
    }

    /// Only the locales in `tags` (and the default, always): an app offers the languages
    /// its own messages are written in, not every one a library it uses has.
    pub fn only(mut self, tags: &[&str]) -> I18n {
        let default = self.locales[self.default].tag.clone();
        self.locales.retain(|l| l.tag == default || tags.contains(&l.tag.as_str()));
        self.default = self.locales.iter().position(|l| l.tag == default).unwrap_or(0);
        self
    }

    /// Only haplak-view's own messages, in British English: what an app with
    /// no catalogues gets.
    pub fn builtin() -> I18n {
        I18n::new(&[CATALOGUE], "en-GB").expect("haplak-view's own catalogue builds")
    }

    /// The locales, the default first.
    pub fn locales(&self) -> Vec<&str> {
        let mut v = vec![self.locales[self.default].tag.as_str()];
        v.extend(self.locales.iter().enumerate().filter(|(i, _)| *i != self.default).map(|(_, l)| l.tag.as_str()));
        v
    }

    pub fn default_locale(&self) -> &str {
        &self.locales[self.default].tag
    }

    /// The locale to use: `chosen` (the user's or the session's) if it is
    /// one of ours, else the best match for `accept_language` (an HTTP
    /// header's value), else the default.
    pub fn negotiate(&self, chosen: Option<&str>, accept_language: Option<&str>) -> &str {
        if let Some(i) = chosen.and_then(|c| self.find(c)) {
            return &self.locales[i].tag;
        }
        let mut wanted: Vec<(f32, &str)> = accept_language
            .unwrap_or("")
            .split(',')
            .filter_map(|part| {
                let mut it = part.split(';');
                let tag = it.next()?.trim();
                let q = it.find_map(|p| p.trim().strip_prefix("q=")).map_or(Some(1.0), |q| q.parse().ok())?;
                (!tag.is_empty() && tag != "*" && q > 0.0).then_some((q, tag))
            })
            .collect();
        wanted.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, w) in wanted {
            if let Some(i) = self.find(w) {
                return &self.locales[i].tag;
            }
        }
        self.default_locale()
    }

    /// Ours that matches `tag`: exactly, else by language (`fr-CA` → `fr`,
    /// `en` → `en-GB`), ignoring case.
    fn find(&self, tag: &str) -> Option<usize> {
        let lower = tag.to_ascii_lowercase();
        let lang = |t: &str| t.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
        self.locales.iter().position(|l| l.tag.to_ascii_lowercase() == lower).or_else(|| {
            let want = lang(tag);
            // The default first, so `en` finds `en-GB` before any other English.
            let d = &self.locales[self.default];
            if lang(&d.tag) == want { Some(self.default) } else { self.locales.iter().position(|l| lang(&l.tag) == want) }
        })
    }

    /// `locale` (one of [`locales`](Self::locales), else the default), in
    /// time zone `zone`.
    pub fn lang(&self, locale: &str, zone: TimeZone) -> Lang {
        let i = self.find(locale).unwrap_or(self.default);
        let parent = self.parent(i).map(|p| self.locales[p].clone());
        Lang { data: self.locales[i].clone(), parent, fallback: self.locales[self.default].clone(), zone }
    }

    /// The locale a regional variant (`en-US`) borrows messages from: the
    /// one of its language without a region (`en`), else the one with the
    /// most messages (`en-GB`), if it has more than the variant.  `None` for
    /// a locale without a region.
    fn parent(&self, i: usize) -> Option<usize> {
        let tag = &self.locales[i].tag;
        if !tag.contains(['-', '_']) {
            return None;
        }
        let lang = |t: &str| t.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
        let kin: Vec<usize> = (0..self.locales.len()).filter(|&j| j != i && lang(&self.locales[j].tag) == lang(tag)).collect();
        if let Some(&bare) = kin.iter().find(|&&j| !self.locales[j].tag.contains(['-', '_'])) {
            return Some(bare);
        }
        let most = kin.into_iter().max_by_key(|&j| self.locales[j].keys.len())?;
        (self.locales[most].keys.len() > self.locales[i].keys.len()).then_some(most)
    }

    /// Where the locales' messages differ (for a test): keys the default
    /// has and another lacks (and its variant's parent too), and the
    /// reverse.  [`catalogue!`](crate::catalogue!) already checks this
    /// within one crate.
    pub fn gaps(&self) -> Vec<String> {
        let d = &self.locales[self.default];
        let dk = &d.keys;
        let mut out = Vec::new();
        for (i, l) in self.locales.iter().enumerate() {
            let k = &l.keys;
            let borrowed = self.parent(i).map(|p| &self.locales[p].keys);
            out.extend(dk.difference(k).filter(|m| !borrowed.is_some_and(|b| b.contains(*m))).map(|m| format!("{} lacks {m}", l.tag)));
            out.extend(k.difference(dk).map(|m| format!("{} has {m}, which {} lacks", l.tag, d.tag)));
        }
        out
    }
}

/// The ICU4X locale for a tag.
fn icu_locale(tag: &str) -> Result<Locale, String> {
    tag.parse::<Locale>().map_err(|e| format!("{tag}: {e}"))
}

/// Formats as a string (ICU4X's results are `Writeable`).
fn written(w: impl writeable::Writeable) -> String {
    w.write_to_string().into_owned()
}

impl LocaleData {
    fn new(tag: &str, numbering: Option<&str>, files: &[(&str, &str)]) -> Result<LocaleData, String> {
        // Fluent's number hook sees only the bundle's language, so a chosen
        // numbering system rides in it as a variant (`ar-nuarab`).
        let with_nu = match numbering {
            Some(nu) => format!("{tag}-nu{nu}"),
            None => tag.to_string(),
        };
        let langid: LanguageIdentifier = with_nu.parse().map_err(|e| format!("{with_nu}: {e}"))?;
        let rtl = RTL.contains(&langid.language.as_str());
        let mut bundle = FluentBundle::new_concurrent(vec![langid]);
        // Isolation marks keep a placeable's direction from mixing with the
        // text around it, which only right-to-left text needs.
        bundle.set_use_isolating(rtl);
        bundle.set_formatter(Some(fluent_number));
        let mut keys = BTreeSet::new();
        for (path, src) in files {
            let res = FluentResource::try_new(src.to_string()).map_err(|(_, e)| format!("{path}: {e:?}"))?;
            for e in res.entries() {
                if let fluent_syntax::ast::Entry::Message(m) = e {
                    keys.insert(m.id.name.to_string());
                }
            }
            bundle.add_resource(res).map_err(|e| format!("{path}: {e:?}"))?;
        }
        let locale = icu_locale(&match numbering {
            Some(nu) => format!("{tag}-u-nu-{nu}"),
            None => tag.to_string(),
        })?;
        let decimal = DecimalFormatter::try_new(locale.clone().into(), Default::default()).map_err(|e| format!("{tag}: {e}"))?;
        let datetime = FixedCalendarDateTimeFormatter::try_new(locale.clone().into(), YMD::medium().with_time_hms()).map_err(|e| format!("{tag}: {e}"))?;
        let date = FixedCalendarDateTimeFormatter::try_new(locale.into(), YMD::medium()).map_err(|e| format!("{tag}: {e}"))?;
        let one = |d: Decimal| written(decimal.format(&d));
        let mut digits = ['0'; 10];
        for (i, d) in digits.iter_mut().enumerate() {
            *d = one(Decimal::from(i as u32)).chars().next().unwrap_or('0');
        }
        // 1000 → "1,000" (the group separator after the first digit), and
        // 1.5 → "1.5".
        let group = one(Decimal::from(1000)).chars().nth(1).unwrap_or(',');
        let mut half = Decimal::from(15);
        half.multiply_pow10(-1);
        let decimal_sep = one(half).chars().nth(1).unwrap_or('.');
        let minus = one(Decimal::from(-1)).replace(digits[1], "");
        Ok(LocaleData { tag: tag.to_string(), rtl, bundle, keys, decimal, datetime, date, digits, group, decimal_sep, minus })
    }
}

/// Fluent's formatter for numbers: the locale's digits and grouping.
fn fluent_number(v: &FluentValue, m: &intl_memoizer::concurrent::IntlLangMemoizer) -> Option<String> {
    let FluentValue::Number(FluentNumber { value, .. }) = v else { return None };
    m.with_try_get::<Decimals, _, _>((), |d| written(d.0.format(&Decimal::from(*value as i64)))).ok()
}

struct Decimals(DecimalFormatter);

impl Memoizable for Decimals {
    type Args = ();
    type Error = String;

    fn construct(lang: LanguageIdentifier, _: ()) -> Result<Self, String> {
        let nu = lang.variants().find_map(|v| v.as_str().strip_prefix("nu").map(str::to_string));
        let mut plain = lang.clone();
        plain.clear_variants();
        let locale = icu_locale(&match nu {
            Some(nu) => format!("{plain}-u-nu-{nu}"),
            None => plain.to_string(),
        })?;
        DecimalFormatter::try_new(locale.into(), Default::default()).map(Decimals).map_err(|e| e.to_string())
    }
}

/// The largest whole number up to which an `f64` holds every one: 2^53.
const EXACT_IN_F64: u64 = 1 << 53;

/// A whole number of any integer type: what [`Lang::number`] takes.
pub trait WholeNumber {
    /// Whether it is below zero, and its size without its sign.
    fn sign_and_size(self) -> (bool, u128);
}

macro_rules! whole_number {
    ($($t:ty),*; $($s:ty),*) => {
        $(impl WholeNumber for $t {
            fn sign_and_size(self) -> (bool, u128) {
                (false, self as u128)
            }
        })*
        $(impl WholeNumber for $s {
            fn sign_and_size(self) -> (bool, u128) {
                (self < 0, self.unsigned_abs() as u128)
            }
        })*
    };
}
whole_number!(u8, u16, u32, u64, u128, usize; i8, i16, i32, i64, i128, isize);

/// A viewer's locale and time zone: renders messages, numbers, amounts
/// and times for them.  Cheap to clone.
#[derive(Clone)]
pub struct Lang {
    data: Arc<LocaleData>,
    /// The locale a regional variant borrows from (`en-GB` for `en-US`).
    parent: Option<Arc<LocaleData>>,
    fallback: Arc<LocaleData>,
    zone: TimeZone,
}

impl std::fmt::Debug for Lang {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lang({}, {})", self.data.tag, self.zone.iana_name().unwrap_or("UTC"))
    }
}

impl Default for Lang {
    /// British English, in UTC, with haplak-view's own messages only.
    fn default() -> Lang {
        static BUILTIN: std::sync::LazyLock<I18n> = std::sync::LazyLock::new(I18n::builtin);
        BUILTIN.lang("en-GB", TimeZone::UTC)
    }
}

impl Lang {
    /// The locale's tag (`en-GB`), for `<html lang>`.
    pub fn tag(&self) -> &str {
        &self.data.tag
    }

    /// `rtl` or `ltr`, for `<html dir>`.
    pub fn dir(&self) -> &'static str {
        if self.data.rtl { "rtl" } else { "ltr" }
    }

    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// The zone's name (`Europe/London`), or `UTC`.
    pub fn zone_name(&self) -> &str {
        self.zone.iana_name().unwrap_or("UTC")
    }

    /// The same locale in another time zone.
    pub fn in_zone(&self, zone: TimeZone) -> Lang {
        Lang { zone, ..self.clone() }
    }

    /// The message's text in this locale (else in the locale it borrows
    /// from, for a regional variant, else in the default; its key if no
    /// locale has it).
    pub fn t(&self, m: &Message) -> String {
        let mut args = FluentArgs::new();
        for (name, a) in &m.args {
            let v: FluentValue = match a {
                Arg::Text(s) => s.clone().into(),
                // Fluent's numbers are `f64`s, which round a larger one.
                Arg::Int(n) if n.unsigned_abs() > EXACT_IN_F64 => self.number(*n).into(),
                Arg::Int(n) => (*n).into(),
                Arg::Money(money) => self.money(*money).into(),
                Arg::Time(t) => self.time(*t).into(),
                Arg::Date(t) => self.date(*t).into(),
                Arg::Message(inner) => self.t(inner).into(),
            };
            args.set(name.to_string(), v);
        }
        for data in [Some(&self.data), self.parent.as_ref(), Some(&self.fallback)].into_iter().flatten() {
            if let Some(pattern) = data.bundle.get_message(&m.key).and_then(|msg| msg.value()) {
                let mut errors = Vec::new();
                return data.bundle.format_pattern(pattern, Some(&args), &mut errors).into_owned();
            }
        }
        m.key.to_string()
    }

    /// A whole number, of any integer type, with the locale's digits and grouping.
    pub fn number(&self, n: impl WholeNumber) -> String {
        let (negative, size) = n.sign_and_size();
        let mut d = Decimal::from(size);
        if negative {
            d.set_sign(Sign::Negative);
        }
        written(self.data.decimal.format(&d))
    }

    /// An amount, with its currency's symbol where the locale puts it.
    pub fn money(&self, m: Money) -> String {
        let mut d = Decimal::from(m.minor.unsigned_abs());
        d.multiply_pow10(-2);
        let amount = written(self.data.decimal.format(&d));
        let sign = if m.minor < 0 { self.data.minus.clone() } else { String::new() };
        let key = format!("view-money-{}", m.currency.code().to_ascii_lowercase());
        let text = self.t(&Message::new(key.clone()).arg("sign", sign.clone()).arg("amount", amount.clone()));
        if text == key { format!("{sign}{amount} {}", m.currency.code()) } else { text }
    }

    /// The instant's civil time in this zone, for ICU4X.
    fn civil(&self, t: Timestamp) -> Option<DateTime<Gregorian>> {
        let dt = t.to_zoned(self.zone.clone()).datetime();
        Some(DateTime {
            date: Date::try_new_gregorian(dt.year() as i32, dt.month() as u8, dt.day() as u8).ok()?,
            time: Time::try_new(dt.hour() as u8, dt.minute() as u8, dt.second() as u8, 0).ok()?,
        })
    }

    /// A date and time, in this zone.
    pub fn time(&self, t: Timestamp) -> String {
        self.civil(t).map_or_else(|| t.to_string(), |c| written(self.data.datetime.format(&c)))
    }

    /// The date of an instant, in this zone.
    pub fn date(&self, t: Timestamp) -> String {
        self.civil(t).map_or_else(|| t.to_string(), |c| written(self.data.date.format(&c.date)))
    }

    /// What was typed into a number field, ready for a parser that knows
    /// only ASCII: the locale's digits become ASCII, its group separators
    /// go, and its decimal separator becomes `.` (so `1 234,56` in French
    /// is `1234.56`, and `١٢٫٥` in Arabic is `12.5`).
    pub fn parsable(&self, typed: &str) -> String {
        let d = &self.data;
        let spacey = d.group.is_whitespace() || d.group == '\u{202f}';
        typed
            .chars()
            .filter(|c| *c != d.group && !(spacey && (c.is_whitespace() || *c == '\u{202f}')))
            .map(|c| match d.digits.iter().position(|x| *x == c) {
                Some(i) => char::from(b'0' + i as u8),
                None if c == d.decimal_sep => '.',
                None => c,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: Catalogue = Catalogue(&[
        ("en-GB", "app.ftl", "hello = Hello, { $name }!\nitems = { $n ->\n [one] one item\n *[other] { $n } items\n}\nview-money-gbp = { $sign }£{ $amount }\nonly-english = Only here\n"),
        ("fr", "app.ftl", "hello = Bonjour, { $name } !\nitems = { $n ->\n [one] { $n } article\n *[other] { $n } articles\n}\nview-money-gbp = { $sign }{ $amount } £\n"),
        ("ar", "app.ftl", "hello = مرحبًا، { $name }!\nitems = { $n ->\n [zero] لا عناصر\n [one] عنصر واحد\n [two] عنصران\n [few] { $n } عناصر\n [many] { $n } عنصرًا\n *[other] { $n } عنصر\n}\nview-money-gbp = { $sign }{ $amount } £\n"),
        ("en-US", "app.ftl", "hello = Howdy, { $name }!\n"),
    ]);

    fn i18n() -> I18n {
        I18n::with_numbering(&[APP], "en-GB", &[("ar", "arab")]).unwrap()
    }

    fn lang(tag: &str) -> Lang {
        i18n().lang(tag, TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap())
    }

    #[test]
    fn messages_render_with_plurals_and_fall_back_to_the_default() {
        let (en, fr, ar) = (lang("en-GB"), lang("fr"), lang("ar"));
        assert_eq!(en.t(&Message::new("hello").arg("name", "Ann")), "Hello, Ann!");
        assert_eq!(fr.t(&Message::new("hello").arg("name", "Ann")), "Bonjour, Ann !");
        assert_eq!(en.t(&Message::new("items").arg("n", 1)), "one item");
        assert_eq!(en.t(&Message::new("items").arg("n", 1234)), "1,234 items");
        assert_eq!(fr.t(&Message::new("items").arg("n", 1234)), "1\u{202f}234 articles");
        // Arabic: its own plural forms and digits, isolated from the text.
        assert_eq!(ar.t(&Message::new("items").arg("n", 2)), "عنصران");
        assert_eq!(ar.t(&Message::new("items").arg("n", 3)), "\u{2068}٣\u{2069} عناصر");
        assert_eq!(fr.t(&Message::new("only-english")), "Only here");
        assert_eq!(en.t(&Message::new("no-such-key")), "no-such-key");
        assert_eq!((en.dir(), ar.dir()), ("ltr", "rtl"));
    }

    #[test]
    fn a_regional_variant_borrows_what_it_leaves_out() {
        let us = lang("en-US");
        assert_eq!(us.t(&Message::new("hello").arg("name", "Ann")), "Howdy, Ann!");
        assert_eq!(us.t(&Message::new("items").arg("n", 1234)), "1,234 items", "from en-GB");
        assert_eq!(us.money(Money::gbp(2400)), "£24.00", "en-GB's message for pounds");
        let t: Timestamp = "2026-11-27T23:30:05Z".parse().unwrap();
        assert_eq!(us.date(t), "Nov 28, 2026", "but American dates");
        assert_eq!(us.time(t), "Nov 28, 2026, 12:30:05\u{202f}AM", "and times");
        // With French the default, en-US still borrows from en-GB first.
        let fr_first = I18n::new(&[APP], "fr").unwrap().lang("en-US", TimeZone::UTC);
        assert_eq!(fr_first.t(&Message::new("only-english")), "Only here");
        assert_eq!(fr_first.t(&Message::new("items").arg("n", 2)), "2 items");
    }

    #[test]
    fn numbers_amounts_and_times_follow_the_locale_and_zone() {
        let (en, fr, ar) = (lang("en-GB"), lang("fr"), lang("ar"));
        assert_eq!(en.money(Money::gbp(-123456)), "-£1,234.56");
        assert_eq!(fr.money(Money::gbp(123456)), "1\u{202f}234,56 £");
        assert_eq!(ar.number(12), "١٢");
        assert_eq!((en.number(0), en.number(-1234i16), en.number(i64::MIN)), ("0".into(), "-1,234".into(), "-9,223,372,036,854,775,808".into()));
        assert_eq!(fr.number(u64::MAX), "18\u{202f}446\u{202f}744\u{202f}073\u{202f}709\u{202f}551\u{202f}615");
        assert_eq!(ar.number(i128::MIN).chars().filter(|c| c.is_numeric()).count(), 39);
        // In a message too, past where an `f64` is exact.
        assert_eq!(en.t(&Message::new("items").arg("n", (1i64 << 53) + 1)), "9,007,199,254,740,993 items");
        let t: Timestamp = "2026-11-27T23:30:05Z".parse().unwrap();
        // Paris is an hour ahead: already the 28th.
        assert_eq!(en.date(t), "28 Nov 2026");
        assert_eq!(en.time(t), "28 Nov 2026, 00:30:05");
        assert!(fr.time(t).contains("28 nov. 2026"), "{}", fr.time(t));
        assert_eq!(en.in_zone(TimeZone::UTC).date(t), "27 Nov 2026");
    }

    #[test]
    fn typed_numbers_are_read_in_the_locale() {
        assert_eq!(lang("en-GB").parsable("£1,234.56"), "£1234.56");
        assert_eq!(lang("fr").parsable("1 234,56"), "1234.56");
        assert_eq!(lang("ar").parsable("١٢٫٥"), "12.5");
    }

    #[test]
    fn the_locale_is_chosen_then_accepted_then_the_default() {
        let i = i18n();
        assert_eq!(i.locales(), vec!["en-GB", "fr", "ar", "en-US"]);
        assert_eq!(i.negotiate(Some("fr"), Some("ar")), "fr");
        assert_eq!(i.negotiate(Some("de"), Some("de-DE, fr-CA;q=0.8, ar;q=0.9")), "ar");
        assert_eq!(i.negotiate(None, Some("en-US")), "en-US");
        assert_eq!(i.negotiate(None, Some("en-AU")), "en-GB");
        assert_eq!(i.negotiate(None, Some("de, *;q=0.1")), "en-GB");
        assert_eq!(i.negotiate(None, None), "en-GB");
    }

    #[test]
    fn gaps_between_locales_are_found_and_keys_defined_twice_refused() {
        assert_eq!(i18n().gaps(), vec!["fr lacks only-english", "ar lacks only-english"]);
        assert!(I18n::new(&[APP, APP], "en-GB").is_err());
        assert!(I18n::new(&[APP], "de").is_err());
    }

    #[test]
    fn only_the_app_s_languages_are_offered() {
        let all = I18n::new(&[CATALOGUE], "en-GB").unwrap();
        assert!(all.locales().contains(&"ar") && all.locales().contains(&"fr"));
        let only = I18n::new(&[CATALOGUE], "en-GB").unwrap().only(&["en-GB", "fr"]);
        assert_eq!(only.locales(), ["en-GB", "fr"]);
        assert_eq!(only.negotiate(None, Some("ar")), "en-GB");
        assert_eq!(only.negotiate(None, Some("fr-CA")), "fr");
    }

}
