package parser

import (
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

// macroItems reads declarations wrapped in an item-level macro, such as
// `cfg_rt! { pub fn spawn() {} }`. Bodies that are not plain Rust are ignored.
func (w rustWalker) macroItems(n *ts.Node, scope rustScope) {
	body := w.child(n, "token_tree")
	if scope.local || scope.macros >= maxMacroDepth || body == nil {
		return
	}
	text := w.text(body)
	if len(text) < 2 || text[0] != '{' || text[len(text)-1] != '}' {
		return
	}
	// Leading newlines keep line numbers the same as in the file.
	padded := strings.Repeat("\n", int(body.StartPoint().Row)) + " " + text[1:len(text)-1]
	t := parseSyntax(w.result.File, []byte(padded))
	if t == nil {
		return
	}
	defer t.release()
	if t.root.HasError() {
		return
	}
	scope.macros++
	rustWalker{t, w.builder}.walk(t.root, scope)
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
