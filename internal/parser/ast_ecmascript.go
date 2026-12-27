package parser

import (
	"bytes"
	"strings"

	ts "github.com/odvcencio/gotreesitter"
)

// A line this long holding this many declarations is generated code.
const (
	bundleLineBytes   = 500
	bundleLineSymbols = 5
)

// dropBundled removes the meaningless names of minified code without touching
// the rest of the file.
func dropBundled(symbols []Symbol, lines []string) []Symbol {
	perLine := map[int]int{}
	for _, s := range symbols {
		perLine[s.Location.Line]++
	}
	kept := []Symbol{}
	for _, s := range symbols {
		line := s.Location.Line
		if perLine[line] <= bundleLineSymbols || line > len(lines) || len(lines[line-1]) <= bundleLineBytes {
			kept = append(kept, s)
		}
	}
	return kept
}

// collectImports finds imports wherever they appear: statements, `require` in
// an `extends` clause, or `import()` in a type.
func (w jsWalker) collectImports(n *ts.Node) {
	switch w.kind(n) {
	case "import_statement":
		source := w.field(n, "source")
		if source == nil {
			source = w.field(w.child(n, "import_require_clause"), "source")
		}
		w.addImport(w.stringValue(source))
	case "export_statement":
		w.addImport(w.stringValue(w.field(n, "source")))
	case "import_type": // `import('./x').T` in a type
		w.addImport(w.stringValue(w.child(n, "string")))
	case "call_expression":
		function := w.field(n, "function")
		if w.text(function) == "require" || w.kind(function) == "import" {
			if args := w.named(w.field(n, "arguments")); len(args) > 0 {
				w.addImport(w.stringValue(args[0]))
			}
		}
	}
	for _, c := range n.Children() {
		w.collectImports(c)
	}
}

type jsScope struct {
	class    string // class whose body is being walked
	local    bool   // inside a function body
	exported bool   // directly under `export`
	outer    *ts.Node
}

type jsWalker struct {
	*syntaxTree
	*builder
}

func extractJS(t *syntaxTree, path string) *ParseResult {
	w := jsWalker{t, newBuilder(path, detectJSType(path))}
	w.walk(t.root, jsScope{})
	w.collectImports(t.root)
	w.result.Symbols = dropBundled(w.result.Symbols, t.lines)
	// Mark symbols exported later via `export { name }` or `export default name`.
	for i := range w.result.Symbols {
		if s := &w.result.Symbols[i]; s.Parent == "" && w.exports[s.Name] {
			s.Exported = true
		}
	}
	return w.result
}

// symbol records a declaration. outer is the statement that carries the doc
// comment and `export` keyword, n the declaration itself.
func (w jsWalker) symbol(nameNode *ts.Node, kind, parent string, exported bool, outer, n, body *ts.Node) {
	if outer == nil {
		outer = n
	}
	w.addSymbol(Symbol{
		Name:      w.text(nameNode),
		Type:      kind,
		Parent:    parent,
		Exported:  exported,
		Signature: w.signature(outer, nameNode, body),
		Doc:       leadingDocComment(w.lines, startLine(outer)-1, "//"),
	}, n, nameNode)
}

// signature starts on the line of the name, so decorators do not crowd out the
// declaration.
func (w jsWalker) signature(outer, name, body *ts.Node) string {
	start, end := outer.StartByte(), outer.EndByte()
	if name != nil && w.kind(outer) != "variable_declarator" {
		if lineStart := uint32(bytes.LastIndexByte(w.src[:name.StartByte()], '\n') + 1); lineStart > start {
			start = lineStart
		}
	}
	if body != nil && body.StartByte() > start {
		end = body.StartByte()
	}
	return w.snippet(start, end)
}

func (w jsWalker) walkChildren(n *ts.Node, scope jsScope) {
	for _, c := range w.named(n) {
		w.walk(c, scope)
	}
}

// inner is the scope for the contents of a declaration.
func inner(scope jsScope) jsScope { return jsScope{local: scope.local} }

func (w jsWalker) walk(n *ts.Node, scope jsScope) {
	switch w.kind(n) {
	case "export_statement":
		w.export(n, scope)

	case "function_declaration", "generator_function_declaration", "function_signature":
		name := w.field(n, "name")
		body := w.field(n, "body")
		w.symbol(name, "function", "", scope.exported, scope.outer, n, body)
		if scope.exported {
			w.addExport(w.text(name))
		}
		w.walk(body, jsScope{local: true})

	case "class_declaration", "abstract_class_declaration", "class":
		name := w.field(n, "name")
		body := w.field(n, "body")
		w.symbol(name, "class", "", scope.exported, scope.outer, n, body)
		if scope.exported {
			w.addExport(w.text(name))
		}
		w.walkChildren(body, jsScope{class: w.text(name), local: scope.local})

	case "interface_declaration", "type_alias_declaration", "enum_declaration":
		name := w.field(n, "name")
		kind := "type"
		body := w.field(n, "body")
		if w.kind(n) == "interface_declaration" {
			kind = "interface"
		}
		w.symbol(name, kind, "", scope.exported, scope.outer, n, body)
		if scope.exported {
			w.addExport(w.text(name))
		}

	case "lexical_declaration", "variable_declaration":
		w.variables(n, scope)

	case "method_definition", "abstract_method_signature", "method_signature":
		body := w.field(n, "body")
		if scope.class != "" {
			name := w.field(n, "name")
			w.symbol(name, "method", scope.class, !w.isPrivate(n, w.text(name)), nil, n, body)
		}
		w.walk(body, jsScope{local: true})

	case "public_field_definition", "field_definition":
		name := w.field(n, "name")
		if name == nil {
			name = w.field(n, "property")
		}
		value := w.field(n, "value")
		if scope.class != "" && w.isFunctionValue(value) {
			w.symbol(name, "method", scope.class, !w.isPrivate(n, w.text(name)), nil, n, w.field(value, "body"))
		}
		w.walk(value, jsScope{local: true})

	case "arrow_function", "function_expression", "generator_function":
		w.walkChildren(n, jsScope{local: true})

	case "assignment_expression":
		w.commonJSExport(n, scope)
		w.walkChildren(n, inner(scope))

	case "call_expression":
		w.walkChildren(n, inner(scope))

	case "for_statement", "for_in_statement", "while_statement", "do_statement",
		"if_statement", "switch_statement", "try_statement":
		// Variables in control-flow blocks are as local as those in functions.
		w.walkChildren(n, jsScope{local: true})

	default:
		// Wrappers such as `declare`, namespaces, and blocks keep the export
		// status of the statement around them.
		next := jsScope{local: scope.local}
		if k := w.kind(n); k == "ambient_declaration" || k == "expression_statement" {
			next.exported, next.outer = scope.exported, scope.outer
		}
		w.walkChildren(n, next)
	}
}

func (w jsWalker) export(n *ts.Node, scope jsScope) {
	if clause := w.child(n, "export_clause"); clause != nil {
		for _, spec := range w.named(clause) {
			name := w.field(spec, "alias")
			if name == nil {
				name = w.field(spec, "name")
			}
			w.addExport(w.text(name))
		}
		return
	}
	next := jsScope{local: scope.local, exported: true, outer: n}
	if declaration := w.field(n, "declaration"); declaration != nil {
		w.walk(declaration, next)
		return
	}
	// `export default <value>` or `export = value`.
	for _, c := range w.named(n) {
		switch w.kind(c) {
		case "identifier":
			w.addExport(w.text(c))
		case "string":
		default:
			w.walk(c, next)
		}
	}
}

func (w jsWalker) variables(n *ts.Node, scope jsScope) {
	declarators := []*ts.Node{}
	for _, c := range w.named(n) {
		if w.kind(c) == "variable_declarator" {
			declarators = append(declarators, c)
		}
	}
	for _, d := range declarators {
		name, value := w.field(d, "name"), w.field(d, "value")
		isFunction := w.isFunctionValue(value)
		// Local variables are noise for navigation; local functions are not.
		if w.kind(name) == "identifier" && (isFunction || !scope.local || scope.exported) {
			kind := "variable"
			var body *ts.Node
			if isFunction {
				kind, body = "function", w.field(value, "body")
			}
			outer := scope.outer
			if outer == nil {
				outer = n
			}
			at := n
			if len(declarators) > 1 {
				// One statement per signature would repeat it for every name.
				at, outer = d, d
			}
			w.symbol(name, kind, "", scope.exported, outer, at, body)
			if scope.exported {
				w.addExport(w.text(name))
			}
		}
		w.walk(value, inner(scope))
	}
}

func (w jsWalker) commonJSExport(n *ts.Node, scope jsScope) {
	left := w.field(n, "left")
	if w.kind(left) != "member_expression" {
		return
	}
	if object := w.text(w.field(left, "object")); object != "exports" && object != "module.exports" {
		return
	}
	name := w.field(left, "property")
	w.addExport(w.text(name))
	w.symbol(name, "export", "", true, scope.outer, n, w.field(w.field(n, "right"), "body"))
}

func (w jsWalker) isFunctionValue(n *ts.Node) bool {
	switch w.kind(n) {
	case "arrow_function", "function_expression", "generator_function":
		return true
	}
	return false
}

func (w jsWalker) isPrivate(n *ts.Node, name string) bool {
	return strings.HasPrefix(name, "#") || w.text(w.child(n, "accessibility_modifier")) == "private"
}

// stringValue returns the contents of a plain string literal.
func (w jsWalker) stringValue(n *ts.Node) string {
	if w.kind(n) != "string" {
		return ""
	}
	return strings.Trim(w.text(n), `"'`)
}
