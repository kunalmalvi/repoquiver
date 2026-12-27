package parser

import (
	"regexp"
	"strings"

	ts "github.com/odvcencio/gotreesitter"
)

type rustScope struct {
	parent  string // impl target or trait whose body is being walked
	modules int    // enclosing inline modules
	local   bool   // inside a function body
	macros  int    // enclosing item-wrapping macros
}

// maxMacroDepth bounds how far nested item-wrapping macros are followed.
const maxMacroDepth = 4

type rustWalker struct {
	*syntaxTree
	*builder
}

func extractRust(t *syntaxTree, path string) *ParseResult {
	w := rustWalker{t, newBuilder(path, "rust")}
	w.walk(t.root, rustScope{})
	return w.result
}

func (w rustWalker) walkChildren(n *ts.Node, scope rustScope) {
	for _, c := range w.named(n) {
		w.walk(c, scope)
	}
}

func (w rustWalker) walk(n *ts.Node, scope rustScope) {
	switch w.kind(n) {
	case "use_declaration":
		for _, path := range expandRustUse(w.useText(w.field(n, "argument"))) {
			w.addImport(outsideInlineMods(path, scope.modules))
		}
	case "mod_item":
		name := w.text(w.field(n, "name"))
		if w.isPublic(n) {
			w.addExport(name)
		}
		// Only `mod x;` names another file; `mod x {}` is inline.
		body := w.field(n, "body")
		if body == nil {
			w.addImport("mod:" + name)
			return
		}
		inner := scope
		inner.parent, inner.modules = "", scope.modules+1
		w.walkChildren(body, inner)
	case "impl_item":
		inner := scope
		inner.parent = w.baseType(w.field(n, "type"))
		w.walkChildren(w.field(n, "body"), inner)
	case "trait_item":
		inner := scope
		inner.parent = w.declare(n, "trait", rustScope{}, true)
		w.walkChildren(w.field(n, "body"), inner)
	case "struct_item", "union_item":
		w.declare(n, "struct", rustScope{}, true)
	case "enum_item":
		w.declare(n, "enum", rustScope{}, true)
	case "type_item", "associated_type":
		w.declare(n, "type", scope, true)
	case "const_item", "static_item":
		w.declare(n, "constant", scope, false)
	case "macro_definition":
		w.declare(n, "macro", rustScope{}, false)
	case "function_item", "function_signature_item":
		kind := "function"
		if scope.parent != "" {
			kind = "method"
		}
		w.declare(n, kind, scope, true)
		w.walkChildren(w.field(n, "body"), rustScope{modules: scope.modules, local: true, macros: scope.macros})
	case "macro_invocation":
		w.macroItems(n, scope)
	default:
		w.walkChildren(n, scope)
	}
}

// itemKeyword marks macro bodies that may declare something.
var itemKeyword = regexp.MustCompile(`\b(?:fn|struct|enum|trait|impl|mod|use|const|static|type|union)\s`)

// macroItems reads declarations wrapped in an item-level macro, such as
// `cfg_rt! { pub fn spawn() {} }`.
func (w rustWalker) macroItems(n *ts.Node, scope rustScope) {
	body := w.child(n, "token_tree")
	if scope.local || scope.macros >= maxMacroDepth || body == nil {
		return
	}
	text := w.text(body)
	if len(text) < 2 || text[0] != '{' || text[len(text)-1] != '}' || !itemKeyword.MatchString(text) {
		return
	}
	source := []byte(text[1 : len(text)-1])
	found := newBuilder(w.result.File, "rust")
	if t := parseSyntax(w.result.File, source); t != nil && !t.root.HasError() {
		inner := scope
		inner.macros++
		rustWalker{t, found}.walk(t.root, inner)
		t.release()
	} else {
		if t != nil {
			t.release()
		}
		// Not plain Rust, as in cfg_if! or bitflags!: read it line by line.
		result, err := (&RustParser{}).parseLines(w.result.File, source)
		if err != nil {
			return
		}
		found.result = result
		for i := range found.result.Symbols {
			if found.result.Symbols[i].Parent == "" {
				found.result.Symbols[i].Parent = scope.parent
			}
		}
	}
	w.merge(found.result, int(body.StartPoint().Row))
}

// merge adds what was read from a macro body that starts after rows lines.
func (w rustWalker) merge(found *ParseResult, rows int) {
	for _, s := range found.Symbols {
		if s.Name == "ref" { // lazy_static!'s `static ref NAME`
			continue
		}
		s.Location.Line += rows
		s.Location.EndLine += rows
		w.result.Symbols = append(w.result.Symbols, s)
	}
	for _, name := range found.Imports {
		w.addImport(name)
	}
	for _, name := range found.Exports {
		w.addExport(name)
	}
}

// declare records an item and returns its name. Items without a parent that
// are `pub` are also exports.
func (w rustWalker) declare(n *ts.Node, kind string, scope rustScope, useBody bool) string {
	name := w.text(w.field(n, "name"))
	var body *ts.Node
	if useBody {
		body = w.field(n, "body")
	}
	exported := w.isPublic(n)
	signature := strings.TrimSuffix(w.header(n, body), ";")
	w.addSymbol(Symbol{Name: name, Type: kind, Parent: scope.parent, Exported: exported,
		Signature: signature, Doc: leadingDocComment(w.lines, startLine(n)-1, "///", "//")}, n, w.field(n, "name"))
	if exported && scope.parent == "" {
		w.addExport(name)
	}
	return name
}

func (w rustWalker) isPublic(n *ts.Node) bool {
	return w.child(n, "visibility_modifier") != nil
}

// useText is the argument of a use declaration without comments.
func (w rustWalker) useText(n *ts.Node) string {
	lines := strings.Split(w.text(n), "\n")
	for i, line := range lines {
		if cut := strings.Index(line, "//"); cut >= 0 {
			lines[i] = line[:cut]
		}
	}
	return strings.Join(strings.Fields(strings.Join(lines, " ")), " ")
}

// baseType reduces `&'a mut a::B<T>` to `B`.
func (w rustWalker) baseType(n *ts.Node) string {
	switch w.kind(n) {
	case "generic_type", "reference_type":
		return w.baseType(w.field(n, "type"))
	case "scoped_type_identifier":
		return w.text(w.field(n, "name"))
	case "dynamic_type":
		return w.baseType(w.field(n, "trait"))
	}
	return w.text(n)
}
