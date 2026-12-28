//! Safe editing of files inside a project: every change is planned before any
//! is made, links may not lead out of the project, and writes are atomic.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::util;

/// An I/O error in the words of the previous implementation.
pub(crate) fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    let text = match (error.raw_os_error(), text.rfind(" (os error ")) {
        (Some(_), Some(at)) => &text[..at],
        _ => &text,
    };
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn failed(op: &str, path: &Path, error: &io::Error) -> String {
    format!("{op} {}: {}", path.display(), reason(error))
}

/// Resolves "." and ".." by name alone, without looking at the file system.
pub(crate) fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// The working directory as the shell names it, which keeps the links in it.
fn working_dir() -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(named) = std::env::var_os("PWD").map(PathBuf::from) {
            if named.is_absolute() {
                let dot = fs::metadata(".")?;
                if fs::metadata(&named).is_ok_and(|m| (m.dev(), m.ino()) == (dot.dev(), dot.ino()))
                {
                    return Ok(named);
                }
            }
        }
    }
    std::env::current_dir()
}

/// An absolute, lexically clean form of a path.
pub(super) fn absolute(path: &Path) -> io::Result<PathBuf> {
    #[cfg(unix)]
    if !path.is_absolute() {
        return Ok(lexical_clean(&working_dir()?.join(path)));
    }
    if path.as_os_str().is_empty() {
        return working_dir().map(|dir| lexical_clean(&dir));
    }
    std::path::absolute(path).map(|full| lexical_clean(&full))
}

/// Follows every link in an absolute path.
#[cfg(unix)]
pub(crate) fn eval_symlinks(path: &Path) -> Result<PathBuf, String> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut rest = path.as_os_str().as_bytes().to_vec();
    let mut dest = PathBuf::from("/");
    let mut links = 0;
    let mut at = 0;
    loop {
        while rest.get(at) == Some(&b'/') {
            at += 1;
        }
        let end = rest[at..]
            .iter()
            .position(|&c| c == b'/')
            .map_or(rest.len(), |n| at + n);
        match &rest[at..end] {
            b"" => return Ok(dest),
            b"." => {}
            b".." => {
                dest.pop();
            }
            part => {
                let next = dest.join(OsStr::from_bytes(part));
                let info = fs::symlink_metadata(&next).map_err(|e| failed("lstat", &next, &e))?;
                if info.is_symlink() {
                    links += 1;
                    if links > 255 {
                        return Err("EvalSymlinks: too many links".to_string());
                    }
                    let link = fs::read_link(&next).map_err(|e| failed("readlink", &next, &e))?;
                    let mut followed = link.as_os_str().as_bytes().to_vec();
                    if link.is_absolute() {
                        dest = PathBuf::from("/");
                    }
                    followed.extend_from_slice(&rest[end..]);
                    rest = followed;
                    at = 0;
                    continue;
                }
                if !info.is_dir() && end < rest.len() {
                    return Err("not a directory".to_string());
                }
                dest = next;
            }
        }
        at = end;
    }
}

/// Follows every link in an absolute path.
#[cfg(not(unix))]
pub(crate) fn eval_symlinks(path: &Path) -> Result<PathBuf, String> {
    let full = fs::canonicalize(path).map_err(|e| failed("lstat", path, &e))?;
    let text = full.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => PathBuf::from(format!(r"\\{share}")),
            None => PathBuf::from(rest),
        },
        None => full,
    })
}

/// One harness file as it will be after install or uninstall.
pub(super) struct PendingFile {
    /// The first project-relative name that reached this file.
    pub rel: String,
    /// Location on disk, with links resolved.
    path: PathBuf,
    pub content: Vec<u8>,
    pub present: bool,
    pub changed: bool,
    /// Reached through a link: empty it instead of deleting it.
    pub linked: bool,
    /// Why this file must not be written.
    refused: Option<String>,
}

impl PendingFile {
    pub fn set(&mut self, content: Vec<u8>) -> Result<(), String> {
        if self.present && content == self.content {
            return Ok(());
        }
        if let Some(why) = &self.refused {
            return Err(why.clone());
        }
        (self.content, self.present, self.changed) = (content, true, true);
        Ok(())
    }

    pub fn remove(&mut self) -> Result<(), String> {
        if !self.present {
            return Ok(());
        }
        if let Some(why) = &self.refused {
            return Err(why.clone());
        }
        (self.content, self.present, self.changed) = (Vec::new(), false, true);
        Ok(())
    }
}

/// Collects every edit before any is made, so that one unreadable or malformed
/// file leaves all of them untouched.
pub(super) struct ChangeSet {
    /// The project root with links resolved.
    root: PathBuf,
    pub files: Vec<PendingFile>,
}

/// The bytes of a file of the project at `root`, or `None` when there is no
/// file there.
fn read_optional(root: &Path, path: &Path) -> Result<Option<Vec<u8>>, String> {
    // NotADirectory: a parent is a regular file. There is nothing to read, and
    // the path has already been marked as not writable.
    let absent = |e: &io::Error| {
        matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        )
    };
    match util::read_within(root, path, util::MAX_NAMED_FILE_BYTES) {
        Ok(data) => Ok(Some(data)),
        Err(e) if absent(&e) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::IsADirectory => Err(failed("read", path, &e)),
        Err(e) => Err(failed("open", path, &e)),
    }
}

impl ChangeSet {
    pub fn new(root: &Path) -> Result<Self, String> {
        let root = eval_symlinks(root).map_err(|e| format!("resolve project root: {e}"))?;
        Ok(ChangeSet {
            root,
            files: Vec::new(),
        })
    }

    /// Reads a harness file. Two names for the same file, such as AGENTS.md
    /// linked to CLAUDE.md, share one pending edit.
    pub fn open(&mut self, rel: &str) -> Result<&mut PendingFile, String> {
        let (path, linked, refused) = resolve_target(&self.root, rel);
        if let Some(at) = self.files.iter().position(|f| f.path == path) {
            self.files[at].linked |= linked;
            return Ok(&mut self.files[at]);
        }
        // What must not be written may also not be readable, such as a link out
        // of the project. The refusal then says more than the failed read.
        let data = read_optional(&self.root, &path).map_err(|e| {
            refused
                .clone()
                .unwrap_or_else(|| format!("read {rel}: {e}"))
        })?;
        self.files.push(PendingFile {
            rel: rel.to_string(),
            path,
            present: data.is_some(),
            content: data.unwrap_or_default(),
            changed: false,
            linked,
            refused,
        });
        let last = self.files.len() - 1;
        Ok(&mut self.files[last])
    }

    pub fn commit(&self) -> Result<(), String> {
        for file in self.files.iter().filter(|f| f.changed) {
            let mut content = file.content.as_slice();
            if !file.present {
                if !file.linked {
                    match fs::remove_file(&file.path) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => {
                            return Err(format!(
                                "remove {}: {}",
                                file.rel,
                                failed("remove", &file.path, &e)
                            ));
                        }
                        _ => continue,
                    }
                }
                if crate::util::ext(&file.rel) == ".json" {
                    content = b"{}\n";
                }
            }
            if let Some(parent) = file.path.parent() {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o755);
                builder.create(parent).map_err(|e| {
                    format!(
                        "mkdir {}: {}",
                        parent.display(),
                        failed("mkdir", parent, &e)
                    )
                })?;
            }
            write_atomic(&file.path, content).map_err(|e| format!("write {}: {e}", file.rel))?;
        }
        Ok(())
    }
}

/// Follows the links between root and rel. When a write through them would land
/// outside the project (a repository can commit such a link), returns why,
/// along with the unresolved path for reading.
fn resolve_target(root: &Path, rel: &str) -> (PathBuf, bool, Option<String>) {
    let unresolved = lexical_clean(&root.join(rel));
    let parts: Vec<&str> = rel.split('/').collect();
    let mut current = root.to_path_buf();
    let mut linked = false;
    for (i, part) in parts.iter().enumerate() {
        let last = i == parts.len() - 1;
        let mut next = current.join(part);
        let mut info = match fs::symlink_metadata(&next) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                next.extend(&parts[i + 1..]);
                return (next, linked, None);
            }
            Err(e) => {
                let why = format!("check {rel}: {}", failed("lstat", &next, &e));
                return (unresolved, linked, Some(why));
            }
        };
        if info.is_symlink() {
            let target = match eval_symlinks(&next) {
                Ok(target) => target,
                Err(e) => {
                    let why = format!("refusing to write {rel}: broken symlink: {e}");
                    return (unresolved, linked, Some(why));
                }
            };
            if !target.starts_with(root) {
                let why = format!(
                    "refusing to write {rel}: it links to {}, outside the project (remove the link or choose another --harness)",
                    target.display()
                );
                return (unresolved, linked, Some(why));
            }
            linked |= last;
            next = target;
            info = match fs::metadata(&next) {
                Ok(info) => info,
                Err(e) => {
                    let why = format!("check {rel}: {}", failed("stat", &next, &e));
                    return (unresolved, linked, Some(why));
                }
            };
        }
        // Windows reports a child of a regular file as merely missing, so check here.
        if !last && !info.is_dir() {
            let why = format!("refusing to write {rel}: {part} is not a directory");
            return (unresolved, linked, Some(why));
        }
        current = next;
    }
    (current, linked, None)
}

/// Removes a temporary file that was not renamed into place.
struct RemoveOnDrop<'a>(&'a Path);

impl Drop for RemoveOnDrop<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

/// Replaces a file through a temporary file in the same directory, keeping the
/// permissions of the file it replaces.
fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let existing = match fs::metadata(path) {
        Ok(info) => Some(info.permissions()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(failed("stat", path, &e)),
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}-{nanos}.tmp", std::process::id()));
    let temp = PathBuf::from(name);

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    let existing = existing.map(|mut permissions| {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() & 0o777);
        permissions
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(existing.as_ref().map_or(0o644, |p| p.mode()));
    }
    let mut file = options.open(&temp).map_err(|e| failed("open", &temp, &e))?;
    let _cleanup = RemoveOnDrop(&temp);
    file.write_all(data)
        .map_err(|e| failed("write", &temp, &e))?;
    file.sync_all().map_err(|e| failed("sync", &temp, &e))?;
    drop(file);
    // A new file follows the umask; a replaced one keeps its exact mode.
    if let Some(permissions) = existing {
        fs::set_permissions(&temp, permissions).map_err(|e| failed("chmod", &temp, &e))?;
    }
    // Windows refuses to replace a file that is open elsewhere; retry briefly.
    let mut attempt = 0;
    loop {
        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= 40 => {
                return Err(format!(
                    "rename {} {}: {}",
                    temp.display(),
                    path.display(),
                    reason(&e)
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
        attempt += 1;
    }
}
