//! Data shared by the parsers, the index, and the tools. Field names follow the
//! JSON used on disk and in tool output.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exported: bool,
    pub location: Location,
}

impl Symbol {
    /// `Parent.name` for members, otherwise the name.
    pub fn qualified_name(&self) -> String {
        if self.parent.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.parent, self.name)
        }
    }
}

/// What a parser extracted from one file.
#[derive(Clone, Debug, Default)]
pub struct ParseResult {
    pub file: String,
    pub language: String,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub symbols: Vec<Symbol>,
    /// Names that may be modules rather than symbols, such as `app.models`
    /// for `from app import models`.
    pub sub_imports: Vec<String>,
    /// Those of `imports` and `sub_imports` that are only needed by a type
    /// checker, such as `import type`.
    pub type_imports: Vec<String>,
    /// Modules whose exports are all passed on, as in `export * from './x'`.
    pub star_exports: Vec<String>,
    /// `non_code` holds the positions of all comments and literal text.
    pub lexed: bool,
    /// Start and end byte offsets, in pairs, into the CRLF-normalized source.
    pub non_code: Vec<u32>,
    /// The parser gave up, possibly only because the machine was busy.
    pub degraded: bool,
    /// Set when the source had a syntax error and the result may be partial.
    pub parse_error: String,
}

/// Everything the index keeps about one file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct FileSnapshot {
    pub path: String,
    pub language: String,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub symbols: Vec<Symbol>,
    pub content: String,
    pub hash: String,
    pub size: i64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mod_time: i64,
    pub resolved_imports: Vec<String>,
    /// Distinguishes "no local dependencies" from "not yet resolved".
    pub relationships_resolved: bool,
    pub sub_imports: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub type_imports: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub star_exports: Vec<String>,
    /// The positions in `resolved_imports`, ascending, of those that cannot be
    /// part of an import cycle.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub weak_imports: Vec<u32>,
    /// The files behind `star_exports`, "" where unresolved.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub star_sources: Vec<String>,
    pub lexed: bool,
    pub non_code: Vec<u32>,
    pub degraded: bool,
    pub parser_version: u32,
}
