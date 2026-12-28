//! The managed blocks in rule files. Files are handled as bytes, so text that
//! is not UTF-8 is carried through unchanged.

pub(super) const MARKER_START: &str = "<!-- REPOQUIVER:AUTO:START -->";
pub(super) const MARKER_END: &str = "<!-- REPOQUIVER:AUTO:END -->";

/// Written into CLAUDE.md, .cursor/rules/repoquiver.mdc, .windsurfrules,
/// .github/copilot-instructions.md, and AGENTS.md.
pub(super) const AUTONOMOUS_RULES: &str = r#"## RepoQuiver Autonomous Codebase Intelligence

RepoQuiver is connected via MCP and watches this repository automatically. Operate it completely autonomously without asking the user to run, index, or update it:

1. **Orient automatically**: On your first turn or when starting a new task, call `get_harness_brief()` (or read `repoquiver://brief`) and `get_task_context(task, file_path)` instead of scanning files manually.
2. **Navigate by symbols**: Use `find_symbol(query, include_body=true)` and `find_references(symbol)` for exact definitions and call sites.
3. **Check blast radius before edits**: Before modifying shared or core files, call `analyze_impact(file_path, symbol)` to inspect transitive dependents, callers, and affected test files.
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call `sync_after_edit(files, summary)` automatically. It incrementally updates the symbol/import graph, checks for security regressions or circular imports, lists affected tests to run, and persists project memory for future sessions. Fix any reported regressions before replying."#;

/// The rule text the web workbench of earlier versions wrote.
pub(super) const WORKBENCH_RULES: &str = r#"## RepoQuiver Autonomous Codebase Intelligence

RepoQuiver is connected via MCP and auto-watches this repository. Operate it completely autonomously without asking the user to run, index, or update it:

1. **Orient automatically**: On your first turn or when starting a new task, call `get_harness_brief()` (or read `repoquiver://brief`) and `get_task_context(task, file_path)` instead of scanning files manually.
2. **Navigate by symbols**: Use `find_symbol(query, include_body=true)` and `find_references(symbol)` for exact definitions and call sites.
3. **Check blast radius before edits**: Before modifying shared or core files, call `analyze_impact(file_path, symbol)` to inspect dependents, callers, and affected tests.
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call `sync_after_edit(files, summary)` automatically. It incrementally updates the symbol/import graph, checks for security regressions or circular imports, reports affected tests to run, and updates persistent project memory for future sessions. Fix any reported regressions before replying."#;

pub(super) const CURSOR_RULE_PATH: &str = ".cursor/rules/repoquiver.mdc";
pub(super) const CURSOR_FRONTMATTER: &str = "---\ndescription: Autonomous RepoQuiver MCP codebase intelligence and mandatory post-edit sync\nglobs: \"**/*\"\nalwaysApply: true\n---\n";

/// New content of a file when something of ours was removed from it.
pub(super) enum Stripped {
    Unchanged,
    /// Nothing but our content was there.
    Empty,
    Changed(Vec<u8>),
}

const BLANK: &[u8] = b" \t\r\n";

fn trim_start<'a>(text: &'a [u8], set: &[u8]) -> &'a [u8] {
    let start = text
        .iter()
        .position(|c| !set.contains(c))
        .unwrap_or(text.len());
    &text[start..]
}

fn trim_end<'a>(text: &'a [u8], set: &[u8]) -> &'a [u8] {
    let end = text
        .iter()
        .rposition(|c| !set.contains(c))
        .map_or(0, |at| at + 1);
    &text[..end]
}

/// Removes Unicode white space from both ends, stopping at bytes that are not
/// UTF-8.
pub(super) fn trim_space(text: &[u8]) -> &[u8] {
    let mut start = 0;
    let first = text.utf8_chunks().next().map_or("", |chunk| chunk.valid());
    start += first.len() - first.trim_start().len();
    let rest = &text[start..];
    let last = rest.utf8_chunks().last();
    let trailing = match &last {
        Some(chunk) if chunk.invalid().is_empty() => {
            chunk.valid().len() - chunk.valid().trim_end().len()
        }
        _ => 0,
    };
    &rest[..rest.len() - trailing]
}

/// A managed block, as byte offsets of its first line and of what follows it.
struct Block {
    start: usize,
    end: usize,
}

/// Finds the managed blocks. A marker counts only when it is alone on its line,
/// so prose that mentions one is left alone. A marker without its partner is an
/// error, because guessing where the block ends could delete text.
fn marker_blocks(content: &[u8]) -> Result<Vec<Block>, String> {
    let mut blocks = Vec::new();
    let mut offset = 0;
    let mut open: Option<(usize, usize)> = None; // offset and line number
    for (number, line) in content.split_inclusive(|&c| c == b'\n').enumerate() {
        let marker = trim_space(line.strip_prefix("\u{feff}".as_bytes()).unwrap_or(line));
        if marker == MARKER_START.as_bytes() {
            if let Some((_, start_line)) = open {
                return Err(format!(
                    "line {start_line}: {MARKER_START} has no end marker"
                ));
            }
            open = Some((offset, number + 1));
        } else if marker == MARKER_END.as_bytes() {
            let Some((start, _)) = open.take() else {
                return Err(format!(
                    "line {}: {MARKER_END} has no start marker",
                    number + 1
                ));
            };
            blocks.push(Block {
                start,
                end: offset + line.len(),
            });
        }
        offset += line.len();
    }
    if let Some((_, start_line)) = open {
        return Err(format!(
            "line {start_line}: {MARKER_START} has no end marker"
        ));
    }
    Ok(blocks)
}

pub(super) fn marked(body: &str) -> String {
    format!("{MARKER_START}\n{}\n{MARKER_END}\n", body.trim())
}

/// Replaces the first managed block, or appends one.
pub(super) fn merge_marked(existing: &[u8], incoming: &str) -> Result<Vec<u8>, String> {
    let blocks = marker_blocks(existing)?;
    let block = incoming.trim().as_bytes();
    if let Some(first) = blocks.first() {
        let before = trim_end(&existing[..first.start], BLANK);
        let after = trim_start(&existing[first.end..], BLANK);
        let parts: Vec<&[u8]> = [before, block, after]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        let joined = parts.join(&b"\n\n"[..]);
        let mut out = trim_end(&joined, b"\r\n").to_vec();
        out.push(b'\n');
        return Ok(out);
    }
    let trimmed = trim_end(existing, BLANK);
    if trimmed.is_empty() {
        return Ok(incoming.as_bytes().to_vec());
    }
    Ok([trimmed, b"\n\n", block, b"\n"].concat())
}

/// Removes every managed block.
pub(super) fn strip_marked(existing: &[u8]) -> Result<Stripped, String> {
    let blocks = marker_blocks(existing)?;
    if blocks.is_empty() {
        return Ok(Stripped::Unchanged);
    }
    let mut parts: Vec<&[u8]> = Vec::new();
    let mut previous = 0;
    for block in blocks {
        let mut segment = trim_end(&existing[previous..block.start], BLANK);
        if previous > 0 {
            segment = trim_start(segment, BLANK);
        }
        if !segment.is_empty() {
            parts.push(segment);
        }
        previous = block.end;
    }
    let after = trim_start(&existing[previous..], BLANK);
    if !after.is_empty() {
        parts.push(trim_end(after, b"\r\n"));
    }
    if parts.is_empty() {
        return Ok(Stripped::Empty);
    }
    let mut out = parts.join(&b"\n\n"[..]);
    out.push(b'\n');
    Ok(Stripped::Changed(out))
}

/// The text without a BOM, with LF line endings and no surrounding space.
pub(super) fn normalize_text(text: &[u8]) -> Vec<u8> {
    let text = text.strip_prefix("\u{feff}".as_bytes()).unwrap_or(text);
    let mut unix = Vec::with_capacity(text.len());
    for (i, &c) in text.iter().enumerate() {
        if c != b'\r' || text.get(i + 1) != Some(&b'\n') {
            unix.push(c);
        }
    }
    trim_space(&unix).to_vec()
}

fn generated_cursor_rule(rules: &str) -> String {
    format!("{CURSOR_FRONTMATTER}\n{rules}")
}

/// Whether text is an unmarked rule exactly as an earlier version wrote it,
/// which makes it safe to replace or delete.
fn is_generated_cursor_rule(text: &[u8]) -> bool {
    let text = normalize_text(text);
    [AUTONOMOUS_RULES, WORKBENCH_RULES]
        .into_iter()
        .any(|rules| text == normalize_text(generated_cursor_rule(rules).as_bytes()))
}

/// Updates the rule file only where it is ours: inside the markers, or the
/// whole file when it is unedited. `None` means the file is somebody else's.
pub(super) fn merge_cursor_rule(
    existing: &[u8],
    generated: &str,
) -> Result<Option<Vec<u8>>, String> {
    if !marker_blocks(existing)?.is_empty() {
        return merge_marked(existing, &marked(AUTONOMOUS_RULES)).map(Some);
    }
    if normalize_text(existing).is_empty() || is_generated_cursor_rule(existing) {
        return Ok(Some(generated.as_bytes().to_vec()));
    }
    Ok(None)
}

pub(super) fn strip_cursor_rule(existing: &[u8]) -> Result<Stripped, String> {
    if is_generated_cursor_rule(existing) {
        return Ok(Stripped::Empty);
    }
    Ok(match strip_marked(existing)? {
        Stripped::Changed(rest)
            if normalize_text(&rest) == normalize_text(CURSOR_FRONTMATTER.as_bytes()) =>
        {
            Stripped::Empty
        }
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trimming_follows_unicode_and_keeps_invalid_bytes() {
        assert_eq!(trim_space(b"\xc2\xa0 a \xe3\x80\x80\n"), b"a");
        assert_eq!(trim_space(b" \xff \n"), b"\xff");
        assert_eq!(trim_space(b" a\xa0 "), b"a\xa0");
        assert_eq!(trim_space(b" \n "), b"");
    }

    // The hash of the workbench rule as it was generated, so that a typo in
    // WORKBENCH_RULES cannot go unnoticed.
    #[test]
    fn workbench_rule_text_matches_history() {
        use sha2::{Digest, Sha256};
        let text = normalize_text(generated_cursor_rule(WORKBENCH_RULES).as_bytes());
        let hash: String = Sha256::digest(text)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hash,
            "c5ac2eb3b318470a42920650593af939eddb47d82812a195134f5070094fb3b0"
        );
    }
}
