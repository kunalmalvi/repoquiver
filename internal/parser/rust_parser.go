package parser

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

type RustParser struct{}

func NewRustParser() *RustParser {
	return &RustParser{}
}

var (
	rustUseStart    = regexp.MustCompile(`^(?:pub(?:\([^)]*\))?\s+)?use\s`)
	rustUseRegex    = regexp.MustCompile(`^(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);`)
	rustModRegex    = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?mod\s+([a-zA-Z0-9_]+)`)
	rustStructRegex = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?struct\s+(\w+)`)
	rustEnumRegex   = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?enum\s+(\w+)`)
	rustTraitRegex  = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?trait\s+(\w+)`)
	rustTypeRegex   = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?type\s+(\w+)`)
	// rustImplRegex runs on a line whose generics have been stripped.
	rustImplRegex  = regexp.MustCompile(`^(?:unsafe\s+)?impl\s+(?:!?[A-Za-z0-9_:]+\s+for\s+)?(?:&\s*(?:'\w+\s+)?(?:mut\s+)?)?(?:dyn\s+)?(?:[A-Za-z0-9_]+\s*::\s*)*([A-Za-z0-9_]+)`)
	rustFnRegex    = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+(\w+)`)
	rustConstRegex = regexp.MustCompile(`^(pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(\w+)`)
)

func (p *RustParser) ParseFile(path string) (*ParseResult, error) {
	content, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("failed to read %s: %w", path, err)
	}
	return p.ParseSource(path, content)
}

func (p *RustParser) ParseSource(path string, content []byte) (*ParseResult, error) {
	extract := func(t *syntaxTree) *ParseResult { return extractRust(t, path) }
	return parseWithSyntax(path, content, extract, p.parseLines)
}

// parseLines is the line-based fallback for input the grammar cannot finish.
func (p *RustParser) parseLines(path string, content []byte) (*ParseResult, error) {
	result := &ParseResult{
		File:     path,
		Language: "rust",
		Imports:  []string{},
		Exports:  []string{},
		Symbols:  []Symbol{},
	}
	seenImports := make(map[string]bool)
	seenExports := make(map[string]bool)
	addImport := func(imp string) {
		imp = strings.TrimSpace(imp)
		if imp != "" && !seenImports[imp] {
			seenImports[imp] = true
			result.Imports = append(result.Imports, imp)
		}
	}
	addExport := func(name string) {
		if name != "" && !seenExports[name] {
			seenExports[name] = true
			result.Exports = append(result.Exports, name)
		}
	}
	addSymbol := func(name, symbolType, signature, doc, parent string, exported bool, line int) int {
		if name == "" {
			return -1
		}
		result.Symbols = append(result.Symbols, Symbol{
			Name:      name,
			Type:      symbolType,
			Signature: normalizeSignature(signature),
			Doc:       doc,
			Parent:    parent,
			Exported:  exported,
			Location: Location{
				File:    path,
				Line:    line,
				EndLine: line,
			},
		})
		return len(result.Symbols) - 1
	}

	type implFrame struct {
		target string
		depth  int
	}
	type openBlock struct {
		symbolIndex int
		baseDepth   int
		seenOpen    bool
	}

	depth := 0
	implStack := []implFrame{}
	inlineMods := []int{} // brace depth of each enclosing `mod x {`
	openBlocks := []openBlock{}
	lines := strings.Split(strings.ReplaceAll(string(content), "\r\n", "\n"), "\n")

	for index, rawLine := range lines {
		trimmed := strings.TrimSpace(rawLine)
		if trimmed == "" || strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "#[") || strings.HasPrefix(trimmed, "#![") {
			continue
		}
		lineNumber := index + 1

		if matches := rustUseRegex.FindStringSubmatch(rustUseStatement(lines, index)); len(matches) > 1 {
			for _, expanded := range expandRustUse(matches[1]) {
				addImport(outsideInlineMods(expanded, len(inlineMods)))
			}
		}
		if matches := rustModRegex.FindStringSubmatch(trimmed); len(matches) > 2 {
			// Only `mod x;` names another file; `mod x {` is inline.
			if strings.HasPrefix(strings.TrimSpace(trimmed[len(matches[0]):]), ";") {
				addImport("mod:" + matches[2])
			} else {
				inlineMods = append(inlineMods, depth)
			}
			if matches[1] != "" {
				addExport(matches[2])
			}
		}

		currentImpl := ""
		if len(implStack) > 0 && depth == implStack[len(implStack)-1].depth+1 {
			currentImpl = implStack[len(implStack)-1].target
		}

		newSymIdx := -1
		implHeader := ""
		if strings.HasPrefix(trimmed, "impl") || strings.HasPrefix(trimmed, "unsafe impl") {
			implHeader = stripGenerics(trimmed)
		}
		switch {
		case rustImplRegex.MatchString(implHeader):
			matches := rustImplRegex.FindStringSubmatch(implHeader)
			implStack = append(implStack, implFrame{target: matches[1], depth: depth})
		case rustStructRegex.MatchString(trimmed):
			matches := rustStructRegex.FindStringSubmatch(trimmed)
			exported := matches[1] != ""
			newSymIdx = addSymbol(matches[2], "struct", rustHeaderSignature(lines, index), leadingDocComment(lines, index, "///", "//"), "", exported, lineNumber)
			if exported {
				addExport(matches[2])
			}
		case rustEnumRegex.MatchString(trimmed):
			matches := rustEnumRegex.FindStringSubmatch(trimmed)
			exported := matches[1] != ""
			newSymIdx = addSymbol(matches[2], "enum", rustHeaderSignature(lines, index), leadingDocComment(lines, index, "///", "//"), "", exported, lineNumber)
			if exported {
				addExport(matches[2])
			}
		case rustTraitRegex.MatchString(trimmed):
			matches := rustTraitRegex.FindStringSubmatch(trimmed)
			exported := matches[1] != ""
			newSymIdx = addSymbol(matches[2], "trait", rustHeaderSignature(lines, index), leadingDocComment(lines, index, "///", "//"), "", exported, lineNumber)
			if exported {
				addExport(matches[2])
			}
		case rustTypeRegex.MatchString(trimmed):
			matches := rustTypeRegex.FindStringSubmatch(trimmed)
			exported := matches[1] != ""
			addSymbol(matches[2], "type", trimmed, leadingDocComment(lines, index, "///", "//"), currentImpl, exported, lineNumber)
			if exported && currentImpl == "" {
				addExport(matches[2])
			}
		case rustFnRegex.MatchString(trimmed):
			matches := rustFnRegex.FindStringSubmatch(trimmed)
			exported := matches[1] != ""
			kind := "function"
			if currentImpl != "" {
				kind = "method"
			}
			newSymIdx = addSymbol(matches[2], kind, rustHeaderSignature(lines, index), leadingDocComment(lines, index, "///", "//"), currentImpl, exported, lineNumber)
			if exported && currentImpl == "" {
				addExport(matches[2])
			}
		case rustConstRegex.MatchString(trimmed):
			matches := rustConstRegex.FindStringSubmatch(trimmed)
			exported := matches[1] != ""
			addSymbol(matches[2], "constant", trimmed, leadingDocComment(lines, index, "///", "//"), currentImpl, exported, lineNumber)
			if exported && currentImpl == "" {
				addExport(matches[2])
			}
		}

		baseDepth := depth
		opens, closes := countRustBraces(trimmed)
		if newSymIdx >= 0 && !strings.HasSuffix(trimmed, ";") {
			if opens > closes {
				openBlocks = append(openBlocks, openBlock{symbolIndex: newSymIdx, baseDepth: baseDepth, seenOpen: true})
			} else if opens == 0 && closes == 0 {
				openBlocks = append(openBlocks, openBlock{symbolIndex: newSymIdx, baseDepth: baseDepth, seenOpen: false})
			}
		}
		depth += opens - closes
		if depth < 0 {
			depth = 0
		}
		kept := openBlocks[:0]
		for _, block := range openBlocks {
			if !block.seenOpen && depth > block.baseDepth {
				block.seenOpen = true
			}
			if block.seenOpen && depth <= block.baseDepth {
				result.Symbols[block.symbolIndex].Location.EndLine = lineNumber
				continue
			}
			if !block.seenOpen && lineNumber-result.Symbols[block.symbolIndex].Location.Line > 8 {
				continue
			}
			kept = append(kept, block)
		}
		openBlocks = kept
		for len(implStack) > 0 && depth <= implStack[len(implStack)-1].depth && closes > 0 {
			implStack = implStack[:len(implStack)-1]
		}
		for len(inlineMods) > 0 && depth <= inlineMods[len(inlineMods)-1] && closes > 0 {
			inlineMods = inlineMods[:len(inlineMods)-1]
		}
	}
	for _, block := range openBlocks {
		if block.seenOpen {
			result.Symbols[block.symbolIndex].Location.EndLine = len(lines)
		}
	}

	result.Dependencies = append([]string(nil), result.Imports...)
	return result, nil
}

// rustUseStatement returns the line at index, joined with the following lines
// when it starts a `use` declaration that has not reached its semicolon.
func rustUseStatement(lines []string, index int) string {
	statement := strings.TrimSpace(lines[index])
	if !rustUseStart.MatchString(statement) {
		return statement
	}
	statement = strings.TrimSpace(strings.SplitN(statement, "//", 2)[0])
	for i := index + 1; i < len(lines) && i < index+200 && !strings.Contains(statement, ";"); i++ {
		statement += " " + strings.TrimSpace(strings.SplitN(lines[i], "//", 2)[0])
	}
	return statement
}

// outsideInlineMods rewrites leading `super::` segments that only climb out of
// inline modules (as in `mod tests { use super::*; }`) to `self::`.
func outsideInlineMods(imported string, nesting int) string {
	climbed := 0
	for climbed < nesting && strings.HasPrefix(imported, "super::") {
		imported = strings.TrimPrefix(imported, "super::")
		climbed++
	}
	if climbed > 0 && !strings.HasPrefix(imported, "super::") {
		return "self::" + imported
	}
	return imported
}

// expandRustUse turns `crate::a::{b, c::{d, e}}` into one path per leaf.
func expandRustUse(expr string) []string {
	expr = strings.TrimSpace(expr)
	open := strings.Index(expr, "{")
	end := strings.LastIndex(expr, "}")
	if open < 0 || end <= open {
		return []string{strings.TrimSpace(strings.SplitN(expr, " as ", 2)[0])}
	}
	prefix := strings.TrimSpace(expr[:open])
	inner := expr[open+1 : end]
	var out []string
	depth, start := 0, 0
	for index := 0; index <= len(inner); index++ {
		if index < len(inner) {
			switch inner[index] {
			case '{':
				depth++
			case '}':
				depth--
			}
			if inner[index] != ',' || depth != 0 {
				continue
			}
		}
		part := strings.TrimSpace(inner[start:index])
		start = index + 1
		switch {
		case part == "": // trailing comma
		case part == "self" || strings.HasPrefix(part, "self as "):
			if clean := strings.TrimSuffix(prefix, "::"); clean != "" {
				out = append(out, clean)
			}
		default:
			out = append(out, expandRustUse(prefix+part)...)
		}
	}
	return out
}

// stripGenerics replaces <...> groups, including nested ones, with a space so
// `impl<T: Into<String>> Wrapper<T>` reads as `impl Wrapper`.
func stripGenerics(line string) string {
	var out strings.Builder
	depth := 0
	for index := 0; index < len(line); index++ {
		switch c := line[index]; {
		case c == '<':
			depth++
		case c == '>' && depth > 0 && line[index-1] != '-':
			if depth--; depth == 0 {
				out.WriteByte(' ')
			}
		case depth == 0:
			out.WriteByte(c)
		}
	}
	return out.String()
}

// countRustBraces counts braces outside strings, char literals, and comments.
// A lifetime such as 'a is not the start of a string.
func countRustBraces(line string) (int, int) {
	opens, closes := 0, 0
	inString := false
	for index := 0; index < len(line); index++ {
		c := line[index]
		if inString {
			switch c {
			case '\\':
				index++
			case '"':
				inString = false
			}
			continue
		}
		if size, closing, ok := RustRawString(line, index); ok {
			end := strings.Index(line[index+size:], closing)
			if end < 0 {
				break
			}
			index += size + end + len(closing) - 1
			continue
		}
		switch c {
		case '"':
			inString = true
		case '\'':
			if end := RustCharEnd(line, index); end > 0 {
				index = end - 1
			}
		case '/':
			if strings.HasPrefix(line[index:], "//") {
				return opens, closes
			}
			if strings.HasPrefix(line[index:], "/*") {
				end := strings.Index(line[index+2:], "*/")
				if end < 0 {
					return opens, closes
				}
				index += end + 3
			}
		case '{':
			opens++
		case '}':
			closes++
		}
	}
	return opens, closes
}

func rustHeaderSignature(lines []string, start int) string {
	var parts []string
	for i := start; i < len(lines) && i < start+5; i++ {
		t := strings.TrimSpace(lines[i])
		if cut := strings.Index(t, "{"); cut >= 0 {
			if before := strings.TrimSpace(t[:cut]); before != "" {
				parts = append(parts, before)
			}
			break
		}
		parts = append(parts, t)
		if strings.HasSuffix(t, ";") {
			break
		}
	}
	return strings.Join(parts, " ")
}

func (p *RustParser) SupportedExtensions() []string {
	return []string{".rs"}
}

func FindRustProjectRoot(path string) (string, error) {
	cargoPath := filepath.Join(path, "Cargo.toml")
	if _, err := os.Stat(cargoPath); err == nil {
		return path, nil
	}
	parent := filepath.Dir(path)
	if parent != path {
		return FindRustProjectRoot(parent)
	}
	return "", fmt.Errorf("no Rust project root found (no Cargo.toml)")
}
