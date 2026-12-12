// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 jeremdevgit
#![forbid(unsafe_code)]

pub mod device_key;
pub mod e2ee;
pub mod exchange;
pub mod i18n;
mod management;
pub mod media;
pub mod search;
pub mod store;
pub mod sync;
#[cfg(test)]
mod sync_e2e;
pub mod update;
pub mod vault;
mod webdav;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("file: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid data: {0}")]
    Invalid(&'static str),
    #[error("the note was changed in another window; your draft is preserved")]
    Conflict,
    #[error("incorrect password or damaged encrypted database")]
    Unlock,
    #[error("use a passphrase of at least 12 characters (maximum 1024 bytes)")]
    PasswordPolicy,
    #[error("an encrypted persistent profile is required")]
    EncryptionRequired,
    #[error("Synchronisation returned HTTP {0}")]
    SyncStatus(u16),
}
pub type Result<T> = std::result::Result<T, Error>;

pub fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
pub fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}
/// Brings any millisecond value into the range jiff can represent (up to 9999-12-30T22:59 UTC
/// at the top): an absurd timestamp read from a remote file must not make a whole
/// synchronisation or export fail.
/// Bounds of `jiff::Timestamp::from_millisecond`.
const CLAMP_MIN_MS: i64 = -377_705_023_201_000;
const CLAMP_MAX_MS: i64 = 253_402_207_200_000;
fn clamp_timestamp(ms: i64) -> jiff::Timestamp {
    let (min, max) = (CLAMP_MIN_MS, CLAMP_MAX_MS);
    jiff::Timestamp::from_millisecond(ms.clamp(min, max)).unwrap_or(jiff::Timestamp::UNIX_EPOCH)
}
/// Millisecond timestamp -> `2024-01-31T12:00:00.123Z` (Joplin / ISO 8601, always 3 decimals, UTC).
pub(crate) fn iso_millis(ms: i64) -> Option<String> {
    let t = clamp_timestamp(ms);
    Some(t.strftime("%Y-%m-%dT%H:%M:%S.%3fZ").to_string())
}
/// Millisecond timestamp -> UTC text with an arbitrary strftime format.
pub fn format_utc(ms: i64, fmt: &str) -> Option<String> {
    let t = clamp_timestamp(ms);
    Some(t.strftime(fmt).to_string())
}
/// RFC 3339 (any offset) -> milliseconds since the epoch.
pub(crate) fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.as_millisecond())
}
/// RFC 2822 / HTTP date -> milliseconds since the epoch.
pub(crate) fn parse_rfc2822_ms(s: &str) -> Option<i64> {
    jiff::fmt::rfc2822::DateTimeParser::new()
        .parse_timestamp(s)
        .ok()
        .map(|t| t.as_millisecond())
}
/// `YYYY-MM-DD` -> milliseconds at 12:00 UTC of that day.
pub fn date_noon_ms(s: &str) -> Option<i64> {
    let d = jiff::civil::Date::strptime("%Y-%m-%d", s).ok()?;
    match d.at(12, 0, 0, 0).to_zoned_datetime(jiff::tz::TimeZone::UTC) {
        Ok(t) => Some(t.timestamp().as_millisecond()),
        // 9999-12-31 (and the very first days of year -9999) lie beyond what jiff represents
        Err(_) if d.year() >= 9999 => Some(CLAMP_MAX_MS),
        Err(_) if d.year() <= -9999 => Some(CLAMP_MIN_MS),
        Err(_) => None,
    }
}

/// Native preview never hands image URIs to a loader (local files included).
/// Parser source ranges also cover reference-style images and HTML is inert text.
pub fn preview_markdown(body: &str) -> String {
    let mut ranges = Vec::new();
    for (event, range) in
        pulldown_cmark::Parser::new_ext(body, pulldown_cmark::Options::all()).into_offset_iter()
    {
        if matches!(
            event,
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { .. })
        ) && ranges
            .last()
            .is_none_or(|r: &std::ops::Range<usize>| r.end <= range.start)
        {
            ranges.push(range);
        }
    }
    let mut out = body.to_string();
    for range in ranges.into_iter().rev() {
        out.replace_range(range, "[—]");
    }
    out
}

/// Joplin HTML notes (`markup_language` 2) are shown as inert text: tags are dropped, block
/// elements become line breaks, entities are decoded and script/style content is discarded.
pub fn html_to_text(html: &str) -> String {
    fn entity(name: &str) -> Option<char> {
        Some(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" | "#39" => '\'',
            "nbsp" => '\u{a0}',
            _ => {
                let n = name.strip_prefix('#')?;
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(code).filter(|c| !c.is_control() || *c == '\n')?
            }
        })
    }
    const BLOCKS: [&str; 16] = [
        "p",
        "div",
        "br",
        "li",
        "tr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "blockquote",
        "pre",
        "hr",
        "table",
        "ul",
    ];
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    let mut skip_until: Option<&str> = None;
    while !rest.is_empty() {
        if let Some(end) = skip_until {
            match rest.to_ascii_lowercase().find(end) {
                Some(i) => {
                    rest = &rest[i + end.len()..];
                    skip_until = None;
                }
                None => break,
            }
            continue;
        }
        let c = rest.chars().next().unwrap_or_default();
        if c == '<' {
            let Some(close) = rest.find('>') else { break };
            let tag = rest[1..close].trim_start_matches('/').to_ascii_lowercase();
            let name: String = tag
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if !rest[1..close].starts_with('/') && (name == "script" || name == "style") {
                skip_until = Some(if name == "script" {
                    "</script>"
                } else {
                    "</style>"
                });
            } else if BLOCKS.contains(&name.as_str()) && !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            if name == "li" && !rest[1..close].starts_with('/') {
                out.push_str("• ");
            }
            rest = &rest[close + 1..];
        } else if c == '&' {
            match rest[1..]
                .find(';')
                .filter(|i| *i <= 10)
                .and_then(|i| entity(&rest[1..=i]).map(|ch| (ch, i)))
            {
                Some((ch, i)) => {
                    out.push(ch);
                    rest = &rest[i + 2..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        } else if c == '\r' || c == '\n' || c == '\t' {
            if !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
            rest = &rest[c.len_utf8()..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod html_tests {
    use super::html_to_text;

    #[test]
    fn html_notes_become_inert_text() {
        let html = "<h1>Titre</h1><p>Un &amp; deux &lt;b&gt; &#233;&#x6F22;</p><script>alert(1)</script><ul><li>a</li><li>b</li></ul><img src=x onerror=alert(1)>fin";
        assert_eq!(
            html_to_text(html),
            "Titre\nUn & deux <b> é漢\n• a\n• b\nfin"
        );
        assert_eq!(html_to_text("<style>p{}</style>x &bogus; y"), "x &bogus; y");
    }
}

#[cfg(test)]
mod time_tests {
    use super::*;
    // Formats written to / read from Joplin sync and ISO 8601 exports must never change.
    #[test]
    fn iso_millis_is_joplin_format() {
        assert_eq!(iso_millis(0).unwrap(), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso_millis(1_700_000_000_123).unwrap(),
            "2023-11-14T22:13:20.123Z"
        );
        assert_eq!(iso_millis(-1).unwrap(), "1969-12-31T23:59:59.999Z");
        assert_eq!(iso_millis(1_000).unwrap(), "1970-01-01T00:00:01.000Z");
    }
    #[test]
    fn out_of_range_timestamps_are_clamped_not_rejected() {
        let top = iso_millis(i64::MAX).unwrap();
        assert!(top.starts_with("9999-12-30T22:00:00"), "{top}");
        assert_eq!(iso_millis(i64::MAX), iso_millis(CLAMP_MAX_MS));
        let bottom = iso_millis(i64::MIN).unwrap();
        assert!(
            bottom.starts_with("-009999-") || bottom.starts_with("-9999-"),
            "{bottom}"
        );
        assert!(format_utc(i64::MAX, "%Y-%m-%d").is_some());
        assert!(format_utc(i64::MIN, "%Y-%m-%d").is_some());
        let end = date_noon_ms("9999-12-31").unwrap();
        assert_eq!(end, CLAMP_MAX_MS);
        assert!(date_noon_ms("9999-12-30").is_some());
        assert_eq!(date_noon_ms("2023-11-14"), Some(1_699_963_200_000));
        assert!(crate::exchange::iso(i64::MAX).is_ok());
    }
    #[test]
    fn rfc3339_parsing() {
        assert_eq!(
            parse_rfc3339_ms("2023-11-14T22:13:20.123Z"),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_rfc3339_ms("2023-11-14T23:13:20.123+01:00"),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_rfc3339_ms("2023-11-14T22:13:20Z"),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2023-11-14T22:13:20.123456789Z"),
            Some(1_700_000_000_123)
        );
        assert_eq!(parse_rfc3339_ms("garbage"), None);
        assert_eq!(parse_rfc3339_ms(""), None);
        let ms = 1_234_567_890_987;
        assert_eq!(parse_rfc3339_ms(&iso_millis(ms).unwrap()), Some(ms));
    }
    #[test]
    fn http_dates() {
        assert_eq!(
            parse_rfc2822_ms("Tue, 14 Nov 2023 22:13:20 GMT"),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            parse_rfc2822_ms("Tue, 14 Nov 2023 23:13:20 +0100"),
            Some(1_700_000_000_000)
        );
        assert_eq!(parse_rfc2822_ms("nope"), None);
    }
    #[test]
    fn due_dates() {
        let ms = date_noon_ms("2024-02-29").unwrap();
        assert_eq!(ms, 1_709_208_000_000);
        assert_eq!(format_utc(ms, "%Y-%m-%d").unwrap(), "2024-02-29");
        assert_eq!(
            format_utc(ms, "%Y-%m-%d %H:%M").unwrap(),
            "2024-02-29 12:00"
        );
        assert!(date_noon_ms("2023-02-29").is_none());
        assert!(date_noon_ms("29/02/2024").is_none());
        assert!(date_noon_ms("").is_none());
    }
}
