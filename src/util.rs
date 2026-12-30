//! Behaviour shared across modules that must match the previous implementation:
//! slash-separated path handling and string quoting. Also the guarded reads for
//! files that a project names.

use std::cell::RefCell;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Caps a file read by name, such as a manifest or a config file.
pub const MAX_NAMED_FILE_BYTES: u64 = 4 << 20;

/// A file modified this recently may be written again without its size or times
/// changing, because coarse timestamps can hide a second write.
const RACY_WINDOW: Duration = Duration::from_secs(2);

/// Nanoseconds since the Unix epoch.
pub(crate) fn unix_nanos(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i64,
        Err(before) => -(before.duration().as_nanos() as i64),
    }
}

/// The inode change time in nanoseconds, which moves when a file is written,
/// renamed over another, or has its times or permissions set. 0 where the
/// system has none.
pub(crate) fn change_time(meta: &Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ctime()
            .saturating_mul(1_000_000_000)
            .saturating_add(meta.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// Whether a file modified then could still change unnoticed.
pub(crate) fn just_written(modified: SystemTime) -> bool {
    !SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age > RACY_WINDOW)
}

/// What a file looked like, to tell whether it has changed since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    length: u64,
    modified: i64,
    changed: i64,
    /// It had just been written, so a later look cannot rely on the rest.
    pub recent: bool,
}

impl Stamp {
    /// `None` when there is nothing at `path`.
    pub(crate) fn of(path: &Path) -> Option<Stamp> {
        let meta = fs::metadata(path).ok()?;
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        Some(Stamp {
            length: meta.len(),
            modified: unix_nanos(modified),
            changed: change_time(&meta),
            recent: meta.is_file() && just_written(modified),
        })
    }

    /// Whether `path`, stamped `before`, may hold something else now.
    pub(crate) fn differs(before: Option<Stamp>, path: &Path) -> bool {
        match (before, Stamp::of(path)) {
            (Some(before), Some(now)) => {
                before.recent
                    || (Stamp {
                        recent: false,
                        ..now
                    }) != before
            }
            (before, now) => before.is_some() != now.is_some(),
        }
    }
}

/// The files [`read_within`] was asked for, and what each looked like then.
pub(crate) type Reads = Vec<(PathBuf, Option<Stamp>)>;

thread_local! {
    static READS: RefCell<Option<Reads>> = const { RefCell::new(None) };
}

/// Runs `run`, noting every file it asks [`read_within`] for on this thread,
/// whether or not the file exists.
pub(crate) fn recording_reads<T>(run: impl FnOnce() -> T) -> (T, Reads) {
    READS.set(Some(Vec::new()));
    let result = run();
    (result, READS.take().unwrap_or_default())
}

/// Reads a file of a project. A repository can commit a link to a device, to
/// the server's stdin or to a file elsewhere, so this reads only a regular file
/// of at most `limit` bytes that is inside `root` once links are resolved.
pub fn read_within(root: &Path, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    READS.with_borrow_mut(|reads| {
        if let Some(reads) = reads {
            reads.push((path.to_path_buf(), Stamp::of(path)));
        }
    });
    let real = fs::canonicalize(path)?;
    if !real.starts_with(fs::canonicalize(root)?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "resolves outside the project",
        ));
    }
    read_regular(&real, limit)
}

/// Opens a regular file to read. Never blocks on a pipe and never opens what
/// is not a file.
pub fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    let file = options.open(path)?;
    // Checked on the open file, so that it cannot be swapped afterwards.
    let meta = file.metadata()?;
    if meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            "is a directory",
        ));
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// Reads a regular file of at most `limit` bytes; `u64::MAX` reads any that
/// fits in memory. Never blocks on a pipe and never reads a device.
pub fn read_regular(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = open_regular(path)?;
    let length = file.metadata()?.len();
    let too_large = || {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("larger than {limit} bytes"),
        )
    };
    if length > limit {
        return Err(too_large());
    }
    // Sized at once: growing as it is read would leave up to half unused. A
    // file too large for memory is an error, not the end of the server.
    let mut data = Vec::new();
    let expected = usize::try_from(length).map_err(|_| io::ErrorKind::OutOfMemory)?;
    data.try_reserve_exact(expected.saturating_add(1))
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    file.take(limit.saturating_add(1)).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(data)
}

/// The fewest paths of one directory that [`group_paths`] writes together.
const PATHS_TO_GROUP: usize = 3;

/// Paths for a list in a reply, with those of one directory written together,
/// as `dir/{a.go, b.go, c.go}`, so that the directory is not repeated. They
/// keep the order in which each directory first appears.
pub(crate) fn group_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut directories: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut at = std::collections::HashMap::new();
    for path in paths {
        let split = path.rfind('/').map_or(0, |slash| slash + 1);
        let (directory, name) = path.split_at(split);
        let index = *at.entry(directory).or_insert_with(|| {
            directories.push((directory, Vec::new()));
            directories.len() - 1
        });
        directories[index].1.push(name);
    }
    let mut lines = Vec::new();
    for (directory, names) in directories {
        let plain = |name: &&str| !name.contains([',', '{', '}']);
        if !directory.is_empty() && names.len() >= PATHS_TO_GROUP && names.iter().all(plain) {
            lines.push(format!("{directory}{{{}}}", names.join(", ")));
        } else {
            lines.extend(names.iter().map(|name| format!("{directory}{name}")));
        }
    }
    lines
}

/// The final extension of a path including its dot, or "". Unlike
/// `Path::extension`, ".env" has the extension ".env".
pub fn ext(path: &str) -> &str {
    let name = path
        .rsplit(['/', std::path::MAIN_SEPARATOR])
        .next()
        .unwrap_or("");
    match name.rfind('.') {
        Some(at) => &name[at..],
        None => "",
    }
}

/// The last element of a slash path ("." for an empty path).
pub fn base(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// Lexically normalizes a slash path ("." when nothing is left).
pub fn clean(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if matches!(parts.last(), Some(&last) if last != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

/// Everything but the last element of a slash path ("." when there is none).
pub fn dir(path: &str) -> String {
    match path.rfind('/') {
        Some(at) => clean(&path[..=at]),
        None => ".".to_string(),
    }
}

/// Joins non-empty elements with slashes and normalizes the result.
pub fn join(parts: &[&str]) -> String {
    let joined: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    if joined.is_empty() {
        return String::new();
    }
    clean(&joined.join("/"))
}

/// A native path written with forward slashes.
pub fn to_slash(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' {
        text.into_owned()
    } else {
        text.replace(std::path::MAIN_SEPARATOR, "/")
    }
}

/// A double-quoted, escaped form of a string.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c if c.is_control() || (c.is_whitespace() && c != ' ') => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The longest start of `text` of at most `limit` bytes.
pub fn take_bytes(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The first `limit` characters.
pub fn take_chars(text: &str, limit: usize) -> &str {
    match text.char_indices().nth(limit) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_rules() {
        assert_eq!(ext(".env"), ".env");
        assert_eq!(ext("a/b.tar.gz"), ".gz");
        assert_eq!(ext("a.d/file"), "");
        assert_eq!(base("a/b/"), "b");
        assert_eq!(clean("a/./b/../../c"), "c");
        assert_eq!(clean("../a/.."), "..");
        assert_eq!(dir("a.go"), ".");
        assert_eq!(dir("x/y/z"), "x/y");
        assert_eq!(join(&["a", "", "../b"]), "b");
        assert_eq!(quote("a\"b\n"), "\"a\\\"b\\n\"");
    }

    #[cfg(unix)]
    #[test]
    fn project_files_are_read_only_when_regular_small_and_inside() {
        use std::os::unix::fs::symlink;
        let (project, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = project.path();
        let read = |name: &str| read_within(root, &root.join(name), 8);
        fs::write(root.join("ok"), "12345678").unwrap();
        fs::write(root.join("big"), "123456789").unwrap();
        fs::write(outside.path().join("secret"), "x").unwrap();
        symlink("ok", root.join("inside")).unwrap();
        symlink(outside.path().join("secret"), root.join("escape")).unwrap();
        symlink("/dev/zero", root.join("zero")).unwrap();
        symlink("/dev/stdin", root.join("stdin")).unwrap();
        let fifo = std::ffi::CString::new(root.join("fifo").to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

        assert_eq!(read("ok").unwrap(), b"12345678");
        assert_eq!(read("inside").unwrap(), b"12345678");
        for name in ["big", "escape", "zero", "stdin", "fifo", "."] {
            assert!(read(name).is_err(), "read {name}");
        }
        assert_eq!(read("none").unwrap_err().kind(), io::ErrorKind::NotFound);
        // Without the containment check, devices and pipes are still refused.
        for name in ["zero", "fifo"] {
            assert!(read_regular(&root.join(name), 8).is_err(), "read {name}");
        }
    }
}
