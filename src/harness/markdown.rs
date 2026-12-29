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
4. **Always sync & verify after edits**: Immediately after editing, creating, or deleting code files, ALWAYS call `sync_after_edit(files, summary)` automatically. It updates the symbol/import graph, runs heuristic security and quality checks on the touched files (findings that were there before included), lists circular imports and affected tests to run, and records a session note for later. Review the findings and fix those your change introduced before replying."#;

/// The rule text of releases up to 2.2.0, still recognised as ours.
pub(super) const RELEASED_RULES: &str = r#"## RepoQuiver Autonomous Codebase Intelligence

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

/// The managed blocks of a file, and where text appended to it would go wrong.
struct Document {
    blocks: Vec<Block>,
    /// The offset of the line opening a code block that is never closed.
    open_fence: Option<usize>,
}

/// An open fenced code block.
struct Fence {
    mark: u8,
    length: usize,
    /// The column of the list item the fence opened in, or 0.
    column: usize,
    /// Offset of the opening line.
    start: usize,
}

/// The columns of white space a line starts with, and the text after them.
fn indented(line: &[u8]) -> (usize, &[u8]) {
    let mut column = 0;
    for (at, &c) in line.iter().enumerate() {
        match c {
            b' ' => column += 1,
            b'\t' => column += 4 - column % 4,
            _ => return (column, &line[at..]),
        }
    }
    (column, &[])
}

/// The length of the list marker, with its space, that a line starts with.
fn list_marker(text: &[u8]) -> usize {
    let digits = text.iter().take_while(|c| c.is_ascii_digit()).count();
    let mark = match text.get(digits) {
        Some(b'-' | b'*' | b'+') if digits == 0 => 1,
        Some(b'.' | b')') if (1..=9).contains(&digits) => digits + 1,
        _ => return 0,
    };
    let spaces = text[mark..].iter().take_while(|&&c| c == b' ').count();
    if spaces == 0 {
        0
    } else {
        mark + spaces
    }
}

/// The fence a line opens, as CommonMark defines it.
fn opening_fence(line: &[u8], start: usize) -> Option<Fence> {
    let (indent, mut text) = indented(line);
    if indent > 3 {
        return None;
    }
    let mut column = 0;
    loop {
        let skip = list_marker(text);
        if skip == 0 {
            break;
        }
        column = if column == 0 { indent } else { column } + skip;
        text = &text[skip..];
    }
    let mark = *text.first().filter(|&&c| c == b'`' || c == b'~')?;
    let length = text.iter().take_while(|&&c| c == mark).count();
    if length < 3 || (mark == b'`' && text[length..].contains(&b'`')) {
        return None;
    }
    Some(Fence {
        mark,
        length,
        column,
        start,
    })
}

impl Fence {
    fn is_closed_by(&self, line: &[u8]) -> bool {
        let (indent, text) = indented(line);
        let text = trim_space(text);
        indent < self.column + 4
            && text.len() >= self.length
            && text.iter().all(|&c| c == self.mark)
    }
}

fn closes_comment(line: &[u8]) -> bool {
    let mut ends = line.iter().enumerate().filter(|&(_, &c)| c == b'>');
    ends.any(|(at, _)| line[..at].ends_with(b"--"))
}

/// Every rule text RepoQuiver has written.
const WRITTEN_RULES: [&str; 3] = [AUTONOMOUS_RULES, RELEASED_RULES, WORKBENCH_RULES];

/// Whether the text between two markers is a rule exactly as RepoQuiver wrote it.
fn is_generated_block(block: &[u8]) -> bool {
    let text = normalize_text(block);
    WRITTEN_RULES
        .into_iter()
        .any(|rules| text == normalize_text(marked(rules).as_bytes()))
}

/// Finds the managed blocks. A marker counts only when it is alone on its line
/// and not in a code block, so prose and examples that show one are left alone.
/// A marker without its partner is an error, because guessing where the block
/// ends could delete text.
fn scan(content: &[u8]) -> Result<Document, String> {
    let mut blocks = Vec::new();
    let mut offset = 0;
    let mut open: Option<(usize, usize)> = None; // offset and line number
    let mut fence: Option<Fence> = None;
    let mut in_comment = false;
    // A block of ours inside a fence, kept in case the fence is never closed.
    let mut fenced_start = None;
    let mut fenced = Vec::new();
    for (number, line) in content.split_inclusive(|&c| c == b'\n').enumerate() {
        let text = line.strip_prefix("\u{feff}".as_bytes()).unwrap_or(line);
        let marker = trim_space(text);
        let (indent, rest) = indented(text);
        // A fence in a list item ends with the item.
        if fence
            .as_ref()
            .is_some_and(|f| indent < f.column && !marker.is_empty())
        {
            fence = None;
            fenced_start = None;
            fenced.clear();
        }
        if let Some(current) = &fence {
            if current.is_closed_by(text) {
                fence = None;
                fenced_start = None;
                fenced.clear();
            } else if marker == MARKER_START.as_bytes() {
                fenced_start = Some(offset);
            } else if marker == MARKER_END.as_bytes() {
                if let Some(start) = fenced_start.take() {
                    fenced.push(Block {
                        start,
                        end: offset + line.len(),
                    });
                }
            }
            offset += line.len();
            continue;
        }
        let is_code = indent > 3;
        if !is_code && marker == MARKER_START.as_bytes() {
            if let Some((_, start_line)) = open {
                return Err(format!(
                    "line {start_line}: {MARKER_START} has no end marker"
                ));
            }
            open = Some((offset, number + 1));
            in_comment = false;
        } else if !is_code && marker == MARKER_END.as_bytes() {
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
            in_comment = false;
        } else if in_comment {
            in_comment = !closes_comment(line);
        } else if !is_code && rest.starts_with(b"<!--") {
            in_comment = !closes_comment(rest);
        } else {
            fence = opening_fence(text, offset);
        }
        offset += line.len();
    }
    if let Some((_, start_line)) = open {
        return Err(format!(
            "line {start_line}: {MARKER_START} has no end marker"
        ));
    }
    let open_fence = fence.filter(|f| f.column == 0).map(|f| f.start);
    if open_fence.is_some() {
        // Earlier versions appended inside such a block; that text is ours.
        blocks.extend(
            fenced
                .into_iter()
                .filter(|b| is_generated_block(&content[b.start..b.end])),
        );
    }
    Ok(Document { blocks, open_fence })
}

fn marker_blocks(content: &[u8]) -> Result<Vec<Block>, String> {
    scan(content).map(|document| document.blocks)
}

/// The encoding of a file that UTF-8 text cannot be added to.
fn foreign_encoding(content: &[u8]) -> Option<&'static str> {
    match content {
        [0xff, 0xfe, 0, 0, ..] | [0, 0, 0xfe, 0xff, ..] => Some("UTF-32"),
        [0xff, 0xfe, ..] | [0xfe, 0xff, ..] => Some("UTF-16"),
        _ if content.contains(&0) => Some("UTF-16 or binary (it contains NUL bytes)"),
        _ => None,
    }
}

/// Removes the blank lines a text starts with, keeping the indentation of the
/// first line that has text, which in Markdown can make it a code block.
fn trim_blank_lines(text: &[u8]) -> &[u8] {
    let first = text.len() - trim_start(text, BLANK).len();
    let line = text[..first]
        .iter()
        .rposition(|&c| c == b'\n')
        .map_or(0, |at| at + 1);
    if first == text.len() {
        &[]
    } else {
        &text[line..]
    }
}

pub(super) fn marked(body: &str) -> String {
    format!("{MARKER_START}\n{}\n{MARKER_END}\n", body.trim())
}

/// Replaces the first managed block, or appends one.
pub(super) fn merge_marked(existing: &[u8], incoming: &str) -> Result<Vec<u8>, String> {
    if let Some(encoding) = foreign_encoding(existing) {
        return Err(format!(
            "the file is {encoding}, and adding UTF-8 text would corrupt it; \
             save it as UTF-8 and run init again"
        ));
    }
    let document = scan(existing)?;
    let block = incoming.trim().as_bytes();
    if let Some(first) = document.blocks.first() {
        let before = trim_end(&existing[..first.start], BLANK);
        let after = trim_blank_lines(&existing[first.end..]);
        let parts: Vec<&[u8]> = [before, block, after]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        let joined = parts.join(&b"\n\n"[..]);
        let mut out = trim_end(&joined, b"\r\n").to_vec();
        out.push(b'\n');
        return Ok(out);
    }
    // Appended after a code block that is never closed, the rules would be
    // part of it, so they go before it.
    if let Some(at) = document.open_fence {
        let before = trim_end(&existing[..at], BLANK);
        let mut out = before.to_vec();
        if !out.is_empty() {
            out.extend_from_slice(b"\n\n");
        }
        out.extend_from_slice(block);
        out.extend_from_slice(b"\n\n");
        out.extend_from_slice(&existing[at..]);
        return Ok(out);
    }
    let trimmed = trim_end(existing, BLANK);
    if trimmed.is_empty() {
        return Ok(incoming.as_bytes().to_vec());
    }
    Ok([trimmed, b"\n\n", block, b"\n"].concat())
}

/// Removes from a UTF-16 or binary file the block an earlier version appended to
/// it as UTF-8, restoring what was there. Nothing else in such a file is edited.
fn strip_foreign(existing: &[u8], encoding: &str) -> Result<Stripped, String> {
    let appended = marker_blocks(existing)?
        .into_iter()
        .find(|block| block.end == existing.len() && existing[..block.start].ends_with(b"\n\n"));
    if let Some(block) = appended {
        let mut rest = existing[..block.start - 2].to_vec();
        // Appending trimmed the last byte of a big-endian newline.
        if rest.starts_with(&[0xfe, 0xff]) && rest.len() % 2 == 1 {
            rest.push(b'\n');
        }
        return Ok(Stripped::Changed(rest));
    }
    // ASCII text in UTF-16 or UTF-32 is readable once the zero bytes are gone.
    let ascii: Vec<u8> = existing
        .iter()
        .copied()
        .filter(|&c| !matches!(c, 0 | 0xfe | 0xff))
        .collect();
    if marker_blocks(&ascii).map_or(true, |blocks| !blocks.is_empty()) {
        return Err(format!(
            "the file is {encoding}; save it as UTF-8 and run uninstall again"
        ));
    }
    Ok(Stripped::Unchanged)
}

/// Removes every managed block.
pub(super) fn strip_marked(existing: &[u8]) -> Result<Stripped, String> {
    if let Some(encoding) = foreign_encoding(existing) {
        return strip_foreign(existing, encoding);
    }
    let blocks = marker_blocks(existing)?;
    if blocks.is_empty() {
        return Ok(Stripped::Unchanged);
    }
    let mut parts: Vec<&[u8]> = Vec::new();
    let mut previous = 0;
    for block in blocks {
        let mut segment = trim_end(&existing[previous..block.start], BLANK);
        if previous > 0 {
            segment = trim_blank_lines(segment);
        }
        if !segment.is_empty() {
            parts.push(segment);
        }
        previous = block.end;
    }
    let after = trim_blank_lines(&existing[previous..]);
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
    WRITTEN_RULES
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
