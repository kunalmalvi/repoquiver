//! What receiver type inference reads from one file, and the compact form the
//! index keeps it in. The index holds every file for as long as the server
//! runs, and structures of strings would take several times the memory.

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

/// A type, or where one comes from, as far as one file says. Other files are
/// consulted only when a search evaluates it. `u32`s are positions in
/// [`TypeFacts::exprs`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TypeExpr {
    /// A name bound here to something of unknown type, such as a parameter.
    Local,
    /// A type written in a declaration, such as `Foo` or `pkg.Foo`.
    Named(String),
    /// A value constructed there, so of exactly that type.
    New(String),
    /// What a name means at the top of its file: a type, function, value,
    /// import, or something of the same package.
    Name(String),
    /// What an import binds: the module, and the name in it, "" for the module
    /// itself.
    Import(String, String),
    /// A field, attribute, or module item.
    Member(u32, String),
    /// The result of calling it.
    Call(u32),
    /// An element of it: of a list, a slice, an array, or an `Option`.
    Item(u32),
    /// A library collection, or wrapper such as `Option`, of the second.
    Container(String, u32),
    /// A function or method and what it returns.
    Function(u32),
    /// `this` or `self` in a member of the class.
    SelfType(String),
    /// The class itself, as `cls` or `Self::`.
    SelfClass(String),
    /// `super` in the class.
    Super(String),
    /// A literal, or a type the language itself provides.
    Builtin(String),
    /// In a Java class: a field of it or of its ancestors, else a type or
    /// static import of that name.
    Field(String, String),
    /// A pytest fixture of this name.
    Fixture(String),
    /// Java's call without a receiver, in a class that extends another and is
    /// nested in one: the class, else what the call means around it.
    Implicit(String, u32),
    /// A word that names no definition: a module path's segment in an import,
    /// or a keyword such as TypeScript's `never`.
    NotAName,
    /// The name a method or property is declared with, which uses no
    /// module-level definition.
    Declaration,
    /// `new` of what an expression names.
    Construct(u32),
}

/// A class, interface, struct, trait, or other type a file declares.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeDecl {
    pub name: String,
    /// The declaring line, from 1.
    pub line: u32,
    /// An interface, trait, or protocol, which other types implement.
    pub interface: bool,
    /// Members may come from somewhere not written here, as with `__getattr__`
    /// or `impl Deref`.
    pub open: bool,
    /// What it extends, implements, or embeds.
    pub supers: Vec<u32>,
    /// Adds to a type declared elsewhere, as a Rust `impl` block does.
    pub extension: bool,
    /// What indexing or iterating a named collection type gives.
    pub element: Option<u32>,
}

/// A field or method of a type, declared in the type or for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberDecl {
    /// The type's name, as written where the member is declared.
    pub owner: String,
    pub name: String,
    /// The declaring line, from 1.
    pub line: u32,
    /// A [`TypeExpr::Function`] for methods, else the field's type.
    pub value: u32,
    /// Only assigned, as by `self.x = …`: an ancestor's declaration wins.
    pub assigned: bool,
    /// Of the type itself, not of its values.
    pub is_static: bool,
}

/// What type inference reads from one file; see `parser::facts`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeFacts {
    pub exprs: Vec<TypeExpr>,
    /// (byte offset of a name, expression) pairs by offset: for `x.name` the
    /// type of `x`, and for a bare name what it is bound to.
    pub uses: Vec<(u32, u32)>,
    pub types: Vec<TypeDecl>,
    pub members: Vec<MemberDecl>,
    /// Names bound at the top of the file, and what to.
    pub names: Vec<(String, u32)>,
    /// Modules whose every name is imported, as by `from m import *`.
    pub stars: Vec<String>,
    /// Names bound inside functions and blocks, which hide the file's own: a
    /// [`TypeExpr::Name`], and the bytes where the binding holds.
    pub locals: Vec<(u32, u32, u32)>,
    /// The Go or Java package.
    pub package: String,
}

impl TypeFacts {
    /// Orders what is looked up by name, keeping those of one name in the order
    /// written. The parsers do this, so stored facts are in this order. A generated file may declare tens of thousands of types, too
    /// many to look through each time.
    pub fn sort_by_name(&mut self) {
        self.types.sort_by(|a, b| a.name.cmp(&b.name));
        self.members.sort_by(|a, b| a.owner.cmp(&b.owner));
        self.names.sort_by(|a, b| a.0.cmp(&b.0));
    }

    /// The declarations of a type name. Needs [`TypeFacts::sort_by_name`].
    pub fn types_named(&self, name: &str) -> &[TypeDecl] {
        named(&self.types, name, |d| &d.name)
    }

    /// The members written for an owner. Needs [`TypeFacts::sort_by_name`].
    pub fn members_of(&self, owner: &str) -> &[MemberDecl] {
        named(&self.members, owner, |m| &m.owner)
    }

    /// What a top-level name is bound to. Needs [`TypeFacts::sort_by_name`].
    pub fn bound(&self, name: &str) -> &[(String, u32)] {
        named(&self.names, name, |n| &n.0)
    }
}

/// The run of `items`, ordered by `key`, whose key is `name`.
fn named<'a, T>(items: &'a [T], name: &str, key: impl Fn(&T) -> &str) -> &'a [T] {
    let start = items.partition_point(|item| key(item) < name);
    let length = items[start..].partition_point(|item| key(item) == name);
    &items[start..start + length]
}

/// [`TypeFacts`] packed into bytes: a table of the file's distinct names, then
/// every list with its numbers written in as few bytes as they need. Persisted
/// as base64.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PackedFacts(Box<[u8]>);

impl std::fmt::Debug for PackedFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "PackedFacts({} bytes)", self.0.len())
    }
}

impl PackedFacts {
    pub fn new(facts: &TypeFacts) -> PackedFacts {
        if *facts == TypeFacts::default() {
            return PackedFacts::default();
        }
        let mut writer = Writer::default();
        writer.facts(facts);
        PackedFacts(writer.finish().into_boxed_slice())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The facts, or none at all if the bytes are not what `new` wrote.
    pub fn unpack(&self) -> TypeFacts {
        if self.0.is_empty() {
            return TypeFacts::default();
        }
        Reader::new(&self.0)
            .and_then(|mut r| r.facts())
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct Writer<'a> {
    names: Vec<&'a str>,
    ids: std::collections::HashMap<&'a str, u32>,
    body: Vec<u8>,
}

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n as u8 & 0x7f) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

impl<'a> Writer<'a> {
    fn number(&mut self, n: impl Into<u64>) {
        varint(&mut self.body, n.into());
    }

    fn count(&mut self, n: usize) {
        self.number(n as u64);
    }

    fn name(&mut self, name: &'a str) {
        let next = self.names.len() as u32;
        let id = *self.ids.entry(name).or_insert_with(|| {
            self.names.push(name);
            next
        });
        self.number(id);
    }

    fn expr(&mut self, expr: &'a TypeExpr) {
        use TypeExpr::*;
        let tag: u8 = match expr {
            Local => 0,
            Named(_) => 1,
            New(_) => 2,
            Name(_) => 3,
            Import(..) => 4,
            Member(..) => 5,
            Call(_) => 6,
            Item(_) => 7,
            Container(..) => 8,
            Function(_) => 9,
            SelfType(_) => 10,
            SelfClass(_) => 11,
            Super(_) => 12,
            Builtin(_) => 13,
            Field(..) => 14,
            Fixture(_) => 15,
            NotAName => 16,
            Declaration => 17,
            Construct(_) => 18,
            Implicit(..) => 19,
        };
        self.body.push(tag);
        match expr {
            Local | NotAName | Declaration => {}
            Named(a) | New(a) | Name(a) | SelfType(a) | SelfClass(a) | Super(a) | Builtin(a)
            | Fixture(a) => self.name(a),
            Import(a, b) | Field(a, b) => {
                self.name(a);
                self.name(b);
            }
            Member(base, name) => {
                self.number(*base);
                self.name(name);
            }
            Container(kind, element) | Implicit(kind, element) => {
                self.name(kind);
                self.number(*element);
            }
            Call(e) | Item(e) | Function(e) | Construct(e) => self.number(*e),
        }
    }

    fn facts(&mut self, facts: &'a TypeFacts) {
        self.count(facts.exprs.len());
        for expr in &facts.exprs {
            self.expr(expr);
        }
        self.count(facts.uses.len());
        let mut last = 0;
        for &(at, expr) in &facts.uses {
            self.number(at.wrapping_sub(last));
            self.number(expr);
            last = at;
        }
        self.count(facts.types.len());
        for declared in &facts.types {
            self.name(&declared.name);
            self.number(declared.line);
            let flags = u8::from(declared.interface)
                | u8::from(declared.open) << 1
                | u8::from(declared.extension) << 2;
            self.body.push(flags);
            self.number(declared.element.map_or(0, |e| u64::from(e) + 1));
            self.count(declared.supers.len());
            for &expr in &declared.supers {
                self.number(expr);
            }
        }
        self.count(facts.members.len());
        for member in &facts.members {
            self.name(&member.owner);
            self.name(&member.name);
            self.number(member.line);
            let flags = u64::from(member.assigned) | u64::from(member.is_static) << 1;
            self.number(u64::from(member.value) << 2 | flags);
        }
        self.count(facts.names.len());
        for (name, expr) in &facts.names {
            self.name(name);
            self.number(*expr);
        }
        self.count(facts.stars.len());
        for star in &facts.stars {
            self.name(star);
        }
        self.count(facts.locals.len());
        for &(name, start, end) in &facts.locals {
            self.number(name);
            self.number(start);
            self.number(end.saturating_sub(start));
        }
        self.name(&facts.package);
    }

    fn finish(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.body.len());
        varint(&mut out, self.names.len() as u64);
        for name in self.names {
            varint(&mut out, name.len() as u64);
            out.extend_from_slice(name.as_bytes());
        }
        out.extend_from_slice(&self.body);
        out
    }
}

struct Reader<'a> {
    names: Vec<&'a str>,
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Option<Reader<'a>> {
        let mut reader = Reader {
            names: Vec::new(),
            rest: bytes,
        };
        for _ in 0..reader.count()? {
            let length = reader.count()?;
            let (name, rest) = reader.rest.split_at_checked(length)?;
            reader.names.push(std::str::from_utf8(name).ok()?);
            reader.rest = rest;
        }
        Some(reader)
    }

    fn byte(&mut self) -> Option<u8> {
        let (&byte, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(byte)
    }

    fn long(&mut self) -> Option<u64> {
        let mut found = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            found |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(found);
            }
        }
        None
    }

    fn number(&mut self) -> Option<u32> {
        u32::try_from(self.long()?).ok()
    }

    /// A length, which the bytes left must be able to hold.
    fn count(&mut self) -> Option<usize> {
        let count = usize::try_from(self.long()?).ok()?;
        (count <= self.rest.len()).then_some(count)
    }

    fn name(&mut self) -> Option<String> {
        let id = self.number()?;
        self.names.get(id as usize).map(|&n| n.to_string())
    }

    fn expr(&mut self) -> Option<TypeExpr> {
        use TypeExpr::*;
        Some(match self.byte()? {
            0 => Local,
            1 => Named(self.name()?),
            2 => New(self.name()?),
            3 => Name(self.name()?),
            4 => Import(self.name()?, self.name()?),
            5 => Member(self.number()?, self.name()?),
            6 => Call(self.number()?),
            7 => Item(self.number()?),
            8 => Container(self.name()?, self.number()?),
            9 => Function(self.number()?),
            10 => SelfType(self.name()?),
            11 => SelfClass(self.name()?),
            12 => Super(self.name()?),
            13 => Builtin(self.name()?),
            14 => Field(self.name()?, self.name()?),
            15 => Fixture(self.name()?),
            16 => NotAName,
            17 => Declaration,
            18 => Construct(self.number()?),
            19 => Implicit(self.name()?, self.number()?),
            _ => return None,
        })
    }

    /// `count` items read by `item`.
    fn list<T>(&mut self, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let count = self.count()?;
        (0..count).map(|_| item(self)).collect()
    }

    fn facts(&mut self) -> Option<TypeFacts> {
        let exprs = self.list(Self::expr)?;
        let mut last = 0u32;
        let count = self.count()?;
        let mut uses = Vec::with_capacity(count);
        for _ in 0..count {
            last = last.wrapping_add(self.number()?);
            uses.push((last, self.number()?));
        }
        let types = self.list(|r| {
            let name = r.name()?;
            let line = r.number()?;
            let flags = r.byte()?;
            let element = r.number()?.checked_sub(1);
            Some(TypeDecl {
                name,
                line,
                interface: flags & 1 != 0,
                open: flags & 2 != 0,
                extension: flags & 4 != 0,
                element,
                supers: r.list(Self::number)?,
            })
        })?;
        let members = self.list(|r| {
            let owner = r.name()?;
            let name = r.name()?;
            let line = r.number()?;
            let value = r.long()?;
            Some(MemberDecl {
                owner,
                name,
                line,
                value: u32::try_from(value >> 2).ok()?,
                assigned: value & 1 != 0,
                is_static: value & 2 != 0,
            })
        })?;
        Some(TypeFacts {
            exprs,
            uses,
            types,
            members,
            names: self.list(|r| Some((r.name()?, r.number()?)))?,
            stars: self.list(Self::name)?,
            locals: self.list(|r| {
                let name = r.number()?;
                let start = r.number()?;
                Some((name, start, start.saturating_add(r.number()?)))
            })?,
            package: self.name()?,
        })
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = 0u32;
        for at in 0..3 {
            word = word << 8 | u32::from(chunk.get(at).copied().unwrap_or(0));
        }
        for at in 0..4 {
            if at <= chunk.len() {
                out.push(char::from(BASE64[(word >> (18 - 6 * at) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut word, mut bits) = (0u32, 0);
    for byte in text.bytes().take_while(|&b| b != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        word = word << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((word >> bits) as u8);
        }
    }
    Some(out)
}

impl Serialize for PackedFacts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for PackedFacts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<str>>::deserialize(deserializer)?;
        let bytes = decode(&text).ok_or_else(|| de::Error::custom("invalid base64"))?;
        Ok(PackedFacts(bytes.into_boxed_slice()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_survive_packing_and_persisting() {
        let facts = TypeFacts {
            exprs: vec![
                TypeExpr::Local,
                TypeExpr::Named("Gson".into()),
                TypeExpr::Import("a.b".into(), "C".into()),
                TypeExpr::Member(1, "toJson".into()),
                TypeExpr::Call(3),
                TypeExpr::Item(4),
                TypeExpr::Container("List".into(), 1),
                TypeExpr::Function(1),
                TypeExpr::Field("A".into(), "b".into()),
                TypeExpr::Construct(3),
                TypeExpr::NotAName,
                TypeExpr::Declaration,
                TypeExpr::Fixture("app".into()),
                TypeExpr::Builtin("str".into()),
                TypeExpr::Super("A".into()),
                TypeExpr::SelfClass("A".into()),
                TypeExpr::SelfType("A".into()),
                TypeExpr::Name("é".into()),
                TypeExpr::New("A".into()),
                TypeExpr::Implicit("B".into(), 1),
            ],
            uses: vec![(3, 1), (200, 4), (70_000, 2)],
            types: vec![TypeDecl {
                name: "A".into(),
                line: 4,
                interface: true,
                open: false,
                extension: true,
                supers: vec![1, 2],
                element: Some(0),
            }],
            members: vec![MemberDecl {
                owner: "A".into(),
                name: "b".into(),
                line: 5,
                value: 7,
                assigned: true,
                is_static: true,
            }],
            names: vec![("x".into(), 2)],
            stars: vec!["m".into()],
            locals: vec![(17, 10, 90)],
            package: "p".into(),
        };
        let packed = PackedFacts::new(&facts);
        assert_eq!(packed.unpack(), facts);
        let text = serde_json::to_string(&packed).unwrap();
        let read: PackedFacts = serde_json::from_str(&text).unwrap();
        assert_eq!(read, packed);
        // Damaged bytes give nothing rather than panicking.
        for length in 0..packed.0.len() {
            PackedFacts(packed.0[..length].into()).unpack();
        }
        assert!(serde_json::from_str::<PackedFacts>("\"?\"").is_err());
        assert!(PackedFacts::new(&TypeFacts::default()).is_empty());
    }
}
