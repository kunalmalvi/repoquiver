package parser

import (
	"bytes"
	"path/filepath"
	"strings"

	ts "github.com/odvcencio/gotreesitter"
	"github.com/odvcencio/gotreesitter/grammars/javascript"
	"github.com/odvcencio/gotreesitter/grammars/python"
	"github.com/odvcencio/gotreesitter/grammars/rust"
	"github.com/odvcencio/gotreesitter/grammars/tsx"
	"github.com/odvcencio/gotreesitter/grammars/typescript"
)

// Syntax-tree parsing for JavaScript, TypeScript, Python, and Rust. The
// line-based parsers remain as the fallback for input the grammar cannot
// finish.

const (
	parseTimeoutMicros = 2_000_000
	parseMemoryBudget  = 256 << 20
)

// syntaxTree is one parsed file.
type syntaxTree struct {
	lang  *ts.Language
	tree  *ts.Tree
	root  *ts.Node
	src   []byte
	lines []string
}

func grammarFor(path string) *ts.Language {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".js", ".jsx", ".mjs", ".cjs":
		return javascript.Language()
	case ".ts", ".mts", ".cts":
		return typescript.Language()
	case ".tsx":
		return tsx.Language()
	case ".py", ".pyi":
		return python.Language()
	case ".rs":
		return rust.Language()
	}
	return nil
}

// parseSyntax returns nil when there is no grammar for path or the parser could
// not finish. The caller must release a non-nil result.
func parseSyntax(path string, content []byte) (parsed *syntaxTree) {
	defer func() {
		if recover() != nil {
			parsed = nil
		}
	}()
	lang := grammarFor(path)
	if lang == nil {
		return nil
	}
	src := bytes.ReplaceAll(content, []byte("\r\n"), []byte("\n"))
	p := ts.NewParser(lang)
	p.SetTimeoutMicros(parseTimeoutMicros)
	p.SetMemoryBudgetBytes(parseMemoryBudget)
	tree, err := p.Parse(src)
	if err != nil || tree == nil {
		return nil
	}
	if tree.ParseStoppedEarly() || tree.RootNode() == nil {
		tree.Release()
		return nil
	}
	return &syntaxTree{lang: lang, tree: tree, root: tree.RootNode(), src: src, lines: strings.Split(string(src), "\n")}
}

func (t *syntaxTree) release() { t.tree.Release() }

func (t *syntaxTree) kind(n *ts.Node) string {
	if n == nil {
		return ""
	}
	return n.Type(t.lang)
}

func (t *syntaxTree) text(n *ts.Node) string {
	if n == nil {
		return ""
	}
	return n.Text(t.src)
}

func (t *syntaxTree) field(n *ts.Node, name string) *ts.Node {
	if n == nil {
		return nil
	}
	return n.ChildByFieldName(name, t.lang)
}

// named returns the named children of n.
func (t *syntaxTree) named(n *ts.Node) []*ts.Node {
	if n == nil {
		return nil
	}
	// NamedChild(i) rescans the siblings, which is quadratic on wide nodes.
	var out []*ts.Node
	for _, c := range n.Children() {
		if c.IsNamed() {
			out = append(out, c)
		}
	}
	return out
}

// child returns the first direct child, named or not, of the given kind.
func (t *syntaxTree) child(n *ts.Node, kind string) *ts.Node {
	if n == nil {
		return nil
	}
	for _, c := range n.Children() {
		if t.kind(c) == kind {
			return c
		}
	}
	return nil
}

func startLine(n *ts.Node) int { return int(n.StartPoint().Row) + 1 }

func endLine(n *ts.Node) int {
	end := n.EndPoint()
	line := int(end.Row) + 1
	if end.Column == 0 && line > startLine(n) {
		line--
	}
	return line
}

// header is the declaration text before its body.
func (t *syntaxTree) header(n, body *ts.Node) string {
	end := n.EndByte()
	if body != nil && body.StartByte() > n.StartByte() {
		end = body.StartByte()
	}
	return t.snippet(n.StartByte(), end)
}

// maxSignatureBytes bounds the text read for one signature; it is far above
// what normalizeSignature keeps.
const maxSignatureBytes = 2048

// snippet is the normalized source between two offsets.
func (t *syntaxTree) snippet(start, end uint32) string {
	if end-start > maxSignatureBytes {
		end = start + maxSignatureBytes
	}
	return normalizeSignature(strings.TrimPrefix(string(t.src[start:end]), "\ufeff"))
}

// builder collects a ParseResult without duplicate imports or exports.
type builder struct {
	result  *ParseResult
	imports map[string]bool
	subs    map[string]bool
	exports map[string]bool
}

func newBuilder(path, language string) *builder {
	return &builder{
		result:  &ParseResult{File: path, Language: language, Imports: []string{}, Exports: []string{}, Symbols: []Symbol{}},
		imports: map[string]bool{},
		subs:    map[string]bool{},
		exports: map[string]bool{},
	}
}

func (b *builder) addImport(name string) {
	if name = strings.TrimSpace(name); name != "" && !b.imports[name] {
		b.imports[name] = true
		b.result.Imports = append(b.result.Imports, name)
	}
}

func (b *builder) addSubImport(name string) {
	if name != "" && !b.subs[name] {
		b.subs[name] = true
		b.result.SubImports = append(b.result.SubImports, name)
	}
}

func (b *builder) addExport(name string) {
	if name = strings.TrimSpace(name); name != "" && !b.exports[name] {
		b.exports[name] = true
		b.result.Exports = append(b.result.Exports, name)
	}
}

// addSymbol records n. The line is that of its name, not of any decorator, so
// reference search can recognize the definition.
func (b *builder) addSymbol(s Symbol, n, name *ts.Node) {
	if s.Name == "" {
		return
	}
	line := startLine(n)
	if name != nil {
		line = startLine(name)
	}
	s.Location = Location{File: b.result.File, Line: line, EndLine: endLine(n)}
	b.result.Symbols = append(b.result.Symbols, s)
}

// parseWithSyntax prefers the syntax tree. For a file with syntax errors it
// keeps whichever of the two parsers found more symbols.
func parseWithSyntax(path string, content []byte, extract func(*syntaxTree) *ParseResult,
	byLines func(string, []byte) (*ParseResult, error)) (*ParseResult, error) {
	t := parseSyntax(path, content)
	if t == nil {
		result, err := byLines(path, content)
		if result != nil {
			result.Degraded = grammarFor(path) != nil
		}
		return result, err
	}
	defer t.release()
	result := extract(t)
	result.Dependencies = append([]string(nil), result.Imports...)
	if !t.root.HasError() {
		result.NonCode, result.Lexed = t.nonCodeSpans(), true
		return result, nil
	}
	result.ParseError = "syntax error: structure may be incomplete"
	if fallback, err := byLines(path, content); err == nil && len(fallback.Symbols) > len(result.Symbols) {
		fallback.ParseError = result.ParseError
		return fallback, nil
	}
	return result, nil
}

// nonCode lists the node kinds whose text is never a symbol reference.
// Interpolated expressions are separate nodes and stay visible.
var nonCode = map[string]bool{
	"comment": true, "line_comment": true, "block_comment": true,
	"string_fragment": true, "string_content": true, "escape_sequence": true,
	"jsx_text": true, "regex_pattern": true, "char_literal": true, "lifetime": true,
}

// nonCodeSpans returns the start and end byte offsets, in pairs and in order,
// of the comments and literal text in the file.
func (t *syntaxTree) nonCodeSpans() []uint32 {
	spans := []uint32{}
	var visit func(*ts.Node)
	visit = func(n *ts.Node) {
		if nonCode[t.kind(n)] {
			spans = append(spans, n.StartByte(), n.EndByte())
			return
		}
		for _, c := range n.Children() {
			visit(c)
		}
	}
	visit(t.root)
	return spans
}

// BlankSpans replaces the spans with spaces, keeping line and column positions.
// content must be the CRLF-normalized source the spans were taken from.
func BlankSpans(content string, spans []uint32) string {
	out := []byte(content)
	for i := 0; i+1 < len(spans); i += 2 {
		for at := int(spans[i]); at < int(spans[i+1]) && at < len(out); at++ {
			if out[at] != '\n' {
				out[at] = ' '
			}
		}
	}
	return string(out)
}
