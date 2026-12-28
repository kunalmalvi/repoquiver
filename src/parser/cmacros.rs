//! Blanks the macros that decorate C and C++ declarations, which the grammar
//! would otherwise read as types or stumble over: export and visibility macros,
//! `__THROW`-style annotations, lone `__BEGIN_DECLS` lines, and wrappers such
//! as `LZMA_API(type)` or `__REDIRECT (name, (params), alias)`.
//!
//! Works on a token stream, only at file, namespace, and type level; function
//! bodies, preprocessor directives, comments, and literals are left alone.
//! Offsets and line breaks are unchanged.

use std::borrow::Cow;

/// Braces or conditionals nested deeper than this are not real code, and masking
/// stops there: each open conditional keeps a copy of the stack of braces, which
/// would otherwise grow with the square of the file.
const MAX_DEPTH: usize = 1000;

/// Words that can stand before the type without being it.
const STORAGE_WORDS: &[&str] = &[
    "static",
    "extern",
    "inline",
    "__inline",
    "__inline__",
    "__forceinline",
    "const",
    "volatile",
    "typedef",
    "virtual",
    "friend",
    "constexpr",
    "explicit",
    "register",
    "__extension__",
];

/// Words that are never decorations.
const KEYWORDS: &[&str] = &[
    "alignas",
    "alignof",
    "asm",
    "auto",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "constexpr",
    "continue",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "explicit",
    "extern",
    "final",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "register",
    "restrict",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "try",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "wchar_t",
    "while",
    "_Alignas",
    "_Atomic",
    "_Bool",
    "_Noreturn",
    "_Static_assert",
    "static_assert",
    "__typeof",
    "__typeof__",
    "typeof",
    "__decltype",
];

/// Attribute syntax spelled as a call; always safe to remove.
const ATTRIBUTES: &[&str] = &[
    "__attribute__",
    "__attribute",
    "__declspec",
    "__asm__",
    "__asm",
];

/// Wrap a parameter list for pre-ANSI compilers: `name OF((int x));`.
const PROTOTYPE_MACROS: &[&str] = &[
    "OF", "PARAMS", "__P", "__PMT", "P_", "ARGS", "_PROTO", "PROTO",
];

const CALLING_CONVENTIONS: &[&str] = &[
    "__cdecl",
    "__stdcall",
    "__fastcall",
    "__vectorcall",
    "__thiscall",
    "__clrcall",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Ident,
    Number,
    Literal,
    Punct(u8),
    /// `#if`, `#ifdef`, `#ifndef`.
    If,
    /// `#else`, `#elif`.
    Else,
    Endif,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
}

/// The tokens of C or C++ source, without comments and directives.
fn lex(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    let mut line_start = true;
    let ident = |b: u8| b == b'_' || b == b'$' || b.is_ascii_alphanumeric() || b >= 0x80;
    while at < bytes.len() {
        let byte = bytes[at];
        let start = at;
        match byte {
            b'\n' => {
                line_start = true;
                at += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | 0x0b | 0x0c => {
                at += 1;
                continue;
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                at = line_end(bytes, at);
                continue;
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = comment_end(bytes, at);
                continue;
            }
            b'#' if line_start => {
                let mut word = at + 1;
                while bytes.get(word).is_some_and(|&b| b == b' ' || b == b'\t') {
                    word += 1;
                }
                let rest = &bytes[word.min(bytes.len())..];
                let kind = if rest.starts_with(b"if") {
                    Some(Kind::If)
                } else if rest.starts_with(b"el") {
                    Some(Kind::Else)
                } else if rest.starts_with(b"endif") {
                    Some(Kind::Endif)
                } else {
                    None
                };
                at = directive_end(bytes, at);
                if let Some(kind) = kind {
                    out.push(Token {
                        kind,
                        start,
                        end: at,
                    });
                }
                continue;
            }
            _ => {}
        }
        line_start = false;
        let kind = if byte == b'"' || byte == b'\'' {
            at = literal_end(bytes, at);
            Kind::Literal
        } else if byte.is_ascii_digit() {
            // Digit separators are part of the number, not character literals.
            while bytes
                .get(at)
                .is_some_and(|&b| ident(b) || b == b'.' || b == b'\'')
            {
                at += 1;
            }
            Kind::Number
        } else if ident(byte) {
            while bytes.get(at).is_some_and(|&b| ident(b)) {
                at += 1;
            }
            let raw = matches!(&bytes[start..at], b"R" | b"u8R" | b"uR" | b"UR" | b"LR");
            if raw && bytes.get(at) == Some(&b'"') {
                at = raw_string_end(bytes, at);
                Kind::Literal
            } else {
                Kind::Ident
            }
        } else {
            at += 1;
            Kind::Punct(byte)
        };
        out.push(Token {
            kind,
            start,
            end: at,
        });
    }
    out
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |at| from + at)
}

fn comment_end(bytes: &[u8], from: usize) -> usize {
    bytes[from + 2..]
        .windows(2)
        .position(|pair| pair == b"*/")
        .map_or(bytes.len(), |at| from + 2 + at + 2)
}

/// Past the closing quote, or at the line end of an unterminated literal.
fn literal_end(bytes: &[u8], from: usize) -> usize {
    let quote = bytes[from];
    let mut at = from + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'\n' => return at,
            b if b == quote => return at + 1,
            _ => at += 1,
        }
    }
    bytes.len()
}

/// `R"delim( … )delim"`, with `from` at the quote.
fn raw_string_end(bytes: &[u8], from: usize) -> usize {
    let open = bytes[from + 1..].iter().take(18).position(|&b| b == b'(');
    let Some(length) = open else {
        return literal_end(bytes, from);
    };
    let mut closer = vec![b')'];
    closer.extend_from_slice(&bytes[from + 1..from + 1 + length]);
    closer.push(b'"');
    let body = from + 2 + length;
    bytes[body..]
        .windows(closer.len())
        .position(|w| w == closer)
        .map_or(bytes.len(), |at| body + at + closer.len())
}

/// The end of a directive with its continuation lines. A block comment may
/// carry it onto further lines.
fn directive_end(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    while at < bytes.len() {
        match bytes[at] {
            b'/' if bytes.get(at + 1) == Some(&b'*') => at = comment_end(bytes, at),
            b'/' if bytes.get(at + 1) == Some(&b'/') => return line_end(bytes, at),
            b'"' | b'\'' => at = literal_end(bytes, at),
            b'\\' if bytes.get(at + 1) == Some(&b'\n') => at += 2,
            b'\n' => return at,
            _ => at += 1,
        }
    }
    bytes.len()
}

/// One element of the statement being read.
#[derive(Clone, Copy, Debug)]
enum Unit {
    Word(usize),
    Punct(u8),
    /// A parenthesized group.
    Group,
    Other,
}

struct Masker<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    /// For each `(` the index of its `)`.
    closing: Vec<usize>,
    /// Byte ranges to blank.
    blank: Vec<(usize, usize)>,
    /// Which tokens those cover.
    blanked: Vec<bool>,
    /// Where the last run of macros that was not blanked ends. It is not read
    /// again, which keeps long runs linear.
    scanned_to: usize,
}

/// Uppercase letters, digits, and underscores, with at least one underscore.
fn is_shouting(word: &str) -> bool {
    word.len() > 2
        && word.contains('_')
        && word.bytes().any(|b| b.is_ascii_uppercase())
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Names that look like macros: `G_GNUC_CONST`, `__THROW`, `__wur`.
fn is_macro_like(word: &str) -> bool {
    !KEYWORDS.contains(&word) && (is_shouting(word) || word.starts_with("__"))
}

impl<'a> Masker<'a> {
    fn word(&self, at: usize) -> &'a str {
        self.tokens
            .get(at)
            .filter(|t| t.kind == Kind::Ident)
            .and_then(|t| self.text.get(t.start..t.end))
            .unwrap_or_default()
    }

    fn kind(&self, at: usize) -> Option<Kind> {
        self.tokens.get(at).map(|t| t.kind)
    }

    fn is(&self, at: usize, punct: u8) -> bool {
        self.kind(at) == Some(Kind::Punct(punct))
    }

    /// The next token that is not a conditional directive.
    fn after(&self, mut at: usize) -> usize {
        at += 1;
        while matches!(self.kind(at), Some(Kind::If | Kind::Else | Kind::Endif)) {
            at += 1;
        }
        at
    }

    /// The `)` closing the `(` at `open`, if there is one.
    fn close_of(&self, open: usize) -> Option<usize> {
        self.closing
            .get(open)
            .copied()
            .filter(|&close| close > open)
    }

    fn blank_tokens(&mut self, first: usize, last: usize) {
        if let (Some(from), Some(to)) = (self.tokens.get(first), self.tokens.get(last)) {
            self.blank.push((from.start, to.end));
        }
        if let Some(range) = self.blanked.get_mut(first..=last) {
            range.fill(true);
        }
    }

    fn newline_between(&self, first: usize, second: usize) -> bool {
        match (self.tokens.get(first), self.tokens.get(second)) {
            (Some(a), Some(b)) => self
                .text
                .get(a.end..b.start)
                .is_some_and(|gap| gap.contains('\n')),
            _ => true,
        }
    }

    /// Whether `at` starts the type of a declaration: a type keyword, or a name
    /// followed, after `*`, `&`, or `const`, by another name.
    fn starts_type(&self, at: usize) -> bool {
        let word = self.word(at);
        if matches!(
            word,
            "void"
                | "int"
                | "char"
                | "short"
                | "long"
                | "float"
                | "double"
                | "bool"
                | "unsigned"
                | "signed"
                | "struct"
                | "union"
                | "enum"
                | "class"
                | "static"
                | "extern"
                | "const"
                | "inline"
                | "typedef"
                | "virtual"
                | "template"
                | "constexpr"
                | "auto"
                | "_Bool"
                | "wchar_t"
                | "__extension__"
                | "__inline"
                | "__inline__"
        ) {
            return true;
        }
        if word.is_empty() || KEYWORDS.contains(&word) {
            return false;
        }
        let mut next = self.after(at);
        // A qualified or templated type.
        while self.is(next, b':') && self.is(next + 1, b':') {
            next = self.after(next + 2);
        }
        while self.is(next, b'*') || self.is(next, b'&') || self.word(next) == "const" {
            next = self.after(next);
        }
        !self.word(next).is_empty()
    }

    /// Whether the parentheses hold only a type, as in `LZMA_API(lzma_ret)`.
    fn holds_type(&self, open: usize, close: usize) -> bool {
        close > open + 1
            && close - open <= 8
            && (open + 1..close)
                .all(|i| self.kind(i) == Some(Kind::Ident) || self.is(i, b'*') || self.is(i, b':'))
    }

    /// A name, possibly behind `*` or `&`, followed by `(`.
    fn starts_declarator(&self, mut at: usize) -> bool {
        while self.is(at, b'*') || self.is(at, b'&') {
            at = self.after(at);
        }
        let word = self.word(at);
        !word.is_empty() && !KEYWORDS.contains(&word) && self.is(self.after(at), b'(')
    }

    /// Whether the `(` after `statement` opens a parameter list, and whether a
    /// return type precedes the name.
    fn parameter_list(&self, statement: &[Unit]) -> Option<bool> {
        let typed = |unit: &Unit| match *unit {
            Unit::Word(at) => !STORAGE_WORDS.contains(&self.word(at)),
            Unit::Punct(p) => matches!(p, b'*' | b'&' | b'>' | b':'),
            _ => false,
        };
        match statement {
            // `int (*name (int))(char)` and `int (*name)(char)`.
            [.., before, Unit::Group] => Some(typed(before)),
            [rest @ .., Unit::Word(name)] => {
                let name = self.word(*name);
                (!KEYWORDS.contains(&name)).then(|| rest.last().is_some_and(typed))
            }
            // `operator==` and friends.
            [.., Unit::Punct(_)] => statement
                .iter()
                .rev()
                .take(4)
                .any(|u| matches!(u, Unit::Word(at) if self.word(*at) == "operator"))
                .then_some(true),
            _ => None,
        }
    }

    /// Blanks annotation macros between a parameter list and what ends the
    /// declaration. Returns the index to continue at.
    fn suffix(&mut self, close: usize, typed: bool) -> usize {
        let mut at = self.after(close);
        loop {
            match self.word(at) {
                "const" | "volatile" | "override" | "final" | "mutable" => at = self.after(at),
                "noexcept" | "throw" => {
                    at = self.after(at);
                    if let Some(end) = self.close_of(at).filter(|_| self.is(at, b'(')) {
                        at = self.after(end);
                    }
                }
                _ if self.is(at, b'&') => at = self.after(at),
                _ => break,
            }
        }
        let resume = at;
        if at < self.scanned_to {
            return resume;
        }
        let first = at;
        let mut last = None;
        let mut upper_only = true;
        loop {
            let word = self.word(at);
            let attribute = ATTRIBUTES.contains(&word);
            let decoration = attribute
                || (!KEYWORDS.contains(&word)
                    && (word.contains('_')
                        || (word.len() > 2 && word.bytes().all(|b| b.is_ascii_uppercase()))));
            if !decoration {
                break;
            }
            upper_only &= attribute || is_macro_like(word);
            let mut end = at;
            let open = self.after(at);
            if self.is(open, b'(') {
                match self.close_of(open) {
                    Some(close) => end = close,
                    None => break,
                }
            }
            last = Some(end);
            at = self.after(end);
            // Qualifiers may be mixed in: `__THROW override`.
            while matches!(self.word(at), "const" | "override" | "final") {
                at = self.after(at);
            }
        }
        let Some(last) = last else { return resume };
        let ends = match self.kind(at) {
            Some(Kind::Punct(b';')) => typed,
            // A constructor has no return type: `vector() NOEXCEPT {`.
            Some(Kind::Punct(b'{' | b':' | b'=')) => typed || upper_only,
            Some(Kind::Punct(b',')) => typed && upper_only,
            _ => false,
        };
        if !ends {
            self.scanned_to = at;
            return resume;
        }
        self.blank_tokens(first, last);
        at
    }

    /// `__REDIRECT (name, (params), alias)` declares `name (params)`; returns
    /// the name's token.
    fn redirect(&mut self, at: usize, open: usize, close: usize) -> Option<usize> {
        let name = self.after(open);
        let comma = self.after(name);
        let params = self.after(comma);
        if self.word(name).is_empty() || !self.is(comma, b',') || !self.is(params, b'(') {
            return None;
        }
        let params_end = self.close_of(params)?;
        if params_end >= close {
            return None;
        }
        self.blank_tokens(at, open);
        self.blank_tokens(comma, comma);
        self.blank_tokens(params_end + 1, close);
        Some(name)
    }

    /// Whether the macro sits between `class` and the name, as export macros
    /// do, or between the name and the body or bases.
    fn decorates_type_head(
        &self,
        at: usize,
        group: Option<(usize, usize)>,
        statement: &[Unit],
    ) -> bool {
        // Only `class X` or `class` can end the statement for this to apply.
        let recent = statement.len().saturating_sub(2);
        let head = statement[recent..].iter().rposition(
            |u| matches!(u, Unit::Word(w) if matches!(self.word(*w), "class" | "struct" | "union")),
        );
        let Some(head) = head.map(|at| recent + at) else {
            return false;
        };
        let word = self.word(at);
        let following = self.after(group.map_or(at, |(_, close)| close));
        // A body or a list of bases comes next.
        let opens = |i: usize| {
            self.is(i, b'{') || self.is(i, b':') && !self.is(i + 1, b':') || self.word(i) == "final"
        };
        match &statement[head + 1..] {
            [] => {
                let name = self.word(following);
                !name.is_empty()
                    && name != "final"
                    && (opens(self.after(following))
                        || is_shouting(self.word(self.after(following))))
            }
            [Unit::Word(_)] => is_shouting(word) && opens(following),
            _ => false,
        }
    }

    /// Reads the identifier at `at` in a declaration. Returns the index to
    /// continue at, having added to `statement` what stays.
    fn identifier(&mut self, at: usize, statement: &mut Vec<Unit>) -> usize {
        let word = self.word(at);
        let next = self.after(at);
        let group = self
            .close_of(next)
            .filter(|_| self.is(next, b'('))
            .map(|close| (next, close));

        if let Some((open, close)) = group {
            if ATTRIBUTES.contains(&word) {
                self.blank_tokens(at, close);
                return self.after(close);
            }
            if word.contains("REDIRECT") && is_macro_like(word) {
                if let Some(name) = self.redirect(at, open, close) {
                    statement.extend([Unit::Word(name), Unit::Group]);
                    let next = self.after(close);
                    return self.suffix(close, true).max(next);
                }
            }
        }
        if let Some((open, close)) = group {
            let inner = self.after(open);
            if PROTOTYPE_MACROS.contains(&word)
                && !statement.is_empty()
                && self.close_of(inner) == Some(close - 1)
            {
                self.blank_tokens(at, open);
                self.blank_tokens(close, close);
                return inner;
            }
        }
        // `int WINAPI name (`, where the macro has no underscore.
        let capitals = word.len() > 2
            && word
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if !is_macro_like(word) && !capitals {
            statement.push(Unit::Word(at));
            return next;
        }
        if self.decorates_type_head(at, group, statement) {
            let last = group.map_or(at, |(_, close)| close);
            self.blank_tokens(at, last);
            return self.after(last);
        }
        // Bounded: a long run of storage words is not a declaration.
        let leading = statement.len() <= 8
            && statement
                .iter()
                .all(|u| matches!(u, Unit::Word(w) if STORAGE_WORDS.contains(&self.word(*w))));
        let last = group.map_or(at, |(_, close)| close);
        let following = self.after(last);

        if let Some((open, close)) = group {
            // `__NTH (name (params))`.
            let inner = self.after(open);
            let params = self.after(inner);
            let wraps = !self.word(inner).is_empty()
                && self.is(params, b'(')
                && self.close_of(params) == Some(close - 1)
                && !statement.is_empty()
                && (self.is(following, b'{')
                    || self.is(following, b';')
                    || is_macro_like(self.word(following)));
            // `LZMA_API(lzma_ret) name (`.
            let types = is_shouting(word)
                && self.holds_type(open, close)
                && self.starts_declarator(following);
            if wraps || types {
                self.blank_tokens(at, open);
                self.blank_tokens(close, close);
                return inner;
            }
        }

        if leading && is_macro_like(word) {
            // A macro on a line of its own.
            let alone = following >= self.tokens.len()
                || self.is(following, b'}')
                || (self.newline_between(last, following)
                    && !self.word(following).is_empty()
                    && (!self.is(self.after(following), b'(')
                        || is_shouting(word) && is_shouting(self.word(following))));
            let decorates = self.starts_type(following) && (group.is_none() || is_shouting(word));
            if alone || decorates {
                self.blank_tokens(at, last);
                return following;
            }
        } else if !leading && (capitals || CALLING_CONVENTIONS.contains(&word)) {
            // `int * G_GNUC_MALLOC name (`, `void U_EXPORT2 name (`.
            let after_type = match statement.last() {
                Some(Unit::Word(w)) => {
                    let before = self.word(*w);
                    !STORAGE_WORDS.contains(&before)
                        && !matches!(before, "struct" | "union" | "enum" | "class" | "namespace")
                }
                Some(Unit::Punct(p)) => matches!(p, b'*' | b'&' | b'>'),
                _ => false,
            };
            if after_type && self.starts_declarator(following) {
                self.blank_tokens(at, last);
                return following;
            }
        }
        statement.push(Unit::Word(at));
        next
    }

    /// Blanks macros in front of parameter types, as in `(__GC_CONST T* x)`.
    fn parameters(&mut self, open: usize, close: usize) {
        for at in open + 1..close {
            let word = self.word(at);
            let first = at
                .checked_sub(1)
                .is_some_and(|i| self.is(i, b'(') || self.is(i, b','));
            if first && is_macro_like(word) && is_shouting(word) && self.starts_type(self.after(at))
            {
                self.blank_tokens(at, at);
            }
        }
    }

    fn run(&mut self) {
        // Whether each open brace holds declarations.
        let mut scopes: Vec<bool> = Vec::new();
        // The stack at each open conditional, to restore for later branches,
        // and as it was at the end of the first.
        type Saved = (Vec<bool>, Option<Vec<bool>>);
        let mut conditionals: Vec<Saved> = Vec::new();
        let mut statement: Vec<Unit> = Vec::new();
        let mut at = 0;
        while at < self.tokens.len() {
            let declarations = scopes.last().copied().unwrap_or(true);
            let token = self.tokens[at];
            let mut next = at + 1;
            if self.blanked[at] {
                at = next;
                continue;
            }
            match token.kind {
                Kind::If if conditionals.len() >= MAX_DEPTH => break,
                Kind::Punct(b'{') if scopes.len() >= MAX_DEPTH => break,
                Kind::If => conditionals.push((scopes.clone(), None)),
                Kind::Else => {
                    if let Some((start, first)) = conditionals.last_mut() {
                        first.get_or_insert_with(|| scopes.clone());
                        scopes.clone_from(start);
                    }
                }
                Kind::Endif => {
                    if let Some((_, Some(first))) = conditionals.pop() {
                        scopes = first;
                    }
                }
                Kind::Punct(b'{') => {
                    scopes.push(declarations && self.opens_declarations(&statement));
                    statement.clear();
                }
                Kind::Punct(b'}') => {
                    scopes.pop();
                    statement.clear();
                }
                _ if !declarations => {}
                Kind::Punct(b';') => statement.clear(),
                // `public:`, but not `A::B`.
                Kind::Punct(b':')
                    if matches!(
                        statement.first(),
                        Some(Unit::Word(w)) if matches!(
                            self.word(*w),
                            "public" | "private" | "protected" | "signals" | "Q_SIGNALS"
                        )
                    ) =>
                {
                    statement.clear()
                }
                Kind::Punct(b'(') => {
                    if let Some(close) = self.close_of(at) {
                        self.parameters(at, close);
                        let typed = self.parameter_list(&statement);
                        statement.push(Unit::Group);
                        next = close + 1;
                        if let Some(typed) = typed {
                            next = self.suffix(close, typed).max(next);
                        }
                    } else {
                        statement.push(Unit::Punct(b'('));
                    }
                }
                Kind::Punct(p) => statement.push(Unit::Punct(p)),
                Kind::Ident => next = self.identifier(at, &mut statement).max(next),
                Kind::Number | Kind::Literal => statement.push(Unit::Other),
            }
            at = next;
        }
    }

    /// Whether a `{` after `statement` holds further declarations rather than
    /// code or values.
    fn opens_declarations(&self, statement: &[Unit]) -> bool {
        let mut introducer = false;
        for unit in statement {
            match *unit {
                Unit::Word(at) => {
                    introducer |= matches!(
                        self.word(at),
                        "struct" | "class" | "union" | "namespace" | "extern"
                    );
                }
                Unit::Group | Unit::Punct(b'=') => return false,
                _ => {}
            }
        }
        introducer
    }
}

/// The deepest the grammar's stack is likely to grow: open brackets, plus the
/// `=` and `?` of statements not yet ended. Works for C, C++, and Java.
pub(super) fn pile_up(text: &str) -> usize {
    // Pending operators per bracket level, and their sum.
    let mut levels = vec![0usize];
    let mut pending = 0;
    let mut deepest = 0;
    let end_statement = |levels: &mut Vec<usize>, pending: &mut usize| {
        if let Some(level) = levels.last_mut() {
            *pending -= std::mem::take(level);
        }
    };
    for token in lex(text) {
        let Kind::Punct(punct) = token.kind else {
            continue;
        };
        match punct {
            b'(' | b'[' | b'{' => {
                if punct == b'{' {
                    end_statement(&mut levels, &mut pending);
                }
                levels.push(0);
            }
            b')' | b']' | b'}' => {
                if levels.len() > 1 {
                    pending -= levels.pop().unwrap_or_default();
                }
                if punct == b'}' {
                    end_statement(&mut levels, &mut pending);
                }
            }
            b';' | b',' => end_statement(&mut levels, &mut pending),
            b'=' | b'?' => {
                if let Some(level) = levels.last_mut() {
                    *level += 1;
                    pending += 1;
                }
            }
            _ => {}
        }
        deepest = deepest.max(levels.len() - 1 + pending);
    }
    deepest
}

/// The result of masking.
pub(super) struct Masked<'a> {
    /// The text for the grammar.
    pub text: Cow<'a, str>,
    /// Literals that were blanked, so they stay known as non-code.
    pub literals: Vec<(usize, usize)>,
}

pub(super) fn mask(text: &str) -> Masked<'_> {
    let tokens = lex(text);
    let mut closing = vec![0; tokens.len()];
    let mut open = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Punct(b'(') => open.push(at),
            Kind::Punct(b')') => {
                if let Some(from) = open.pop() {
                    closing[from] = at;
                }
            }
            // No parameter list spans these.
            Kind::Punct(b'{' | b'}') => open.clear(),
            _ => {}
        }
    }
    let mut masker = Masker {
        text,
        blanked: vec![false; tokens.len()],
        tokens,
        closing,
        blank: Vec::new(),
        scanned_to: 0,
    };
    masker.run();
    if masker.blank.is_empty() {
        return Masked {
            text: text.into(),
            literals: Vec::new(),
        };
    }
    let mut out = text.as_bytes().to_vec();
    let mut literals = Vec::new();
    masker.blank.sort_unstable();
    let mut done = 0;
    for &(start, end) in &masker.blank {
        let start = start.max(done);
        let end = end.min(out.len());
        if start >= end {
            continue;
        }
        done = end;
        let from = masker.tokens.partition_point(|t| t.start < start);
        for token in masker.tokens[from..].iter().take_while(|t| t.start < end) {
            if token.kind == Kind::Literal {
                literals.push((token.start, token.end));
            }
        }
        for byte in &mut out[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    Masked {
        // Whole tokens are blanked, so the text stays valid UTF-8.
        text: String::from_utf8_lossy(&out).into_owned().into(),
        literals,
    }
}
