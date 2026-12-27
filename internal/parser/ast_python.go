package parser

import (
	"strings"

	ts "github.com/odvcencio/gotreesitter"
)

type pyScope struct {
	class string // class whose body is being walked
	local bool   // inside a function or class body
}

type pyWalker struct {
	*syntaxTree
	*builder
}

func extractPython(t *syntaxTree, path string) *ParseResult {
	w := pyWalker{t, newBuilder(path, "python")}
	w.walk(t.root, pyScope{})
	return w.result
}

// signature is the def or class statement without comments.
func (w pyWalker) signature(n *ts.Node) string {
	header, _ := pythonHeaderSignature(w.lines, startLine(n)-1)
	return normalizeSignature(strings.TrimPrefix(header, "\ufeff"))
}

func (w pyWalker) walkChildren(n *ts.Node, scope pyScope) {
	for _, c := range w.named(n) {
		w.walk(c, scope)
	}
}

func (w pyWalker) walk(n *ts.Node, scope pyScope) {
	switch w.kind(n) {
	case "import_statement":
		for _, c := range w.named(n) {
			w.addImport(w.importedName(c))
		}
	case "future_import_statement":
		w.addImport("__future__")
	case "import_from_statement":
		w.fromImport(n)
	case "class_definition":
		name := w.text(w.field(n, "name"))
		body := w.field(n, "body")
		exported := !scope.local && !strings.HasPrefix(name, "_")
		w.addSymbol(Symbol{Name: name, Type: "class", Parent: scope.class, Exported: exported,
			Signature: w.signature(n), Doc: w.docstring(body)}, n, w.field(n, "name"))
		if exported {
			w.addExport(name)
		}
		w.walkChildren(body, pyScope{class: name, local: true})
	case "function_definition":
		name := w.text(w.field(n, "name"))
		body := w.field(n, "body")
		kind := "function"
		if scope.class != "" {
			kind = "method"
		}
		if w.child(n, "async") != nil {
			kind = "async_" + kind
		}
		exported := !strings.HasPrefix(name, "_")
		w.addSymbol(Symbol{Name: name, Type: kind, Parent: scope.class, Exported: exported,
			Signature: w.signature(n), Doc: w.docstring(body)}, n, w.field(n, "name"))
		if !scope.local && exported {
			w.addExport(name)
		}
		w.walkChildren(body, pyScope{local: true})
	case "assignment":
		if left := w.field(n, "left"); !scope.local && w.kind(left) == "identifier" && isPythonConstant(w.text(left)) {
			w.addExport(w.text(left))
			w.addSymbol(Symbol{Name: w.text(left), Type: "constant", Exported: true,
				Signature: w.snippet(n.StartByte(), n.EndByte()), Doc: leadingDocComment(w.lines, startLine(n)-1, "#")}, n, left)
		}
	default:
		// if/try/with blocks do not open a scope in Python.
		w.walkChildren(n, scope)
	}
}

// importedName drops the `as alias` part of an imported name.
func (w pyWalker) importedName(n *ts.Node) string {
	if w.kind(n) == "aliased_import" {
		n = w.field(n, "name")
	}
	return w.text(n)
}

func (w pyWalker) fromImport(n *ts.Node) {
	moduleNode := w.field(n, "module_name")
	module := strings.Join(strings.Fields(w.text(moduleNode)), "")
	w.addImport(module)
	for i, c := range n.Children() {
		if n.FieldNameForChild(i, w.lang) != "name" || !c.IsNamed() {
			continue
		}
		name := w.importedName(c)
		// Relative dot-only imports name modules; otherwise the name may be a
		// submodule.
		if strings.Trim(module, ".") == "" {
			w.addImport(module + name)
		} else {
			w.addSubImport(module + "." + name)
		}
	}
}

func (w pyWalker) docstring(body *ts.Node) string {
	statements := w.named(body)
	if len(statements) == 0 {
		return ""
	}
	first := statements[0]
	if w.kind(first) == "expression_statement" {
		if parts := w.named(first); len(parts) == 1 {
			first = parts[0]
		}
	}
	if w.kind(first) != "string" {
		return ""
	}
	text := strings.TrimLeft(w.text(first), "rRuUbBfF")
	return cleanDocComment(strings.Trim(text, `"'`))
}
