//! Optional limits on what gets indexed. Each is off unless set, and whatever
//! they leave out is counted, so that replies can say the index is incomplete.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::time::Duration;

/// The limits of one indexer. `None` means there is none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budgets {
    /// Files larger than this many bytes are left out.
    pub max_file_size: Option<u64>,
    /// No more than this many files are indexed, the first in path order.
    pub max_files: Option<usize>,
    /// Files are taken in path order while their sizes add up to no more.
    pub max_total_size: Option<u64>,
    /// No file is added while the process holds more memory than this.
    pub max_memory: Option<u64>,
    /// How long one scan may go on starting to read files.
    pub index_timeout: Option<Duration>,
    /// Replaces the parser's two seconds per file.
    pub parse_timeout: Option<Duration>,
}

/// Why a file is not in the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeftOut {
    Size,
    Count,
    Total,
    Memory,
    Time,
    Unreadable,
}

const REASONS: [(LeftOut, &str); 6] = [
    (LeftOut::Size, "over max_file_size"),
    (LeftOut::Count, "over max_files"),
    (LeftOut::Total, "over max_total_size"),
    (LeftOut::Memory, "over max_memory"),
    (LeftOut::Time, "past index_timeout"),
    (LeftOut::Unreadable, "unreadable"),
];

/// How many left-out files are named.
const EXAMPLES: usize = 5;

/// What the last scan of the whole project did not index.
#[derive(Clone, Debug, Default)]
pub(crate) struct Gaps {
    counts: [usize; REASONS.len()],
    examples: Vec<String>,
}

impl Gaps {
    pub(crate) fn add(&mut self, why: LeftOut, path: &str) {
        self.counts[why as usize] += 1;
        if self.examples.len() < EXAMPLES {
            self.examples.push(path.to_string());
        }
    }

    pub(crate) fn total(&self) -> usize {
        self.counts.iter().sum()
    }

    /// "3 files left out (2 over max_files, 1 unreadable; such as a.py)", or
    /// `None` when nothing was.
    pub(crate) fn summary(&self) -> Option<String> {
        let total = self.total();
        if total == 0 {
            return None;
        }
        let mut text = format!("{total} {} left out (", plural(total));
        let reasons = REASONS
            .iter()
            .filter(|(why, _)| self.counts[*why as usize] > 0);
        for (at, (why, label)) in reasons.enumerate() {
            let separator = if at == 0 { "" } else { ", " };
            let _ = write!(text, "{separator}{} {label}", self.counts[*why as usize]);
        }
        let _ = write!(text, "; such as {})", self.examples.join(", "));
        Some(text)
    }
}

pub(crate) fn plural(count: usize) -> &'static str {
    if count == 1 {
        "file"
    } else {
        "files"
    }
}

impl Budgets {
    /// Whether which files are indexed depends on the other files.
    pub(crate) fn project_wide(&self) -> bool {
        self.max_files.is_some() || self.max_total_size.is_some()
    }

    /// Those of `files`, which are in path order, that the size and count
    /// limits admit. The others are recorded in `gaps`.
    pub(crate) fn admit(&self, root: &Path, files: Vec<String>, gaps: &mut Gaps) -> Vec<String> {
        if self.max_file_size.is_none() && !self.project_wide() {
            return files;
        }
        let mut total = 0_u64;
        let mut admitted = Vec::new();
        for rel in files {
            // What is not a plain file is left to the reader to refuse.
            let size = fs::symlink_metadata(root.join(&rel))
                .ok()
                .filter(fs::Metadata::is_file)
                .map_or(0, |meta| meta.len());
            if self.max_file_size.is_some_and(|max| size > max) {
                gaps.add(LeftOut::Size, &rel);
            } else if self.max_files.is_some_and(|max| admitted.len() >= max) {
                gaps.add(LeftOut::Count, &rel);
            } else if self.max_total_size.is_some_and(|max| size > max - total) {
                gaps.add(LeftOut::Total, &rel);
            } else {
                total = total.saturating_add(size);
                admitted.push(rel);
            }
        }
        admitted
    }

    /// Whether the process already holds as much memory as it may.
    pub(crate) fn out_of_memory(&self) -> bool {
        self.max_memory
            .is_some_and(|max| resident_bytes().is_some_and(|now| now > max))
    }
}

/// The memory the process holds, in bytes, where the platform tells.
#[cfg(target_os = "linux")]
pub(crate) fn resident_bytes() -> Option<u64> {
    let statm = fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_ascii_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: sysconf has no requirements.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    u64::try_from(page)
        .ok()
        .map(|page| pages.saturating_mul(page))
}

#[cfg(target_os = "macos")]
pub(crate) fn resident_bytes() -> Option<u64> {
    // SAFETY: the structure holds only integers, for which zero is a value.
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: the kernel writes at most `size` bytes into `info`.
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            std::ptr::addr_of_mut!(info).cast(),
            size,
        )
    };
    (written == size).then_some(info.pti_resident_size)
}

#[cfg(windows)]
pub(crate) fn resident_bytes() -> Option<u64> {
    /// `PROCESS_MEMORY_COUNTERS`.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quotas: [usize; 4],
        page_file: usize,
        peak_page_file: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            size: u32,
        ) -> i32;
    }
    let mut counters = Counters::default();
    let size = std::mem::size_of::<Counters>() as u32;
    counters.size = size;
    // SAFETY: the handle is this process's own, and at most `size` bytes are
    // written into `counters`.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some(counters.working_set as u64)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn resident_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::Budgets;
    use crate::indexer::Indexer;
    use crate::storage::MemoryStorage;

    /// Three files in path order, the middle one far the largest.
    fn project() -> TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a.py"), "def helper():\n    pass\n").unwrap();
        let big = format!("def big():\n    helper()\n{}", "# x\n".repeat(1000));
        fs::write(root.path().join("b.py"), big).unwrap();
        fs::write(root.path().join("c.py"), "def use():\n    helper()\n").unwrap();
        root
    }

    fn indexed(root: &TempDir, budgets: Budgets) -> Indexer {
        let mut indexer = Indexer::new(root.path(), 2, Box::new(MemoryStorage::default()));
        indexer.set_budgets(budgets);
        indexer.index("").unwrap();
        indexer
    }

    fn paths(indexer: &Indexer) -> Vec<String> {
        indexer.files(0).iter().map(|f| f.path.clone()).collect()
    }

    #[test]
    fn nothing_is_left_out_without_budgets() {
        let root = project();
        let indexer = indexed(&root, Budgets::default());
        assert_eq!(paths(&indexer), ["a.py", "b.py", "c.py"]);
        assert_eq!(indexer.left_out(), None);
        assert_eq!(indexer.incomplete_note(), None);
    }

    #[test]
    fn each_size_and_count_budget_leaves_out_and_says_so() {
        let root = project();
        for (budgets, kept, reason) in [
            (
                Budgets {
                    max_file_size: Some(1024),
                    ..Budgets::default()
                },
                ["a.py", "c.py"],
                "1 file left out (1 over max_file_size; such as b.py)",
            ),
            (
                Budgets {
                    max_files: Some(2),
                    ..Budgets::default()
                },
                ["a.py", "b.py"],
                "1 file left out (1 over max_files; such as c.py)",
            ),
            (
                Budgets {
                    max_total_size: Some(100),
                    ..Budgets::default()
                },
                ["a.py", "c.py"],
                "1 file left out (1 over max_total_size; such as b.py)",
            ),
        ] {
            let indexer = indexed(&root, budgets);
            assert_eq!(paths(&indexer), kept, "{budgets:?}");
            assert_eq!(indexer.left_out().as_deref(), Some(reason));
            let note = indexer.incomplete_note().unwrap();
            assert!(
                note.starts_with("Note: the index is incomplete: 1 file"),
                "{note}"
            );
        }
    }

    #[test]
    fn time_and_memory_budgets_add_nothing_but_keep_what_is_indexed() {
        let root = project();
        for budgets in [
            Budgets {
                index_timeout: Some(Duration::from_nanos(1)),
                ..Budgets::default()
            },
            Budgets {
                max_memory: Some(1),
                ..Budgets::default()
            },
        ] {
            let mut indexer = indexed(&root, budgets);
            // Where the platform tells no memory use, that budget does nothing.
            if budgets.max_memory.is_some() && super::resident_bytes().is_none() {
                continue;
            }
            assert_eq!(indexer.node_count(), 0, "{budgets:?}");
            assert!(indexer.left_out().unwrap().starts_with("3 files left out"));

            indexer.set_budgets(Budgets::default());
            indexer.index("").unwrap();
            indexer.set_budgets(budgets);
            indexer.index("").unwrap();
            assert_eq!(indexer.node_count(), 3, "unchanged files stay: {budgets:?}");
            assert_eq!(indexer.left_out(), None);
        }
    }

    #[test]
    fn an_edit_that_outgrows_a_budget_is_reported_by_the_next_query() {
        let root = project();
        let budgets = Budgets {
            max_file_size: Some(8 * 1024),
            ..Budgets::default()
        };
        let indexer = indexed(&root, budgets);
        fs::write(root.path().join("c.py"), "# x\n".repeat(3000)).unwrap();
        indexer.update_files(&["c.py"]).unwrap();
        assert_eq!(paths(&indexer), ["a.py", "b.py"]);
        indexer.ensure_fresh(None).unwrap();
        assert!(indexer.left_out().unwrap().contains("such as c.py"));
    }

    #[test]
    fn a_new_file_takes_its_place_in_path_order() {
        let root = project();
        let budgets = Budgets {
            max_files: Some(2),
            ..Budgets::default()
        };
        let indexer = indexed(&root, budgets);
        fs::write(root.path().join("0.py"), "def first():\n    pass\n").unwrap();
        indexer.update_files(&["0.py"]).unwrap();
        indexer.ensure_fresh(None).unwrap();
        assert_eq!(paths(&indexer), ["0.py", "a.py"]);
    }

    #[test]
    fn a_short_parse_budget_leaves_files_searchable_and_says_so() {
        let root = tempfile::tempdir().unwrap();
        let slow = "def f():\n    pass\n".repeat(20_000);
        fs::write(root.path().join("slow.py"), slow).unwrap();
        let budgets = Budgets {
            parse_timeout: Some(Duration::from_nanos(1)),
            ..Budgets::default()
        };
        let indexer = indexed(&root, budgets);
        assert_eq!(indexer.node_count(), 1);
        let note = indexer.incomplete_note().unwrap();
        assert!(note.contains("1 file only partly parsed"), "{note}");
    }
}
