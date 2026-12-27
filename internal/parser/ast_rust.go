package parser

import (
	"strings"

	ts "github.com/odvcencio/gotreesitter"
)

type rustScope struct {
	parent  string // impl target or trait whose body is being walked
	modules int    // enclosing inline modules
}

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
		w.walkChildren(body, rustScope{modules: scope.modules + 1})
	case "impl_item":
		w.walkChildren(w.field(n, "body"), rustScope{parent: w.baseType(w.field(n, "type")), modules: scope.modules})
	case "trait_item":
		name := w.declare(n, "trait", rustScope{}, true)
		w.walkChildren(w.field(n, "body"), rustScope{parent: name, modules: scope.modules})
	case "struct_item", "union_item":
		w.declare(n, "struct", rustScope{}, true)
	case "enum_item":
		w.declare(n, "enum", rustScope{}, true)
	case "type_item":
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
		w.walkChildren(w.field(n, "body"), rustScope{modules: scope.modules})
	default:
		w.walkChildren(n, scope)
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
