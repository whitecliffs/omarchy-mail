//! iCalendar (RFC 5545) parsing and writing.
//!
//! Properties keep their original parameters and (escaped) values, so a
//! component can be re-serialised with only the fields we change rewritten;
//! attendees, alarms and vendor properties survive untouched.
use chrono::{
    DateTime, Duration, FixedOffset, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime,
    Offset, TimeZone, Utc,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// Upper-case property name.
    pub name: String,
    /// Upper-case parameter names with unquoted values.
    pub params: Vec<(String, String)>,
    /// The value exactly as written (still escaped for TEXT values).
    pub value: String,
}

impl Property {
    pub fn new(name: &str, value: impl Into<String>) -> Self {
        Self {
            name: name.to_ascii_uppercase(),
            params: Vec::new(),
            value: value.into(),
        }
    }

    pub fn text(name: &str, value: &str) -> Self {
        Self::new(name, escape_text(value))
    }

    pub fn with_param(mut self, name: &str, value: &str) -> Self {
        self.params
            .push((name.to_ascii_uppercase(), value.to_string()));
        self
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The value with TEXT escapes removed.
    pub fn text_value(&self) -> String {
        unescape_text(&self.value)
    }

    fn line(&self) -> String {
        let mut line = self.name.clone();
        for (name, value) in &self.params {
            line.push(';');
            line.push_str(name);
            line.push('=');
            if value.contains([':', ';', ',']) && !value.starts_with('"') {
                line.push('"');
                line.push_str(value);
                line.push('"');
            } else {
                line.push_str(value);
            }
        }
        line.push(':');
        line.push_str(&self.value);
        line
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Component {
    pub name: String,
    pub properties: Vec<Property>,
    pub components: Vec<Component>,
}

impl Component {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_ascii_uppercase(),
            ..Self::default()
        }
    }

    pub fn prop(&self, name: &str) -> Option<&Property> {
        self.properties
            .iter()
            .find(|property| property.name.eq_ignore_ascii_case(name))
    }

    pub fn props<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> + 'a {
        self.properties
            .iter()
            .filter(move |property| property.name.eq_ignore_ascii_case(name))
    }

    pub fn has(&self, name: &str) -> bool {
        self.prop(name).is_some()
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.prop(name).map(Property::text_value)
    }

    pub fn remove(&mut self, name: &str) {
        self.properties
            .retain(|property| !property.name.eq_ignore_ascii_case(name));
    }

    pub fn push(&mut self, property: Property) {
        self.properties.push(property);
    }

    /// Replaces every `name` property with `property`.
    pub fn set(&mut self, property: Property) {
        self.remove(&property.name.clone());
        self.properties.push(property);
    }

    /// All descendant components named `name` (depth first).
    pub fn walk<'a>(&'a self, name: &str) -> Vec<&'a Component> {
        let mut found = Vec::new();
        self.walk_into(name, &mut found);
        found
    }

    fn walk_into<'a>(&'a self, name: &str, found: &mut Vec<&'a Component>) {
        if self.name.eq_ignore_ascii_case(name) {
            found.push(self);
        }
        for child in &self.components {
            child.walk_into(name, found);
        }
    }

    pub fn walk_mut(&mut self, name: &str) -> Vec<&mut Component> {
        let mut found = Vec::new();
        Self::walk_mut_into(self, name, &mut found);
        found
    }

    fn walk_mut_into<'a>(
        component: &'a mut Component,
        name: &str,
        found: &mut Vec<&'a mut Component>,
    ) {
        if component.name.eq_ignore_ascii_case(name) {
            found.push(component);
            return;
        }
        for child in &mut component.components {
            Self::walk_mut_into(child, name, found);
        }
    }

    /// Serialises with CRLF line endings and 75-octet folding.
    pub fn to_ics(&self) -> String {
        let mut output = String::new();
        self.write(&mut output);
        output
    }

    fn write(&self, output: &mut String) {
        fold_into(output, &format!("BEGIN:{}", self.name));
        for property in &self.properties {
            fold_into(output, &property.line());
        }
        for child in &self.components {
            child.write(output);
        }
        fold_into(output, &format!("END:{}", self.name));
    }

    /// Parses the first top-level component (normally VCALENDAR).
    pub fn parse(text: &str) -> Result<Component, String> {
        parse_all(text)?
            .into_iter()
            .next()
            .ok_or_else(|| "no calendar data".to_string())
    }
}

fn fold_into(output: &mut String, line: &str) {
    let mut width = 0;
    for character in line.chars() {
        let size = character.len_utf8();
        if width + size > 75 {
            output.push_str("\r\n ");
            width = 1;
        }
        output.push(character);
        width += size;
    }
    output.push_str("\r\n");
}

/// Parses every top-level component. Malformed lines are skipped rather
/// than failing the whole feed, matching how mainstream clients behave.
pub fn parse_all(text: &str) -> Result<Vec<Component>, String> {
    let mut unfolded: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix([' ', '\t']) {
            if let Some(previous) = unfolded.last_mut() {
                previous.push_str(rest);
            }
            continue;
        }
        if !line.trim().is_empty() {
            unfolded.push(line.to_string());
        }
    }
    let mut stack: Vec<Component> = Vec::new();
    let mut roots = Vec::new();
    for line in unfolded {
        let Some(property) = parse_line(&line) else {
            continue;
        };
        match property.name.as_str() {
            "BEGIN" => stack.push(Component::new(property.value.trim())),
            "END" => {
                let Some(done) = stack.pop() else {
                    return Err("unexpected END in calendar data".into());
                };
                if !done.name.eq_ignore_ascii_case(property.value.trim()) {
                    return Err(format!(
                        "mismatched END:{} for {}",
                        property.value, done.name
                    ));
                }
                match stack.last_mut() {
                    Some(parent) => parent.components.push(done),
                    None => roots.push(done),
                }
            }
            _ => {
                if let Some(current) = stack.last_mut() {
                    current.properties.push(property);
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err("calendar data ended before END:VCALENDAR".into());
    }
    Ok(roots)
}

fn parse_line(line: &str) -> Option<Property> {
    // Find the first ':' outside quoted parameter values.
    let mut in_quotes = false;
    let mut colon = None;
    for (index, character) in line.char_indices() {
        match character {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = Some(index);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = split_unquoted(head, ';').into_iter();
    let name = parts.next()?.trim().to_ascii_uppercase();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let params = parts
        .filter_map(|part| {
            let (key, value) = part.split_once('=')?;
            Some((
                key.trim().to_ascii_uppercase(),
                value.trim().trim_matches('"').to_string(),
            ))
        })
        .collect();
    Some(Property {
        name,
        params,
        value: value.to_string(),
    })
}

fn split_unquoted(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        if character == '"' {
            in_quotes = !in_quotes;
        } else if character == separator && !in_quotes {
            parts.push(&text[start..index]);
            start = index + 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

pub fn escape_text(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

pub fn unescape_text(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match characters.next() {
            Some('n' | 'N') => output.push('\n'),
            Some(other) => output.push(other),
            None => output.push('\\'),
        }
    }
    output
}

/// A point in time as written in a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// An all-day date.
    Date(NaiveDate),
    /// Wall-clock time with no zone ("floating"), shown as written.
    Floating(NaiveDateTime),
    /// An exact instant, with the zone it was written in.
    Zoned(DateTime<chrono_tz::Tz>),
    /// An exact instant written with a fixed offset (unknown TZID fallback).
    Fixed(DateTime<FixedOffset>),
}

impl When {
    pub fn is_date(&self) -> bool {
        matches!(self, When::Date(_))
    }

    /// `YYYY-MM-DD HH:MM` in this computer's time zone (planner format).
    pub fn local_text(&self) -> String {
        match self {
            When::Date(date) => format!("{} 00:00", date.format("%Y-%m-%d")),
            When::Floating(naive) => naive.format("%Y-%m-%d %H:%M").to_string(),
            When::Zoned(at) => at
                .with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            When::Fixed(at) => at
                .with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
        }
    }

    /// ISO 8601 text matching Python's `isoformat()`, used in stable keys.
    pub fn iso(&self) -> String {
        match self {
            When::Date(date) => date.format("%Y-%m-%d").to_string(),
            When::Floating(naive) => naive.format("%Y-%m-%dT%H:%M:%S").to_string(),
            When::Zoned(at) => at.format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
            When::Fixed(at) => at.format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        }
    }

    /// Comparable instant; dates and floating times are read as local.
    pub fn instant(&self) -> DateTime<Utc> {
        match self {
            When::Date(date) => local_instant(date.and_time(NaiveTime::MIN)),
            When::Floating(naive) => local_instant(*naive),
            When::Zoned(at) => at.with_timezone(&Utc),
            When::Fixed(at) => at.with_timezone(&Utc),
        }
    }

    pub fn add(&self, duration: Duration) -> When {
        match self {
            When::Date(date) => When::Date(*date + Duration::days(duration.num_days())),
            When::Floating(naive) => When::Floating(*naive + duration),
            When::Zoned(at) => When::Zoned(*at + duration),
            When::Fixed(at) => When::Fixed(*at + duration),
        }
    }

    pub fn since(&self, earlier: &When) -> Duration {
        match (self, earlier) {
            (When::Date(a), When::Date(b)) => *a - *b,
            (When::Floating(a), When::Floating(b)) => *a - *b,
            _ => self.instant() - earlier.instant(),
        }
    }
}

fn local_instant(naive: NaiveDateTime) -> DateTime<Utc> {
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at.with_timezone(&Utc),
        LocalResult::None => Utc.from_utc_datetime(&naive),
    }
}

/// Common Windows (Outlook/Exchange) zone names mapped to IANA names.
const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("India Standard Time", "Asia/Kolkata"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("Eastern Standard Time", "America/New_York"),
    ("Central Standard Time", "America/Chicago"),
    ("Mountain Standard Time", "America/Denver"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Canada Central Standard Time", "America/Regina"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("Argentina Standard Time", "America/Buenos_Aires"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("UTC", "UTC"),
    ("Coordinated Universal Time", "UTC"),
];

/// Resolves a TZID to an IANA zone: direct names, "/vendor/Area/City" style
/// prefixes, Windows names, and a VTIMEZONE's X-LIC-LOCATION.
pub fn resolve_zone(tzid: &str, calendar: Option<&Component>) -> Option<chrono_tz::Tz> {
    let tzid = tzid.trim().trim_matches('"');
    if let Ok(zone) = tzid.parse::<chrono_tz::Tz>() {
        return Some(zone);
    }
    // e.g. "/mozilla.org/20050126_1/Europe/London" or "/Europe/London"
    let segments = tzid.trim_start_matches('/').split('/').collect::<Vec<_>>();
    for start in 0..segments.len() {
        if let Ok(zone) = segments[start..].join("/").parse::<chrono_tz::Tz>() {
            return Some(zone);
        }
    }
    if let Some((_, iana)) = WINDOWS_ZONES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(tzid))
    {
        return iana.parse().ok();
    }
    let calendar = calendar?;
    calendar
        .walk("VTIMEZONE")
        .into_iter()
        .find(|zone| zone.text("TZID").is_some_and(|id| id.trim() == tzid))
        .and_then(|zone| zone.text("X-LIC-LOCATION"))
        .and_then(|location| location.trim().parse().ok())
}

/// A fixed offset from a VTIMEZONE's STANDARD block, when no IANA match exists.
fn fallback_offset(tzid: &str, calendar: Option<&Component>) -> Option<FixedOffset> {
    let zone = calendar?
        .walk("VTIMEZONE")
        .into_iter()
        .find(|zone| zone.text("TZID").is_some_and(|id| id.trim() == tzid.trim()))?;
    let standard = zone
        .walk("STANDARD")
        .into_iter()
        .next()
        .or_else(|| zone.walk("DAYLIGHT").into_iter().next())?;
    parse_offset(&standard.text("TZOFFSETTO")?)
}

fn parse_offset(value: &str) -> Option<FixedOffset> {
    let value = value.trim();
    let sign = match value.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let digits = &value[1..];
    let hours: i32 = digits.get(0..2)?.parse().ok()?;
    let minutes: i32 = digits.get(2..4).unwrap_or("00").parse().ok()?;
    FixedOffset::east_opt(sign * (hours * 3600 + minutes * 60))
}

fn parse_naive(value: &str) -> Option<NaiveDateTime> {
    let value = value.trim().trim_end_matches('Z');
    NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S")
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M"))
        .ok()
}

/// Parses a DATE or DATE-TIME value with an optional TZID parameter.
pub fn parse_when(
    value: &str,
    tzid: Option<&str>,
    date_param: bool,
    calendar: Option<&Component>,
) -> Option<When> {
    let value = value.trim();
    if date_param || (value.len() == 8 && value.chars().all(|c| c.is_ascii_digit())) {
        return NaiveDate::parse_from_str(&value[..8.min(value.len())], "%Y%m%d")
            .ok()
            .map(When::Date);
    }
    let naive = parse_naive(value)?;
    if value.ends_with('Z') {
        return Some(When::Zoned(chrono_tz::UTC.from_utc_datetime(&naive)));
    }
    let Some(tzid) = tzid else {
        return Some(When::Floating(naive));
    };
    if let Some(zone) = resolve_zone(tzid, calendar) {
        return match zone.from_local_datetime(&naive) {
            LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => Some(When::Zoned(at)),
            // A wall time skipped by a DST change: move it forward an hour.
            LocalResult::None => zone
                .from_local_datetime(&(naive + Duration::hours(1)))
                .earliest()
                .map(When::Zoned),
        };
    }
    if let Some(offset) = fallback_offset(tzid, calendar) {
        return offset.from_local_datetime(&naive).single().map(When::Fixed);
    }
    Some(When::Floating(naive))
}

/// Reads a date/time property (DTSTART, DTEND, RECURRENCE-ID, …).
pub fn property_when(property: &Property, calendar: Option<&Component>) -> Option<When> {
    let is_date = property
        .param("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
    parse_when(&property.value, property.param("TZID"), is_date, calendar)
}

/// Parses an RFC 5545 DURATION such as `PT1H30M`, `P1D` or `-P2W`.
pub fn parse_duration(value: &str) -> Option<Duration> {
    let value = value.trim();
    let (sign, rest) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.strip_prefix('+').unwrap_or(value)),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut number = String::new();
    let mut in_time = false;
    for character in rest.chars() {
        match character {
            'T' => in_time = true,
            '0'..='9' => number.push(character),
            unit => {
                let amount: i64 = number.parse().ok()?;
                number.clear();
                total += match (unit, in_time) {
                    ('W', _) => Duration::weeks(amount),
                    ('D', _) => Duration::days(amount),
                    ('H', true) => Duration::hours(amount),
                    ('M', true) => Duration::minutes(amount),
                    ('S', true) => Duration::seconds(amount),
                    _ => return None,
                };
            }
        }
    }
    Some(total * sign)
}

/// UTC timestamp in iCalendar form, e.g. `20260910T120000Z`.
pub fn utc_stamp(at: DateTime<Utc>) -> String {
    at.format("%Y%m%dT%H%M%SZ").to_string()
}

pub fn date_stamp(date: NaiveDate) -> String {
    date.format("%Y%m%d").to_string()
}

#[allow(dead_code)]
pub fn offset_of(at: &DateTime<chrono_tz::Tz>) -> FixedOffset {
    at.offset().fix()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a@b\r\nSUMMARY:Review\\, planning\\; café\r\nDESCRIPTION:First line\\nSecond line\r\nATTENDEE;CN=\"Smith, Jane\";PARTSTAT=ACCEPTED:mailto:jane@example.com\r\nDTSTART;TZID=Europe/London:20260910T120000\r\nDURATION:PT1H30M\r\nX-LONG:abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrst\r\n uvwxyz\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn parses_escapes_params_and_folding() {
        let calendar = Component::parse(SAMPLE).unwrap();
        let event = calendar.walk("VEVENT")[0];
        assert_eq!(event.text("SUMMARY").unwrap(), "Review, planning; café");
        assert_eq!(
            event.text("DESCRIPTION").unwrap(),
            "First line\nSecond line"
        );
        let attendee = event.prop("ATTENDEE").unwrap();
        assert_eq!(attendee.param("cn"), Some("Smith, Jane"));
        assert_eq!(attendee.value, "mailto:jane@example.com");
        assert!(event.text("X-LONG").unwrap().ends_with("tuvwxyz"));
        let start = property_when(event.prop("DTSTART").unwrap(), Some(&calendar)).unwrap();
        assert_eq!(start.iso(), "2026-09-10T12:00:00+01:00");
        assert_eq!(
            parse_duration(&event.text("DURATION").unwrap()),
            Some(Duration::minutes(90))
        );
    }

    #[test]
    fn round_trips_unchanged_properties_and_folds_long_lines() {
        let calendar = Component::parse(SAMPLE).unwrap();
        let written = calendar.to_ics();
        assert!(written.lines().all(|line| line.len() <= 76));
        assert_eq!(Component::parse(&written).unwrap(), calendar);
    }

    #[test]
    fn rejects_unbalanced_calendars_but_skips_junk_lines() {
        assert!(Component::parse("BEGIN:VCALENDAR\r\n").is_err());
        assert!(Component::parse("<html>Login</html>").is_err());
        let lenient = Component::parse("BEGIN:VCALENDAR\r\ngarbage line\r\nBEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\nEND:VCALENDAR").unwrap();
        assert_eq!(lenient.walk("VEVENT").len(), 1);
    }

    #[test]
    fn resolves_zone_names_from_many_writers() {
        assert_eq!(
            resolve_zone("Europe/London", None),
            Some(chrono_tz::Europe::London)
        );
        assert_eq!(
            resolve_zone("/mozilla.org/20050126_1/Europe/Paris", None),
            Some(chrono_tz::Europe::Paris)
        );
        assert_eq!(
            resolve_zone("GMT Standard Time", None),
            Some(chrono_tz::Europe::London)
        );
        let calendar = Component::parse("BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Custom Zone\r\nX-LIC-LOCATION:Asia/Tokyo\r\nEND:VTIMEZONE\r\nEND:VCALENDAR").unwrap();
        assert_eq!(
            resolve_zone("Custom Zone", Some(&calendar)),
            Some(chrono_tz::Asia::Tokyo)
        );
        let odd = Component::parse("BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Mystery\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+0530\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nEND:VCALENDAR").unwrap();
        let when = parse_when("20260101T090000", Some("Mystery"), false, Some(&odd)).unwrap();
        assert_eq!(when.iso(), "2026-01-01T09:00:00+05:30");
    }

    #[test]
    fn parses_dates_utc_floating_and_durations() {
        assert_eq!(
            parse_when("20260910", None, false, None),
            Some(When::Date(NaiveDate::from_ymd_opt(2026, 9, 10).unwrap()))
        );
        assert_eq!(
            parse_when("20260910T120000Z", None, false, None)
                .unwrap()
                .iso(),
            "2026-09-10T12:00:00+00:00"
        );
        assert_eq!(
            parse_when("20260910T120000", None, false, None)
                .unwrap()
                .iso(),
            "2026-09-10T12:00:00"
        );
        assert_eq!(parse_duration("P1W"), Some(Duration::days(7)));
        assert_eq!(parse_duration("-P1DT2H"), Some(-Duration::hours(26)));
        assert_eq!(parse_duration("garbage"), None);
    }
}
