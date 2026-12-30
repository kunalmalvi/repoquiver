//! Which occurrences of a name can refer to the definitions searched for, as far
//! as imports and syntax make certain. A module's names reach another file only
//! through an import, a method is never named on its own, and a local, a key, or
//! another package's selector is something else. Anything in doubt stays.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::imports::{self, Imports};
use super::receiver::Hierarchy;
use super::{enclosing_symbol, line_span, CodeText};
use crate::model::{FileSnapshot, Symbol};
use crate::util::{base, dir};

/// Languages that can name each other's definitions.
pub(super) fn family(language: &str) -> &str {
    match language {
        "ts" => "js",
        "kt" => "java",
        "cpp" => "c",
        other => other,
    }
}

/// The most lines outside methods searched for a Java field's declaration.
const MAX_FIELD_LINES: usize = 400;

/// The most lines a chain broken over several is followed back through.
const MAX_CHAIN_LINES: usize = 200;

/// The code before byte `at` of `lines[index]`, trimmed, with the lines it
/// continues a chain from: a line that starts with `.` belongs to what is above
/// it, and one that ends with `.` to what is below. `lines` have comments and
/// literals blanked.
pub(super) fn code_before<'a>(lines: &[&'a str], index: usize, at: usize) -> Cow<'a, str> {
    let own = lines[index][..at].trim();
    let mut parts = vec![own];
    // Closing brackets in `parts` whose opening ones are further up.
    let mut open = 0isize;
    let mut chained = false;
    let above = lines[..index].iter().rev().map(|line| line.trim());
    for line in above.filter(|line| !line.is_empty()).take(MAX_CHAIN_LINES) {
        let first = parts.last().copied().unwrap_or_default();
        // A dot above continues onto a name that starts its line.
        let joins = leads_with_dot(first)
            || (chained || own.is_empty()) && ends_with_dot(line)
            || chained && open > 0;
        if !joins {
            break;
        }
        chained = true;
        let count = |set: &str| line.chars().filter(|&c| set.contains(c)).count() as isize;
        if parts.len() == 1 {
            let closed = |set: &str| own.chars().filter(|&c| set.contains(c)).count() as isize;
            open = (closed(")]}") - closed("([{")).max(0);
        }
        open = (open + count(")]}") - count("([{")).max(0);
        parts.push(line);
    }
    if parts.len() == 1 {
        return Cow::Borrowed(own);
    }
    parts.reverse();
    Cow::Owned(parts.concat())
}

/// `.name` or `?.name` opening a line, but not a range, spread, or number.
fn leads_with_dot(line: &str) -> bool {
    let rest = line.strip_prefix('?').unwrap_or(line);
    rest.strip_prefix('.')
        .is_some_and(|r| !r.starts_with(|c: char| c == '.' || c.is_ascii_digit()))
}

/// `value.` closing a line, but not a range, ellipsis, or number such as `1.`.
fn ends_with_dot(line: &str) -> bool {
    line.strip_suffix('.').is_some_and(|rest| {
        let word = trailing_word(rest);
        !rest.ends_with('.') && (word.is_empty() || !word.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// What the rules read from one file, each the first time it is asked for.
pub(super) struct FileContext<'a> {
    pub file: &'a FileSnapshot,
    pub visibility: &'a Visibility<'a>,
    text: &'a CodeText<'a>,
    imports: OnceCell<Imports>,
    /// Whether the file makes an anonymous subclass of the type searched for.
    subclasses: OnceCell<bool>,
    /// The field lines of the classes asked about, by their first line.
    fields: RefCell<HashMap<usize, Rc<Vec<usize>>>>,
}

impl<'a> FileContext<'a> {
    pub(super) fn new(
        file: &'a FileSnapshot,
        text: &'a CodeText<'a>,
        visibility: &'a Visibility<'a>,
    ) -> Self {
        FileContext {
            file,
            visibility,
            text,
            imports: OnceCell::new(),
            subclasses: OnceCell::new(),
            fields: RefCell::default(),
        }
    }

    pub(super) fn imports(&self) -> &Imports {
        self.imports.get_or_init(|| {
            let types = |name: &str| self.visibility.types.declares(name);
            Imports::parse(self.file, self.text, &self.visibility.modules, &types)
        })
    }

    /// Whether a call of `parent`'s method by name alone can be at a line.
    fn inherits(&self, line: usize, parent: &str) -> bool {
        self.visibility.types.inside(self.file, line, parent)
            // An anonymous class has no symbol of its own, only its methods'.
            || enclosing_symbol(self.file, line).is_some_and(|s| s.parent == parent)
            // The members of an anonymous subclass see `parent`'s.
            || *self
                .subclasses
                .get_or_init(|| self.file.content.contains(&format!("new {parent}")))
    }

    /// The lines, from 0, from `start` to `end` (from 1) that no method covers.
    pub(super) fn field_lines(&self, start: usize, end: usize) -> Rc<Vec<usize>> {
        let mut known = self.fields.borrow_mut();
        let found = known.entry(start).or_insert_with(|| {
            let mut methods: Vec<(usize, usize)> = self
                .file
                .symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "method" | "function"))
                .map(line_span)
                .filter(|&(from, to)| from >= start && to <= end)
                .collect();
            methods.sort_unstable();
            let mut methods = methods.into_iter().peekable();
            let mut covered_to = 0;
            let outside = (start..=end).filter(|&at| {
                while let Some((_, to)) = methods.next_if(|&(from, _)| from <= at) {
                    covered_to = covered_to.max(to);
                }
                at > covered_to
            });
            Rc::new(outside.take(MAX_FIELD_LINES).map(|at| at - 1).collect())
        });
        found.clone()
    }
}

/// What is being searched for.
enum Target<'a> {
    /// Definitions outside any type, which other files reach by importing.
    Module(Module<'a>),
    /// Methods of one type, which are reached through a value or the type.
    Method { parent: &'a str, family: &'a str },
    /// Rust macros, invoked as `name!`; unless exported, only in the files
    /// defining them.
    Macro(Option<HashSet<&'a str>>),
    /// Nothing is ruled out.
    Any,
}

struct Module<'a> {
    family: &'a str,
    /// The files defining the symbol.
    definers: HashSet<&'a str>,
    /// Files that import a definer, directly or through others.
    reaching: HashSet<&'a str>,
    /// Files that declare the name themselves, outside the definers.
    declarers: HashSet<&'a str>,
    /// Files that are or import one of `declarers`.
    rivals: HashSet<&'a str>,
    /// A method shares the name, so any `value.name` may be a use.
    attributes: bool,
    /// The directories of Go definers and the package names they declare.
    packages: Vec<(String, String)>,
    /// Whether the definitions are constants or variables.
    value: bool,
}

pub(super) struct Visibility<'a> {
    name: &'a str,
    target: Target<'a>,
    /// Names that are modules of the project, to tell external ones apart.
    pub modules: HashSet<&'a str>,
    /// How the types of the project descend from each other.
    pub types: Hierarchy<'a>,
    /// The directories, ending in `/`, of applications whose framework imports
    /// exported names unasked: "" for the project itself.
    auto_imports: Vec<&'a str>,
}

impl<'a> Visibility<'a> {
    /// Rules nothing out.
    pub(super) fn open(name: &'a str) -> Self {
        Visibility {
            name,
            target: Target::Any,
            modules: HashSet::new(),
            types: Hierarchy::default(),
            auto_imports: Vec::new(),
        }
    }

    /// `defines` picks the definitions asked for; `def_file` narrows them to one
    /// file when it has one. `member` is the type of a `Type.name` query.
    pub(super) fn new(
        files: &'a [Arc<FileSnapshot>],
        name: &'a str,
        def_file: &str,
        member: Option<&'a str>,
        defines: &dyn Fn(&Symbol) -> bool,
    ) -> Self {
        let mut found: Vec<(&'a FileSnapshot, &'a Symbol)> = files
            .iter()
            .flat_map(|f| f.symbols.iter().map(move |s| (f.as_ref(), s)))
            .filter(|(_, s)| s.name == name && defines(s))
            .collect();
        if found.iter().any(|(f, _)| f.path == def_file) {
            found.retain(|(f, _)| f.path == def_file);
        }
        let mut visibility = Visibility::open(name);
        let Some(&(first, _)) = found.first() else {
            return visibility;
        };
        let language = family(&first.language);
        if !matches!(language, "js" | "py" | "go" | "rs" | "java")
            || found.iter().any(|(f, _)| family(&f.language) != language)
        {
            return visibility;
        }
        if language == "py" {
            visibility.modules = module_names(files);
        }
        if language == "java" {
            visibility.types = Hierarchy::collect(files);
        }
        let method = |s: &Symbol| matches!(s.kind.as_str(), "method" | "async_method");
        if language == "rs" && found.iter().all(|(_, s)| s.kind == "macro") {
            // Exported, or seen by the modules the file declares after it.
            let shared = found.iter().any(|(f, _)| {
                f.content.contains("macro_export")
                    || f.imports.iter().any(|i| i.starts_with("mod:"))
            });
            let definers = found.iter().map(|(f, _)| f.path.as_str()).collect();
            visibility.target = Target::Macro((!shared).then_some(definers));
            return visibility;
        }
        if let Some(parent) = member {
            if found.iter().all(|(_, s)| method(s)) {
                visibility.target = Target::Method {
                    parent,
                    family: language,
                };
            }
            return visibility;
        }
        // Java's types are linked by the resolver, which sees what needs no
        // import; a name alone rules nothing out here. A plain name may also be
        // a method's, whose uses then stay.
        let module_level = |s: &Symbol| s.parent.is_empty() && s.kind != "macro";
        let attributes = found.iter().any(|(_, s)| method(s));
        found.retain(|(_, s)| !method(s));
        if language == "java"
            || found.is_empty()
            || !found.iter().all(|(_, s)| module_level(s))
            || !found.iter().all(|(f, s)| importable(f, s))
        {
            return visibility;
        }
        let definers: HashSet<&str> = found.iter().map(|(f, _)| f.path.as_str()).collect();
        let others: HashSet<&str> = files
            .iter()
            .filter(|f| !definers.contains(f.path.as_str()) && family(&f.language) == language)
            .filter(|f| {
                f.symbols
                    .iter()
                    .any(|s| s.name == name && s.parent.is_empty())
            })
            .map(|f| f.path.as_str())
            .collect();
        let reaching = importers(files, &definers);
        // Frameworks such as Nuxt import a module's `export`s by themselves, so
        // where nothing imports them that way says nothing. CommonJS they leave
        // alone.
        let es_export = |f: &FileSnapshot| f.content.lines().any(|l| l.starts_with("export "));
        let exported = language == "js" && found.iter().any(|(f, s)| s.exported && es_export(f));
        if exported && reaching.is_empty() {
            return visibility;
        }
        if exported {
            visibility.auto_imports = auto_imports(files);
        }
        let mut rivals = importers(files, &others);
        rivals.extend(others.iter().copied());
        let packages = if language == "go" {
            found
                .iter()
                .map(|(f, _)| (dir(&f.path), imports::go_package(f)))
                .collect()
        } else {
            Vec::new()
        };
        visibility.target = Target::Module(Module {
            family: language,
            definers,
            reaching,
            declarers: others,
            rivals,
            attributes,
            packages,
            value: found
                .iter()
                .all(|(_, s)| matches!(s.kind.as_str(), "constant" | "variable")),
        });
        visibility
    }

    /// Whether anything about a file's imports matters to the rules.
    pub(super) fn applies(&self, file: &FileSnapshot) -> bool {
        match &self.target {
            Target::Any => false,
            Target::Module(m) => family(&file.language) == m.family,
            Target::Method { family: of, .. } => family(&file.language) == *of,
            Target::Macro(_) => file.language == "rs",
        }
    }

    /// Whether the occurrence at byte `at` of `lines[index]` can refer to what
    /// is searched for.
    pub(super) fn allows(
        &self,
        context: &FileContext,
        lines: &[&str],
        index: usize,
        at: usize,
    ) -> bool {
        let file = context.file;
        let auto = |root: &&str| file.path.starts_with(*root);
        if !self.applies(file) || self.auto_imports.iter().any(auto) {
            return true;
        }
        let code = lines[index];
        let before = code_before(lines, index, at);
        let before = before.as_ref();
        let after = code[at + self.name.len()..].trim_start();
        // `name!` invokes a macro, which nothing else is.
        let invoked = after.starts_with('!') && !after.starts_with("!=");
        if file.language == "rs"
            && invoked
            && !matches!(self.target, Target::Macro(_) | Target::Any)
        {
            return false;
        }
        match &self.target {
            Target::Any => true,
            Target::Macro(definers) => {
                let used = invoked
                    || before.ends_with("macro_rules!")
                    || code.trim_start().starts_with("use ");
                used && definers
                    .as_ref()
                    .is_none_or(|own| own.contains(file.path.as_str()))
            }
            Target::Method { parent, family } => {
                if before.ends_with('.') {
                    // Rust and Java read a field there unless it is called.
                    return !matches!(*family, "rs" | "java")
                        || after.starts_with('(')
                        || after.starts_with("::")
                        || code.trim_start().starts_with("import ");
                }
                let qualified = ["::", "->"].iter().any(|s| before.ends_with(s))
                    // `value.<T>name()`
                    || *family == "java" && type_arguments(before);
                qualified || self.bare_method(family, parent, context, lines, index, at, before)
            }
            Target::Module(module) => {
                self.module_use(module, context, lines, index, at, before, after)
            }
        }
    }

    /// Whether a method can be meant by its name alone.
    #[allow(clippy::too_many_arguments)]
    fn bare_method(
        &self,
        family: &str,
        parent: &str,
        context: &FileContext,
        lines: &[&str],
        index: usize,
        at: usize,
        before: &str,
    ) -> bool {
        let after = lines[index][at + self.name.len()..].trim_start();
        match family {
            // Only the body of the class itself sees its members by name.
            "py" => {
                !keyword_argument(before, after)
                    && enclosing_symbol(context.file, index + 1)
                        .is_some_and(|s| s.kind == "class" && s.name == parent)
            }
            // Destructuring and import clauses name methods without a dot.
            "js" => {
                let pattern = destructured(lines, index, at + self.name.len());
                // `name() {` in an object implements the method.
                let shorthand = (before.is_empty()
                    || before.ends_with(['{', ',', '*'])
                    || matches!(trailing_word(before), "async" | "get" | "set"))
                    && method_body(after);
                pattern || shorthand || context.imports().names.contains_key(self.name)
            }
            "java" => {
                // `@Since(value = 1)` names an annotation's element.
                if after.starts_with('=') && before.contains('@') {
                    return true;
                }
                // A call, not another type's declaration of the name, made
                // where the method is inherited or statically imported.
                after.starts_with('(')
                    && !declares(before)
                    && (context.imports().names.contains_key(self.name)
                        || context.inherits(index + 1, parent))
            }
            _ => false,
        }
    }

    /// Whether a module-level definition can be meant here.
    #[allow(clippy::too_many_arguments)]
    fn module_use(
        &self,
        module: &Module,
        context: &FileContext,
        lines: &[&str],
        index: usize,
        at: usize,
        before: &str,
        after: &str,
    ) -> bool {
        let file = context.file;
        let path = file.path.as_str();
        let own = module.definers.contains(path);
        // A file that imports no definer, however indirectly, means something
        // else where it declares or imports another definition of the name, or
        // takes the name from a path that was resolved.
        if !own && !module.reaching.contains(path) {
            let relative = match module.family {
                "js" | "py" => {
                    let receiver = before.strip_suffix('.');
                    let root = receiver.map_or(self.name, |r| chain_root(r.trim_end_matches('?')));
                    context.imports().relative.contains(root)
                }
                _ => false,
            };
            if relative || module.rivals.contains(path) {
                return false;
            }
        }
        let attribute = before.strip_suffix('.').filter(|rest| !rest.ends_with('.'));
        let key_position = before.is_empty() || before.ends_with(['{', ',']);
        let key = after.starts_with(':') && !after.starts_with("::") && !after.starts_with(":=");
        if attribute.is_some() && module.attributes {
            return true;
        }
        // Where a file declares the name itself, it means its own, unless the
        // declaration is the import.
        if !own
            && attribute.is_none()
            && !before.ends_with("::")
            && module.declarers.contains(path)
            && !file
                .resolved_imports
                .iter()
                .any(|d| module.definers.contains(d.as_str()))
        {
            return false;
        }
        match module.family {
            "js" => {
                // `{ name: … }` and `name?: Type` declare a property.
                let property = key || after.starts_with("?:");
                // Except in a pattern such as `{ name: local } = value`.
                if key_position && property && !destructured(lines, index, at + self.name.len()) {
                    return false;
                }
                match attribute {
                    Some(receiver) => {
                        let receiver = receiver.trim_end_matches(['?', '!']);
                        let root = chain_root(receiver);
                        matches!(root, "exports" | "module" | "window" | "globalThis" | "self")
                            || context.imports().binds(root)
                            || context.imports().dynamic
                            // `require("./x").name`
                            || receiver.ends_with(')') && receiver.contains("require(")
                    }
                    None => own || context.imports().binds(self.name),
                }
            }
            "py" => {
                if keyword_argument(before, after) {
                    return false;
                }
                match attribute {
                    Some(receiver) => context.imports().binds(chain_root(receiver)),
                    None => own || context.imports().binds(self.name) || context.imports().star,
                }
            }
            "go" => {
                if !module.value && key_position && key {
                    return false;
                }
                let at = dir(path);
                let imports = context.imports();
                let package = imports.package.as_str();
                let inside = module
                    .packages
                    .iter()
                    .any(|(d, name)| *d == at && name == package);
                if inside {
                    // A package never qualifies its own names.
                    return attribute.is_none();
                }
                if !self.name.starts_with(char::is_uppercase) {
                    return false;
                }
                module.packages.iter().any(|(at, name)| {
                    let Some(local) = imports.go_qualifier(file, at, name) else {
                        return false;
                    };
                    if local == "." {
                        return attribute.is_none();
                    }
                    attribute.is_some_and(|receiver| {
                        chain_root(receiver) == local && receiver.ends_with(local)
                    })
                })
            }
            "rs" => {
                // Methods and fields are not the module's items.
                if attribute.is_some() {
                    return false;
                }
                if let Some(qualifier) = before.strip_suffix("::") {
                    // `Type::name` is that type's item, and `std::name` is not
                    // the project's.
                    let last = trailing_word(qualifier);
                    return !last.starts_with(char::is_uppercase)
                        && !matches!(chain_root_path(qualifier), "std" | "core" | "alloc");
                }
                if !module.value && (key_position || before.ends_with("pub")) && key {
                    return false;
                }
                // `let` and `use` lines included, another file has to `use` it.
                let imports = context.imports();
                own || imports.binds(self.name) || imports.star || {
                    let line = lines[index].trim_start();
                    line.starts_with("use ") || line.starts_with("pub use ")
                }
            }
            _ => true,
        }
    }
}

/// Whether other files can only reach a definition by importing it. Scripts
/// share their globals, ambient declarations need no import, and test fixtures
/// are passed by name.
fn importable(file: &FileSnapshot, symbol: &Symbol) -> bool {
    match family(&file.language) {
        "js" => {
            let module = !file.imports.is_empty()
                || !file.exports.is_empty()
                || file.content.contains("module.exports")
                || file.content.contains("export ");
            let ambient = [".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|end| file.path.ends_with(end))
                || file.content.contains("declare global");
            module && !ambient
        }
        "py" => {
            let above = symbol.location.line.saturating_sub(1);
            let decorated = file
                .content
                .lines()
                .take(above)
                .skip(above.saturating_sub(4))
                .any(|line| line.trim_start().starts_with('@') && line.contains("fixture"));
            base(&file.path) != "conftest.py" && !decorated
        }
        // Macros and generated code aside, items are reached by path or `use`.
        "rs" => !file.content.contains("include!("),
        _ => true,
    }
}

/// The directories of the applications with a tool that imports exported names
/// unasked.
fn auto_imports(files: &[Arc<FileSnapshot>]) -> Vec<&str> {
    files
        .iter()
        .filter_map(|f| {
            let name = base(&f.path);
            let marker = name.starts_with("nuxt.config.") || name == "auto-imports.d.ts";
            marker.then(|| &f.path[..f.path.len() - name.len()])
        })
        .collect()
}

/// The files that import one of `targets`, directly or through others.
pub(super) fn importers<'a>(
    files: &'a [Arc<FileSnapshot>],
    targets: &HashSet<&'a str>,
) -> HashSet<&'a str> {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for file in files {
        for dependency in &file.resolved_imports {
            reverse.entry(dependency).or_default().push(&file.path);
        }
    }
    let mut found = HashSet::new();
    let mut pending: Vec<&str> = targets.iter().copied().collect();
    while let Some(at) = pending.pop() {
        for &importer in reverse.get(at).into_iter().flatten() {
            if found.insert(importer) {
                pending.push(importer);
            }
        }
    }
    found
}

/// Every directory and file name, without extensions: what a Python or Java
/// import of the project's own code starts with or ends in.
fn module_names(files: &[Arc<FileSnapshot>]) -> HashSet<&str> {
    let mut names = HashSet::new();
    for file in files {
        for part in file.path.split('/') {
            names.insert(part.split_once('.').map_or(part, |(stem, _)| stem));
        }
    }
    names
}

/// Whether the line declares a method called `name` at byte `column`, as
/// `async name(a) {` in a class or object does: no call.
pub(super) fn declares_method(code: &str, column: usize, name: &str) -> bool {
    let modifiers = [
        "async",
        "static",
        "get",
        "set",
        "public",
        "private",
        "protected",
        "override",
        "*",
    ];
    let mut before = code[..column].split_whitespace();
    before.all(|word| modifiers.contains(&word))
        && method_body(code[column + name.len()..].trim_start())
}

/// Whether `after` a name is a parameter list and the start of a body, as in
/// `(a, b): void {`.
fn method_body(after: &str) -> bool {
    if !after.starts_with('(') {
        return false;
    }
    let mut depth = 0usize;
    for (at, byte) in after.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    let rest = after[at + 1..].trim();
                    return rest.ends_with('{') && (rest == "{" || rest.starts_with(':'));
                }
            }
            _ => {}
        }
    }
    false
}

/// Whether `before` ends in the `.<T>` of a Java generic method call.
fn type_arguments(before: &str) -> bool {
    let Some(mut rest) = before.strip_suffix('>') else {
        return false;
    };
    let mut depth = 1usize;
    while let Some(at) = rest.rfind(['<', '>']) {
        if rest[at..].starts_with('<') {
            depth -= 1;
        } else {
            depth += 1;
        }
        rest = &rest[..at];
        if depth == 0 {
            return rest.ends_with('.');
        }
    }
    false
}

/// How many lines a destructuring pattern is followed to its end.
const MAX_PATTERN_LINES: usize = 40;

/// Whether the braces open at byte `from` of `lines[index]` are a pattern that
/// is assigned to.
fn destructured(lines: &[&str], index: usize, from: usize) -> bool {
    let mut depth = 0usize;
    let rest = std::iter::once(&lines[index][from..]).chain(lines.iter().skip(index + 1).copied());
    for line in rest.take(MAX_PATTERN_LINES) {
        for (at, byte) in line.bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' if depth > 0 => depth -= 1,
                b'}' => {
                    let after = line[at + 1..].trim_start();
                    return after.starts_with('=')
                        && !after.starts_with("==")
                        && !after.starts_with("=>");
                }
                b';' => return false,
                _ => {}
            }
        }
    }
    false
}

/// `name=value` among arguments or parameters.
fn keyword_argument(before: &str, after: &str) -> bool {
    let assigns = after.starts_with('=') && !after.starts_with("==");
    assigns && (before.ends_with(['(', ',']) || before.is_empty() && after.ends_with(','))
}

/// Whether what precedes `name(` makes it a Java declaration: a return type.
fn declares(before: &str) -> bool {
    if before.ends_with([']', '?']) && !before.trim_end_matches('?').is_empty() {
        return before.ends_with(']');
    }
    if before.ends_with('>') {
        return !before.ends_with("->");
    }
    let word = trailing_word(before);
    !word.is_empty()
        && !matches!(
            word,
            "return" | "new" | "else" | "throw" | "case" | "yield" | "assert" | "await"
        )
}

pub(super) fn trailing_word(text: &str) -> &str {
    let start = text
        .bytes()
        .rposition(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || !b.is_ascii()))
        .map_or(0, |at| at + 1);
    &text[start..]
}

/// The first name of the `a.b.c` that ends `text`, or "" when the chain starts
/// with something else, such as a call.
pub(super) fn chain_root(text: &str) -> &str {
    let mut rest = text.trim_end();
    loop {
        let word = trailing_word(rest);
        if word.is_empty() {
            return "";
        }
        let before = rest[..rest.len() - word.len()].trim_end();
        match before.strip_suffix('.') {
            Some(more) => rest = more.trim_end_matches(['?', '!']),
            None => return word,
        }
    }
}

/// The first segment of the Rust path that ends `text`.
fn chain_root_path(text: &str) -> &str {
    let mut rest = text;
    loop {
        let word = trailing_word(rest);
        let before = &rest[..rest.len() - word.len()];
        match before.strip_suffix("::") {
            Some(more) if !word.is_empty() => rest = more,
            _ => return word,
        }
    }
}
