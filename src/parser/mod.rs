//! Extracts imports, exports, and symbols from source files. Signatures only
//! until ported.

use crate::model::ParseResult;

/// The parser key for a path by extension, or "" when unsupported.
pub fn detect_language(_path: &str) -> &'static str {
    ""
}

/// Parses a file. `None` when the language is unsupported.
pub fn parse_source(_path: &str, _content: &[u8]) -> Option<ParseResult> {
    None
}

/// Whether a project-relative path looks like a test file.
pub fn is_test_path(_path: &str) -> bool {
    false
}

/// Replaces the spans (start/end pairs) with spaces, keeping line and column
/// positions. `content` must be the CRLF-normalized source.
pub fn blank_spans(content: &str, spans: &[u32]) -> String {
    let mut out = content.as_bytes().to_vec();
    for pair in spans.chunks_exact(2) {
        let end = (pair[1] as usize).min(out.len());
        for byte in out.iter_mut().take(end).skip(pair[0] as usize) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
