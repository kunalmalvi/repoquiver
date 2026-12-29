//! What the git history says about where a task's changes belong: the files
//! that commits with similar messages touched. Commit messages are only
//! compared with the query, never shown.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{identifier_parts, is_letter_or_digit, is_stop_word, stem};

/// The latest commits that are read.
pub(in crate::indexer) const HISTORY_COMMITS: usize = 2000;
/// A query of fewer words names something rather than describes a task, and
/// is ranked by what the files say alone.
pub(super) const TASK_WORDS: usize = 3;
/// The past commits whose files count, the most similar ones.
const SIMILAR_COMMITS: usize = 30;
/// Commits touching more files, such as formatting sweeps, say little about
/// where a change belongs.
const MAX_SIMILAR_FILES: usize = 30;
/// What the file with the most similar history gains, relative to the best
/// lexical score.
const SIMILAR_WEIGHT: f64 = 0.5;
/// BM25 over commit messages. Their length says less than a file's does.
const K1: f64 = 1.2;
const B: f64 = 0.5;
/// Longer words are hashes and data rather than words.
const MAX_WORD_BYTES: usize = 64;
const MAX_MESSAGE_BYTES: usize = 500;

/// The words and files of recent commits.
pub(in crate::indexer) struct History {
    /// Latest first.
    commits: Vec<PastCommit>,
    /// For each word of the messages, the commits using it and how often.
    postings: HashMap<String, Vec<(usize, usize)>>,
    average_words: f64,
}

struct PastCommit {
    words: usize,
    files: Vec<String>,
}

impl History {
    /// From the message and the files of each commit, latest first.
    pub(in crate::indexer) fn new(log: Vec<(String, Vec<String>)>) -> History {
        let mut postings: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        let mut commits = Vec::with_capacity(log.len());
        let mut total = 0;
        for (at, (message, files)) in log.into_iter().enumerate() {
            let mut counts: HashMap<String, usize> = HashMap::new();
            each_word(
                crate::util::take_bytes(&message, MAX_MESSAGE_BYTES),
                |word| *counts.entry(word).or_default() += 1,
            );
            let words = counts.values().sum();
            total += words;
            for (word, count) in counts {
                postings.entry(word).or_default().push((at, count));
            }
            commits.push(PastCommit { words, files });
        }
        History {
            average_words: (total as f64 / commits.len().max(1) as f64).max(1.0),
            commits,
            postings,
        }
    }

    /// Raises the scores of the files that history ties to the query. Only
    /// files that already matched it are given, so none is listed for its
    /// history alone.
    pub(super) fn rerank(&self, query: &str, files: &mut [(&str, &mut f64)]) {
        let best = files.iter().map(|(_, score)| **score).fold(0.0, f64::max);
        let similar = self.similar(query);
        for (path, score) in files.iter_mut() {
            if let Some(share) = similar.get(*path) {
                **score += SIMILAR_WEIGHT * best * share;
            }
        }
    }

    /// How strongly the commits most like the query point to each file, 1 for
    /// the strongest.
    fn similar(&self, query: &str) -> HashMap<&str, f64> {
        // Ordered, so that sums of floats do not differ from run to run.
        let mut words = BTreeSet::new();
        each_word(query, |word| {
            words.insert(word);
        });
        let count = self.commits.len() as f64;
        let mut scores: HashMap<usize, f64> = HashMap::new();
        for word in &words {
            let Some(found) = self.postings.get(word) else {
                continue;
            };
            let idf = (1.0 + (count - found.len() as f64 + 0.5) / (found.len() as f64 + 0.5)).ln();
            for &(at, frequency) in found {
                let length = self.commits[at].words as f64 / self.average_words;
                let frequency = frequency as f64;
                *scores.entry(at).or_default() +=
                    idf * frequency * (K1 + 1.0) / (frequency + K1 * (1.0 - B + B * length));
            }
        }
        let mut ranked: Vec<(usize, f64)> = scores
            .into_iter()
            .filter(|&(at, _)| (1..=MAX_SIMILAR_FILES).contains(&self.commits[at].files.len()))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked.truncate(SIMILAR_COMMITS);

        let mut files: HashMap<&str, f64> = HashMap::new();
        for (at, score) in ranked {
            let touched = &self.commits[at].files;
            // Squared, so that close matches count for much more than the many
            // weak ones; a commit of many files says less about each.
            let share = score * score / (touched.len() as f64).sqrt();
            for file in touched {
                *files.entry(file).or_default() += share;
            }
        }
        let most = files.values().copied().fold(0.0, f64::max);
        if most > 0.0 {
            files.values_mut().for_each(|share| *share /= most);
        }
        files
    }
}

/// The stemmed words of a text, identifiers also by their parts.
fn each_word(text: &str, mut add: impl FnMut(String)) {
    for word in text.split(|c| !(is_letter_or_digit(c) || c == '_')) {
        if word.len() < 2 || word.len() > MAX_WORD_BYTES {
            continue;
        }
        let lower = word.to_lowercase();
        if is_stop_word(&lower) {
            continue;
        }
        let parts = identifier_parts(word);
        if parts.len() > 1 {
            for part in parts.iter().filter(|p| p.len() >= 2 && !is_stop_word(p)) {
                add(stem(part));
            }
        }
        add(stem(&lower));
    }
}

/// A number that changes whenever HEAD moves, from the size and time of its
/// log, without running git. 0 when there is no log to look at.
pub(in crate::indexer) fn head_stamp(root: &Path) -> u64 {
    let Some(meta) = git_dir(root).and_then(|dir| fs::metadata(dir.join("logs").join("HEAD")).ok())
    else {
        return 0;
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos() as u64);
    // The log only grows, except when it is expired.
    modified.rotate_left(20) ^ meta.len()
}

/// The git directory of the work tree `root` is in.
pub(in crate::indexer) fn git_dir(root: &Path) -> Option<PathBuf> {
    root.ancestors().find_map(|dir| {
        let dot_git = dir.join(".git");
        let meta = fs::metadata(&dot_git).ok()?;
        if meta.is_dir() {
            return Some(dot_git);
        }
        // A linked worktree or a submodule names its git directory in a file.
        if !meta.is_file() || meta.len() > 4096 {
            return None;
        }
        let content = fs::read_to_string(&dot_git).ok()?;
        Some(dir.join(content.strip_prefix("gitdir:")?.trim()))
    })
}
