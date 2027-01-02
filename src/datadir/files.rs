//! Reading and writing files the way the Go server did, so that both can share
//! session and history files.

use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, Result};
use chrono::{DateTime, FixedOffset, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An OS error worded like Go's: "permission denied".
pub(crate) fn io_message(error: &io::Error) -> String {
    let text = error.to_string();
    let text = match text.find(" (os error ") {
        Some(at) => &text[..at],
        None => &text,
    };
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// Go's `*PathError`: "open /x: permission denied".
pub(crate) fn path_error(operation: &str, path: &Path, error: &io::Error) -> anyhow::Error {
    anyhow!("{operation} {}: {}", path.display(), io_message(error))
}

/// Creates a new owner-only file. Fails if anything, even a dangling link,
/// already has the name.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// A number that differs between calls and between processes. It is seeded by
/// the operating system but is not meant for secrets.
pub(crate) fn random_u64() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    hasher.write_i64(Utc::now().timestamp_nanos_opt().unwrap_or_default());
    hasher.finish()
}

/// Renames `from` over `to`. Windows refuses to replace a file that another
/// process has open, so transient sharing/access failures are retried briefly.
pub(crate) fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Err(error)
                if attempt < 40
                    && matches!(
                        error.kind(),
                        io::ErrorKind::PermissionDenied
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::AlreadyExists
                    ) =>
            {
                attempt += 1;
                thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

/// Flushes the parent directory entry to disk on Unix after an atomic rename.
pub(crate) fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Atomically replaces `target` with an owner-only file holding `data`, using a
/// temporary file named `<prefix><random>.tmp` in the same directory.
pub(crate) fn write_atomic(target: &Path, prefix: &str, data: &[u8]) -> Result<()> {
    let dir = target.parent().unwrap_or(Path::new("."));
    let temp: PathBuf = dir.join(format!("{prefix}{}.tmp", random_u64()));
    let written = (|| {
        let mut file = create_private(&temp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        rename_with_retry(&temp, target)?;
        sync_parent_dir(target);
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written.map_err(|error| path_error("write", target, &error))
}

/// Indented JSON byte for byte as Go's `json.MarshalIndent(v, "", "  ")`
/// writes it.
pub(crate) fn go_json<T: Serialize>(value: &T) -> Result<String> {
    let text = serde_json::to_string_pretty(value)?;
    // Go escapes these; they can only occur inside JSON strings.
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Treats a JSON `null` as the field's default, as Go does.
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Go's zero `time.Time`, 0001-01-01T00:00:00Z.
pub(crate) fn zero_time() -> DateTime<FixedOffset> {
    let date = NaiveDate::from_ymd_opt(1, 1, 1).unwrap_or_default();
    date.and_time(Default::default()).and_utc().fixed_offset()
}

/// The current time in UTC.
pub(crate) fn now() -> DateTime<FixedOffset> {
    Utc::now().fixed_offset()
}

/// `RFC3339Nano` as Go writes it: no trailing zeros in the fraction, and "Z"
/// for a zero offset.
fn format_time(time: &DateTime<FixedOffset>) -> String {
    let mut text = time.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = time.nanosecond() % 1_000_000_000;
    if nanos != 0 {
        let fraction = format!("{nanos:09}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
    if time.offset().local_minus_utc() == 0 {
        text.push('Z');
    } else {
        text.push_str(&time.format("%:z").to_string());
    }
    text
}

fn parse_time<E: serde::de::Error>(text: &str) -> Result<DateTime<FixedOffset>, E> {
    DateTime::parse_from_rfc3339(text).map_err(E::custom)
}

/// Serde adapter for a Go `time.Time` field.
pub(crate) mod go_time {
    use super::*;

    pub fn serialize<S: Serializer>(time: &DateTime<FixedOffset>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format_time(time))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<FixedOffset>, D::Error> {
        match Option::<String>::deserialize(d)? {
            Some(text) => parse_time(&text),
            None => Ok(zero_time()),
        }
    }
}

/// Like [`go_time`], with Go's zero time read and written as `None`.
pub(crate) mod go_time_opt {
    use super::*;

    pub fn serialize<S: Serializer>(
        time: &Option<DateTime<FixedOffset>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        go_time::serialize(&time.unwrap_or_else(zero_time), s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<DateTime<FixedOffset>>, D::Error> {
        let time = go_time::deserialize(d)?;
        Ok((time != zero_time()).then_some(time))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_as_go_writes_them() {
        for text in [
            "2026-12-27T20:53:34.267060899Z",
            "2026-12-27T20:53:34.27098415Z",
            "2026-12-27T20:53:34Z",
            "2024-03-01T09:00:00.5+05:30",
            "0001-01-01T00:00:00Z",
        ] {
            let parsed = DateTime::parse_from_rfc3339(text).unwrap();
            assert_eq!(format_time(&parsed), text);
        }
        assert_eq!(format_time(&zero_time()), "0001-01-01T00:00:00Z");
    }

    #[test]
    fn json_escapes_like_go() {
        let text = go_json(&"<a & b>\u{2028}\u{7}\n").unwrap();
        assert_eq!(text, r#""\u003ca \u0026 b\u003e\u2028\u0007\n""#);
    }
}
