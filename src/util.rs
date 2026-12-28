//! Behaviour shared across modules that must match the previous implementation:
//! slash-separated path handling and string quoting. Also the guarded reads for
//! files that a project names.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

/// Caps a file read by name, such as a manifest or a config file.
pub const MAX_NAMED_FILE_BYTES: u64 = 4 << 20;

/// Reads a file of a project. A repository can commit a link to a device, to
/// the server's stdin or to a file elsewhere, so this reads only a regular file
/// of at most `limit` bytes that is inside `root` once links are resolved.
pub fn read_within(root: &Path, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let real = fs::canonicalize(path)?;
    if !real.starts_with(fs::canonicalize(root)?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "resolves outside the project",
        ));
    }
    read_regular(&real, limit)
}

/// Reads a regular file of at most `limit` bytes. Never blocks on a pipe and
/// never reads a device.
pub fn read_regular(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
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
    let too_large = || {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("larger than {limit} bytes"),
        )
    };
    if meta.len() > limit {
        return Err(too_large());
    }
    // Growing as it is read would leave up to half of the buffer unused.
    let mut data = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0) + 1);
    file.take(limit.saturating_add(1)).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(data)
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
