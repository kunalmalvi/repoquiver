//! Projects outside a git repository cannot ask git what is ignored, so the
//! root and nested .gitignore files are applied here.

use std::collections::HashMap;
use std::path::Path;

use regex::Regex;

use super::MAX_FILE_SIZE;
use crate::util;

struct Rule {
    /// Matches a path relative to the rule's directory.
    pattern: Regex,
    negate: bool,
    dir_only: bool,
}

pub(super) struct IgnoreTree<'a> {
    root: &'a Path,
    /// Rules by project-relative directory, "" for the root.
    rules: HashMap<String, Vec<Rule>>,
}

impl<'a> IgnoreTree<'a> {
    pub(super) fn new(root: &'a Path) -> Self {
        IgnoreTree {
            root,
            rules: HashMap::new(),
        }
    }

    fn load(&mut self, dir: &str) -> &[Rule] {
        if !self.rules.contains_key(dir) {
            let rules = read_rules(self.root, &self.root.join(dir).join(".gitignore"));
            self.rules.insert(dir.to_string(), rules);
        }
        &self.rules[dir]
    }

    /// Whether `rel` itself is ignored, assuming no parent is. The last
    /// matching rule wins, and deeper files are applied after shallower ones.
    pub(super) fn matches(&mut self, rel: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        let mut start = 0;
        loop {
            let dir = &rel[..start.max(1) - 1];
            let below = &rel[start..];
            for rule in self.load(dir) {
                if (is_dir || !rule.dir_only) && rule.pattern.is_match(below) {
                    ignored = !rule.negate;
                }
            }
            match below.find('/') {
                Some(at) => start += at + 1,
                None => return ignored,
            }
        }
    }

    /// Whether `rel` or any directory above it is ignored.
    pub(super) fn excludes(&mut self, rel: &str, is_dir: bool) -> bool {
        rel.match_indices('/')
            .any(|(at, _)| self.matches(&rel[..at], true))
            || self.matches(rel, is_dir)
    }
}

fn read_rules(root: &Path, file: &Path) -> Vec<Rule> {
    // Like git, do not follow a .gitignore that is a symbolic link.
    let linked = std::fs::symlink_metadata(file).is_ok_and(|info| info.is_symlink());
    if linked {
        return Vec::new();
    }
    util::read_within(root, file, MAX_FILE_SIZE).map_or_else(
        |_| Vec::new(),
        |data| {
            String::from_utf8_lossy(&data)
                .split('\n')
                .filter_map(parse_line)
                .collect()
        },
    )
}

fn parse_line(line: &str) -> Option<Rule> {
    let mut line = line.strip_suffix('\r').unwrap_or(line);
    while line.ends_with(' ') && !line.ends_with("\\ ") {
        line = &line[..line.len() - 1];
    }
    if line.starts_with('#') {
        return None;
    }
    let negate = line.starts_with('!');
    if negate {
        line = &line[1..];
    }
    let dir_only = line.ends_with('/');
    if dir_only {
        line = &line[..line.len() - 1];
    }
    // A slash anywhere anchors the pattern to the .gitignore's directory.
    let anchored = line.contains('/');
    line = line.strip_prefix('/').unwrap_or(line);
    if line.is_empty() {
        return None;
    }

    let mut expr = String::from(if anchored { "^" } else { "^(?:.*/)?" });
    let bytes = line.as_bytes();
    let literal = |expr: &mut String, at: usize| -> usize {
        let len = line[at..].chars().next().map_or(1, char::len_utf8);
        expr.push_str(&regex::escape(&line[at..at + len]));
        at + len
    };
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'*' if bytes.get(at + 1) == Some(&b'*') => {
                let segment_start = at == 0 || bytes[at - 1] == b'/';
                at += 2;
                if segment_start && bytes.get(at) == Some(&b'/') {
                    expr.push_str("(?:.*/)?"); // "**/": any number of directories
                    at += 1;
                } else if segment_start && at == bytes.len() {
                    expr.push_str(".*"); // "/**": everything below
                } else {
                    expr.push_str("[^/]*");
                }
            }
            b'*' => {
                expr.push_str("[^/]*");
                at += 1;
            }
            b'?' => {
                expr.push_str("[^/]");
                at += 1;
            }
            b'[' => match line[at + 1..].find(']') {
                Some(end) => {
                    expr.push_str(&character_class(&line[at + 1..at + 1 + end])?);
                    at += end + 2;
                }
                None => {
                    expr.push_str("\\[");
                    at += 1;
                }
            },
            b'\\' if at + 1 < bytes.len() => at = literal(&mut expr, at + 1),
            _ => at = literal(&mut expr, at),
        }
    }
    expr.push('$');
    Some(Rule {
        pattern: Regex::new(&expr).ok()?,
        negate,
        dir_only,
    })
}

/// A glob's bracket expression as a regex class. Characters that only the
/// regex syntax treats specially are escaped.
fn character_class(class: &str) -> Option<String> {
    let (negated, body) = match class.strip_prefix(['!', '^']) {
        Some(body) => (true, body),
        None => (false, class),
    };
    if body.is_empty() {
        return None;
    }
    let mut out = String::from(if negated { "[^" } else { "[" });
    let mut previous = None;
    for c in body.chars() {
        if matches!(c, '\\' | '[' | '&' | '~') || (c == '-' && previous == Some('-')) {
            out.push('\\');
        }
        out.push(c);
        previous = Some(c);
    }
    out.push(']');
    Some(out)
}
