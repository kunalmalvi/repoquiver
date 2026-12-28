//! Vue and Svelte single-file components. Their `<script>` blocks are read as
//! JavaScript or TypeScript with everything else blanked, so lines and columns
//! stay those of the file. Markup and styles count as non-code.

use super::{parse_with_grammar, tree, Lang};
use crate::model::ParseResult;
use crate::util::ext;

/// Whether a path names a single-file component.
pub fn is_component(path: &str) -> bool {
    matches!(ext(path).to_lowercase().as_str(), ".vue" | ".svelte")
}

/// What the script blocks of a component hold.
struct Scripts {
    lang: Lang,
    /// The byte ranges of the blocks' contents, in order.
    blocks: Vec<(usize, usize)>,
    /// Scripts kept in other files: `<script src="…">`.
    sources: Vec<String>,
}

/// Parses a component from its CRLF-normalized text.
pub(super) fn parse(path: &str, text: &str) -> ParseResult {
    let scripts = read(text);
    let mut code: Vec<u8> = text
        .bytes()
        .map(|byte| if byte == b'\n' { byte } else { b' ' })
        .collect();
    let mut outside = Vec::new();
    let mut at = 0;
    for &(start, end) in &scripts.blocks {
        code[start..end].copy_from_slice(&text.as_bytes()[start..end]);
        outside.push((at, start));
        at = end;
    }
    outside.push((at, text.len()));
    outside.retain(|(start, end)| start < end);
    // Blocks start and end beside ASCII brackets, so this is still UTF-8.
    let code = String::from_utf8_lossy(&code);

    let mut result = parse_with_grammar(scripts.lang, path, &code);
    if result.lexed {
        tree::add_spans(&mut result.non_code, &outside);
    }
    let language = if scripts.lang == Lang::JavaScript {
        "js"
    } else {
        "ts"
    };
    result.language = language.to_string();
    for source in scripts.sources {
        if !result.imports.contains(&source) {
            result.imports.push(source);
        }
    }
    result
}

fn read(text: &str) -> Scripts {
    let mut scripts = Scripts {
        lang: Lang::JavaScript,
        blocks: Vec::new(),
        sources: Vec::new(),
    };
    let mut at = 0;
    while let Some(found) = text.get(at..).and_then(|rest| rest.find('<')) {
        let open = at + found;
        let rest = &text[open..];
        if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(text.len(), |end| open + end + 3);
            continue;
        }
        // Styles are skipped whole: their text could look like a tag.
        let Some(name) = ["script", "style"]
            .into_iter()
            .find(|name| starts_tag(rest, name))
        else {
            at = open + 1;
            continue;
        };
        let tag = read_tag(text, open + 1 + name.len());
        if tag.self_closing {
            at = tag.end;
            continue;
        }
        let close = closing_tag(text, tag.end, name);
        at = close;
        if name != "script" {
            continue;
        }
        if let Some(source) = tag.attribute("src") {
            scripts.sources.push(source.to_string());
        }
        let data = tag.attribute("type").is_some_and(|kind| {
            !matches!(
                kind,
                "module" | "text/javascript" | "text/typescript" | "application/javascript"
            )
        });
        if data || text[tag.end..close].trim().is_empty() {
            continue;
        }
        match tag.attribute("lang") {
            Some("ts" | "typescript") if scripts.lang == Lang::JavaScript => {
                scripts.lang = Lang::TypeScript;
            }
            Some("tsx") => scripts.lang = Lang::Tsx,
            _ => {}
        }
        scripts.blocks.push((tag.end, close));
    }
    scripts
}

/// Whether `text` starts the opening tag `<name`.
fn starts_tag(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .get(1..=name.len())
        .is_some_and(|found| found.eq_ignore_ascii_case(name.as_bytes()))
        && bytes
            .get(name.len() + 1)
            .is_none_or(|&b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
}

/// Where the closing tag of `name` starts, or the end of the text.
fn closing_tag(text: &str, from: usize, name: &str) -> usize {
    text[from..]
        .match_indices("</")
        .map(|(at, _)| from + at)
        .find(|&at| starts_tag(&text[at + 1..], name))
        .unwrap_or(text.len())
}

struct Tag<'a> {
    attributes: Vec<(&'a str, &'a str)>,
    /// Just past the `>`.
    end: usize,
    self_closing: bool,
}

impl<'a> Tag<'a> {
    fn attribute(&self, name: &str) -> Option<&'a str> {
        self.attributes
            .iter()
            .find(|(found, _)| found.eq_ignore_ascii_case(name))
            .map(|&(_, value)| value)
    }
}

/// Reads the attributes of a tag from after its name. A `>` in quotes, as in
/// `generic="T extends Record<string, U>"`, does not end it.
fn read_tag(text: &str, from: usize) -> Tag<'_> {
    let bytes = text.as_bytes();
    let space = |b: u8| b.is_ascii_whitespace();
    let skip = |mut at: usize, wanted: &dyn Fn(u8) -> bool| {
        while bytes.get(at).is_some_and(|&b| wanted(b)) {
            at += 1;
        }
        at
    };
    let mut tag = Tag {
        attributes: Vec::new(),
        end: text.len(),
        self_closing: false,
    };
    let mut at = from;
    loop {
        at = skip(at, &space);
        match bytes.get(at) {
            None => return tag,
            Some(b'>') => {
                tag.end = at + 1;
                return tag;
            }
            Some(b'/') => {
                tag.self_closing = bytes.get(at + 1) == Some(&b'>');
                at += 1;
                continue;
            }
            Some(_) => {}
        }
        let name_end = skip(at + 1, &|b| !space(b) && !matches!(b, b'=' | b'>' | b'/'));
        let name = text.get(at..name_end).unwrap_or_default();
        at = skip(name_end, &space);
        let mut value = "";
        if bytes.get(at) == Some(&b'=') {
            at = skip(at + 1, &space);
            let (start, end) = match bytes.get(at) {
                Some(&quote @ (b'"' | b'\'')) => {
                    let end = skip(at + 1, &|b| b != quote);
                    (at + 1, end)
                }
                _ => (at, skip(at, &|b| !space(b) && b != b'>')),
            };
            value = text.get(start..end).unwrap_or_default();
            // Past a closing quote, if that is what ended the value.
            at = end + usize::from(start > at);
        }
        tag.attributes.push((name, value));
    }
}
