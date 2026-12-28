//! Private directories for servers that must not see the project as it is.
//!
//! Java and Kotlin servers run build tools, scripts, and annotation processors
//! that a project configures. They are given a copy holding nothing but source
//! files, so that there is no configuration for them to obey.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::project::within;
use crate::harness::files::{eval_symlinks, reason};

/// How the names of scratch directories begin. The process id, a time, and a
/// count follow.
const PREFIX: &str = "repoquiver-lsp-";
/// The file in a scratch directory that its owner keeps locked. The system
/// releases the lock however the owner ends.
const OWNER: &str = ".owner";

/// A directory only this user can read, removed when dropped.
pub(super) struct Scratch {
    pub path: PathBuf,
    /// The locked owner file; `None` where files cannot be locked.
    owner: Option<File>,
}

impl Scratch {
    pub fn new(project: &Path) -> Result<Scratch, String> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let temp = std::env::temp_dir();
        let temp = eval_symlinks(&std::path::absolute(&temp).map_err(|e| reason(&e))?)?;
        if within(project, &temp) {
            return Err("the temporary directory is inside the project".to_string());
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = temp.join(format!("{PREFIX}{}-{nanos}-{count}", std::process::id()));
        let mut builder = fs::DirBuilder::new();
        builder.recursive(false); // fails if anything is already there
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&path)
            .map_err(|e| format!("mkdir {}: {}", path.display(), reason(&e)))?;
        let owner = claim(&path).ok();
        Ok(Scratch { path, owner })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.owner = None; // Windows cannot remove a directory with open files
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Creates the owner file of a new directory. It gets its name only once it is
/// locked, so that no other process can take it for abandoned.
fn claim(directory: &Path) -> io::Result<File> {
    let unnamed = directory.join(format!("{OWNER}.new"));
    let file = File::create_new(&unnamed)?;
    file.try_lock()?;
    fs::rename(unnamed, directory.join(OWNER))?;
    Ok(file)
}

/// Whether `name` is one `Scratch::new` gives.
fn is_scratch_name(name: &str) -> bool {
    let numbers = |rest: &str| {
        let parts: Vec<&str> = rest.split('-').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    name.strip_prefix(PREFIX).is_some_and(numbers)
}

/// Removes the scratch directories in `temp` that killed runs left behind: real
/// directories of this user whose owner file is no longer locked. Anything else
/// is left alone.
pub(super) fn remove_stale(temp: &Path) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(is_scratch_name) {
            continue;
        }
        let path = entry.path();
        // Of the entry itself, not of what a link points to.
        let Ok(info) = fs::symlink_metadata(&path) else {
            continue;
        };
        #[cfg(unix)]
        // SAFETY: geteuid takes no arguments and cannot fail.
        if std::os::unix::fs::MetadataExt::uid(&info) != unsafe { libc::geteuid() } {
            continue;
        }
        if !info.is_dir() {
            continue;
        }
        let Ok(owner) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.join(OWNER))
        else {
            continue;
        };
        if owner.try_lock().is_ok() {
            drop(owner);
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// How files are arranged in a mirror.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Layout {
    /// As in the project.
    Project,
    /// Under `src/<package>/`, which is where Java expects them, so that no
    /// source roots have to be guessed. Equal names go to `src2/`, `src3/`, …
    JavaPackages,
    /// As in the project, except that no two files share a name, which the
    /// Swift compiler does not accept within one module.
    UniqueNames,
}

/// `rel`, renamed if its file name is taken. `names` maps each name in use, in
/// lower case, to the path holding it.
fn unique_name(names: &mut HashMap<String, String>, rel: &str) -> PathBuf {
    let name = crate::util::base(rel);
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut candidate = name.to_string();
    let mut number = 1;
    while names
        .get(&candidate.to_lowercase())
        .is_some_and(|holder| holder != rel)
    {
        number += 1;
        candidate = format!("{stem}~{number}.{extension}");
    }
    names.insert(candidate.to_lowercase(), rel.to_string());
    Path::new(rel).with_file_name(candidate)
}

pub(super) const SOURCE_ROOTS: [&str; 8] = [
    "src", "src2", "src3", "src4", "src5", "src6", "src7", "src8",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Change {
    Created = 1,
    Changed = 2,
    Deleted = 3,
}

struct Mirrored {
    hash: String,
    /// Relative to the mirror.
    at: PathBuf,
}

/// A copy of the project's source files.
pub(super) struct Mirror {
    pub root: PathBuf,
    layout: Layout,
    /// By project path.
    files: BTreeMap<String, Mirrored>,
    /// Project paths by mirror path.
    origins: HashMap<PathBuf, String>,
    /// File names in use, for `Layout::UniqueNames`.
    names: HashMap<String, String>,
}

/// A project path that stays below the directory it is joined to.
fn contained(rel: &str) -> bool {
    !rel.is_empty()
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// The package a Java file declares, as path segments.
fn java_package(source: &str) -> Vec<String> {
    let mut rest = source.strip_prefix('\u{feff}').unwrap_or(source);
    // Skips space and comments.
    fn blank(mut text: &str) -> &str {
        loop {
            text = text.trim_start();
            if let Some(line) = text.strip_prefix("//") {
                text = line.split_once('\n').map_or("", |(_, after)| after);
            } else if let Some(block) = text.strip_prefix("/*") {
                text = block.split_once("*/").map_or("", |(_, after)| after);
            } else {
                return text;
            }
        }
    }
    fn word(text: &str) -> (&str, &str) {
        let end = text
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(text.len());
        text.split_at(end)
    }
    let mut segments = Vec::new();
    let (keyword, mut after) = word(blank(rest));
    if keyword != "package" {
        return segments;
    }
    loop {
        let (segment, next) = word(blank(after));
        if segment.is_empty() {
            return Vec::new();
        }
        segments.push(segment.to_string());
        rest = blank(next);
        match rest.strip_prefix('.') {
            Some(more) => after = more,
            None => {
                return if rest.starts_with(';') {
                    segments
                } else {
                    Vec::new()
                }
            }
        }
    }
}

impl Mirror {
    /// An empty mirror in `root`, which is created.
    pub fn new(root: PathBuf, layout: Layout) -> io::Result<Mirror> {
        fs::create_dir_all(&root)?;
        if layout == Layout::JavaPackages {
            for name in SOURCE_ROOTS {
                fs::create_dir_all(root.join(name))?;
            }
        }
        Ok(Mirror {
            root,
            layout,
            files: BTreeMap::new(),
            origins: HashMap::new(),
            names: HashMap::new(),
        })
    }

    /// Where the server sees a project file.
    pub fn path(&self, rel: &str) -> Option<PathBuf> {
        self.files.get(rel).map(|f| self.root.join(&f.at))
    }

    /// The project path behind a file of the mirror.
    pub fn origin(&self, inside: &Path) -> Option<&str> {
        self.origins.get(inside).map(String::as_str)
    }

    /// Where to put a file, or `None` when it cannot be placed.
    fn place(&mut self, rel: &str, content: &[u8]) -> Option<PathBuf> {
        match self.layout {
            Layout::Project => return Some(PathBuf::from(rel)),
            // A manifest is a program, and a server that sees one may run it.
            Layout::UniqueNames if super::swift::is_manifest(rel) => return None,
            Layout::UniqueNames => return Some(unique_name(&mut self.names, rel)),
            Layout::JavaPackages => {}
        }
        let name = crate::util::base(rel);
        // A module declaration would hide every package it does not list.
        if name == "module-info.java" {
            return None;
        }
        let package: PathBuf = java_package(&String::from_utf8_lossy(content))
            .into_iter()
            .collect();
        SOURCE_ROOTS
            .iter()
            .map(|root| Path::new(root).join(&package).join(name))
            .find(|at| self.origins.get(at).is_none_or(|origin| origin == rel))
    }

    fn remove(&mut self, rel: &str) -> Option<PathBuf> {
        let old = self.files.remove(rel)?;
        self.origins.remove(&old.at);
        let full = self.root.join(&old.at);
        let _ = fs::remove_file(&full);
        Some(full)
    }

    /// Makes the mirror hold `files` (project path to content hash) as they are
    /// in `project` now. Returns what changed, by mirror path.
    pub fn update(
        &mut self,
        project: &Path,
        files: &HashMap<String, String>,
    ) -> io::Result<Vec<(PathBuf, Change)>> {
        let mut changes = Vec::new();
        let gone: Vec<String> = self
            .files
            .keys()
            .filter(|rel| !files.contains_key(*rel))
            .cloned()
            .collect();
        for rel in gone {
            changes.extend(self.remove(&rel).map(|at| (at, Change::Deleted)));
        }
        let mut current: Vec<(&String, &String)> =
            files.iter().filter(|(rel, _)| contained(rel)).collect();
        current.sort();
        for (rel, hash) in current {
            if self.files.get(rel).is_some_and(|f| f.hash == *hash) {
                continue;
            }
            let content = crate::util::read_within(
                project,
                &project.join(rel),
                crate::util::MAX_NAMED_FILE_BYTES,
            )
            .ok();
            let at = content
                .as_deref()
                .and_then(|content| self.place(rel, content));
            let old = self.files.get(rel).map(|f| f.at.clone());
            if old.is_some() && old != at {
                changes.extend(self.remove(rel).map(|at| (at, Change::Deleted)));
            }
            let (Some(content), Some(at)) = (content, at) else {
                continue;
            };
            let full = self.root.join(&at);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&full, content)?;
            let change = if old.as_ref() == Some(&at) {
                Change::Changed
            } else {
                Change::Created
            };
            self.origins.insert(at.clone(), rel.clone());
            self.files.insert(
                rel.clone(),
                Mirrored {
                    hash: hash.clone(),
                    at,
                },
            );
            changes.push((full, change));
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_read_past_comments() {
        let segments = |source: &str| java_package(source).join("/");
        assert_eq!(
            segments("\u{feff}// x\n/* package no; */\npackage a . b /* c */ .d;\n"),
            "a/b/d"
        );
        assert_eq!(segments("class A {}\n"), "");
        assert_eq!(segments("package ..;"), "");
        assert_eq!(segments("package a/../b;"), "");
        assert_eq!(segments("/* unterminated"), "");
    }

    #[test]
    fn only_abandoned_directories_are_removed() {
        let (project, temp) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let make = |name: &str| {
            let path = temp.path().join(name);
            fs::create_dir_all(path.join("mirror/src")).unwrap();
            path
        };
        // Its owner was killed: the file is there and nothing holds it.
        let abandoned = make("repoquiver-lsp-1-2-3");
        fs::write(abandoned.join(OWNER), "").unwrap();
        // In use: claimed, as `Scratch::new` does.
        let held = make("repoquiver-lsp-4-5-6");
        let _owner = claim(&held).unwrap();
        // Not ours to judge.
        let unclaimed = make("repoquiver-lsp-7-8-9");
        let other = make("repoquiver-lsp-old");
        fs::write(other.join(OWNER), "").unwrap();
        #[cfg(unix)]
        let linked = {
            let target = make("elsewhere");
            fs::write(target.join(OWNER), "").unwrap();
            let link = temp.path().join("repoquiver-lsp-10-11-12");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            (link, target)
        };

        remove_stale(temp.path());
        assert!(!abandoned.exists());
        assert!(held.exists() && unclaimed.exists() && other.exists());
        #[cfg(unix)]
        assert!(linked.0.exists() && linked.1.join("mirror").exists());

        // A live `Scratch` is claimed, and goes when dropped.
        let scratch = Scratch::new(project.path()).unwrap();
        assert!(scratch.path.join(OWNER).is_file());
        let name = scratch.path.file_name().unwrap().to_str().unwrap();
        assert!(is_scratch_name(name), "{name}");
    }

    #[test]
    fn java_files_are_arranged_by_package_and_kept_current() {
        let project = tempfile::tempdir().unwrap();
        let scratch = Scratch::new(project.path()).unwrap();
        let put = |rel: &str, text: &str| {
            let full = project.path().join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, text).unwrap();
        };
        put("one/src/A.java", "package p.q;\n");
        put("two/src/A.java", "package p.q;\n");
        put("module-info.java", "module m {}\n");
        put("pom.xml", "<project/>");
        let mut files: HashMap<String, String> = [
            "one/src/A.java",
            "two/src/A.java",
            "module-info.java",
            "../x",
        ]
        .map(|rel| (rel.to_string(), "1".to_string()))
        .into();
        let mut mirror = Mirror::new(scratch.path.join("mirror"), Layout::JavaPackages).unwrap();
        assert_eq!(mirror.update(project.path(), &files).unwrap().len(), 2);
        let first = mirror.path("one/src/A.java").unwrap();
        assert_eq!(first, mirror.root.join("src/p/q/A.java"));
        assert_eq!(
            mirror.path("two/src/A.java").unwrap(),
            mirror.root.join("src2/p/q/A.java")
        );
        assert_eq!(
            mirror.origin(Path::new("src2/p/q/A.java")),
            Some("two/src/A.java")
        );
        assert_eq!(mirror.path("module-info.java"), None);

        assert!(mirror.update(project.path(), &files).unwrap().is_empty());
        put("one/src/A.java", "package r;\n");
        files.insert("one/src/A.java".into(), "2".into());
        files.remove("two/src/A.java");
        let mut changes = mirror.update(project.path(), &files).unwrap();
        changes.sort();
        let want = [
            (mirror.root.join("src/p/q/A.java"), Change::Deleted),
            (mirror.root.join("src/r/A.java"), Change::Created),
            (mirror.root.join("src2/p/q/A.java"), Change::Deleted),
        ];
        assert_eq!(changes, want);
        assert!(!first.exists());

        let path = scratch.path.clone();
        drop(scratch);
        assert!(!path.exists());
    }

    #[test]
    fn equal_file_names_are_made_unique_and_manifests_left_out() {
        let project = tempfile::tempdir().unwrap();
        let mut files = HashMap::new();
        for rel in [
            "a/Util.swift",
            "b/util.swift",
            "c/Util.swift",
            "Package.swift",
        ] {
            let full = project.path().join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, rel).unwrap();
            files.insert(rel.to_string(), "1".to_string());
        }
        let scratch = Scratch::new(project.path()).unwrap();
        let mut mirror = Mirror::new(scratch.path.join("mirror"), Layout::UniqueNames).unwrap();
        mirror.update(project.path(), &files).unwrap();
        for (rel, at) in [
            ("a/Util.swift", "a/Util.swift"),
            ("b/util.swift", "b/util~2.swift"),
            ("c/Util.swift", "c/Util~3.swift"),
        ] {
            assert_eq!(mirror.path(rel), Some(mirror.root.join(at)), "{rel}");
            assert_eq!(mirror.origin(Path::new(at)), Some(rel));
        }
        assert_eq!(mirror.path("Package.swift"), None);
    }
}
