//! Data shared by the parsers, the index, and the tools. Field names follow the
//! JSON used on disk and in tool output.

use serde::{Deserialize, Serialize};

mod facts;
pub use facts::{MemberDecl, PackedFacts, TypeDecl, TypeExpr, TypeFacts};

mod lines;
pub use lines::{Around, LineCache};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Location {
    /// Set by the parsers. The index leaves it empty: a symbol is in the file
    /// named by [`FileSnapshot::path`].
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
    /// What receiver type inference reads; offsets as in `non_code`.
    pub facts: TypeFacts,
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
    /// The inode change time, which a rename over the file or a restored
    /// modification time moves; 0 where the system has none.
    #[serde(skip_serializing_if = "is_zero")]
    pub change_time: i64,
    /// Read so soon after a write that a further one may have left the size and
    /// times as they are, so it is read again by the next scan.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub recheck: bool,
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
    #[serde(skip_serializing_if = "PackedFacts::is_empty")]
    pub facts: PackedFacts,
    pub degraded: bool,
    pub parser_version: u32,
    /// Worked out from `content` and `symbols` when first asked for.
    #[serde(skip)]
    pub cache: LineCache,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

impl FileSnapshot {
    /// Gives back what reading, parsing and decoding over-allocate, and drops
    /// the path the parsers copy into every symbol. The index holds every file
    /// for as long as the server runs.
    pub(crate) fn compact(&mut self) {
        for symbol in &mut self.symbols {
            symbol.location.file = String::new();
        }
        fit(&mut self.imports);
        fit(&mut self.type_imports);
        fit(&mut self.exports);
        fit(&mut self.star_exports);
        fit(&mut self.symbols);
        fit(&mut self.sub_imports);
        fit(&mut self.resolved_imports);
        fit(&mut self.weak_imports);
        fit(&mut self.star_sources);
        fit(&mut self.non_code);
        if self.content.capacity() - self.content.len() > self.content.len() / 8 {
            // `shrink_to_fit` may leave the block in place.
            self.content = self.content.as_str().to_owned();
        }
    }
}

/// Moves the items to a buffer of their size when much of this one is unused.
fn fit<T>(items: &mut Vec<T>) {
    if items.capacity() - items.len() > items.len() / 8 {
        let mut exact = Vec::with_capacity(items.len());
        exact.append(items);
        *items = exact;
    }
}
