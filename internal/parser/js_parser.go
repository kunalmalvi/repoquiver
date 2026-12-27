package parser

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

// JSParser extracts ES module and CommonJS imports, exports, declarations, and
// class methods from JavaScript and TypeScript.
type JSParser struct{}

func NewJSParser() *JSParser {
	return &JSParser{}
}

var (
	importFromRegex  = regexp.MustCompile(`^import\s+.*?\s+from\s+['"]([^'"]+)['"]`)
	importSideEffect = regexp.MustCompile(`^import\s*['"]([^'"]+)['"]`)
	// Closing line of a multi-line import or re-export: } from "./x";
	closingFromRegex = regexp.MustCompile(`^\}\s*from\s+['"]([^'"]+)['"]`)
	requireRegex     = regexp.MustCompile(`\brequire\s*\(\s*['"]([^'"]+)['"]\s*\)`)
	dynamicImport    = regexp.MustCompile(`\bimport\s*\(\s*['"]([^'"]+)['"]\s*\)`)
	exportFromRegex  = regexp.MustCompile(`^export\s+.*?\s+from\s+['"]([^'"]+)['"]`)
	declarationRegex = regexp.MustCompile(`^(export\s+(?:default\s+)?)?(?:declare\s+)?(?:abstract\s+)?(async\s+function\*?|function\*?|class|interface|type|enum|const|let|var)\s+([A-Za-z_$][\w$]*)`)
	defaultExport    = regexp.MustCompile(`^export\s+default\s+([A-Za-z_$][\w$]*)\s*;?$`)
	namedExports     = regexp.MustCompile(`^export\s*\{([^}]*)\}`)
	commonJSExport   = regexp.MustCompile(`^(?:module\.)?exports\.([A-Za-z_$][\w$]*)\s*=`)
	methodRegex      = regexp.MustCompile(`^(?:(?:public|private|protected|static|async|readonly|override|get|set|abstract)\s+)*\*?([A-Za-z_$#][\w$]*)\s*(?:<[^>]*>)?\s*\(`)
	classArrowRegex  = regexp.MustCompile(`^(?:(?:public|private|protected|static|readonly)\s+)*([A-Za-z_$#][\w$]*)\s*(?::[^=]+)?=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*(?::\s*[^=]+)?=>`)
	arrowValueRegex  = regexp.MustCompile(`=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*(?::\s*[^=]+)?=>`)
	functionValue    = regexp.MustCompile(`=\s*(?:async\s+)?function\b`)
)

var notMethodNames = map[string]bool{
	"if": true, "for": true, "while": true, "switch": true, "catch": true, "function": true,
	"return": true, "constructor": false, "else": true, "do": true, "try": true, "with": true,
}

func (p *JSParser) ParseFile(path string) (*ParseResult, error) {
	content, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("failed to read %s: %w", path, err)
	}
	return p.ParseSource(path, content)
}

func (p *JSParser) ParseSource(path string, content []byte) (*ParseResult, error) {
	extract := func(t *syntaxTree) *ParseResult { return extractJS(t, path) }
	return parseWithSyntax(path, content, extract, p.parseLines)
}

// parseLines is the line-based fallback for input the grammar cannot finish.
func (p *JSParser) parseLines(path string, content []byte) (*ParseResult, error) {
	result := &ParseResult{
		File:     path,
		Language: detectJSType(path),
		Imports:  []string{},
		Exports:  []string{},
		Symbols:  []Symbol{},
	}
	seenImports := make(map[string]bool)
	seenExports := make(map[string]bool)
	addImport := func(imported string) {
		imported = strings.TrimSpace(imported)
		if imported != "" && !seenImports[imported] {
			seenImports[imported] = true
			result.Imports = append(result.Imports, imported)
		}
	}
	addExport := func(name string) {
		name = strings.TrimSpace(name)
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
			Location:  Location{File: path, Line: line, EndLine: line},
		})
		return len(result.Symbols) - 1
	}

	type openBlock struct {
		symbolIndex int
		baseDepth   int
		seenOpen    bool
	}
	type classFrame struct {
		name  string
		depth int
	}

	depth := 0
	classStack := []classFrame{}
	openBlocks := []openBlock{}
	inBlockComment := false
	lines := strings.Split(strings.ReplaceAll(string(content), "\r\n", "\n"), "\n")
	for index, rawLine := range lines {
		lineNumber := index + 1
		line := strings.TrimSpace(rawLine)
		if inBlockComment {
			if end := strings.Index(line, "*/"); end >= 0 {
				inBlockComment = false
				line = strings.TrimSpace(line[end+2:])
			} else {
				continue
			}
		}
		if strings.HasPrefix(line, "/*") && !strings.Contains(line, "*/") {
			inBlockComment = true
			continue
		}
		if line == "" || strings.HasPrefix(line, "//") || strings.HasPrefix(line, "*") {
			continue
		}

		for _, re := range []*regexp.Regexp{importFromRegex, importSideEffect, closingFromRegex, exportFromRegex} {
			if matches := re.FindStringSubmatch(line); len(matches) > 1 {
				addImport(matches[1])
				break
			}
		}
		for _, re := range []*regexp.Regexp{requireRegex, dynamicImport} {
			for _, matches := range re.FindAllStringSubmatch(line, -1) {
				addImport(matches[1])
			}
		}

		inClassBody := len(classStack) > 0 && depth == classStack[len(classStack)-1].depth+1
		currentClass := ""
		if inClassBody {
			currentClass = classStack[len(classStack)-1].name
		}
		newSymIdx := -1
		switch {
		case declarationRegex.MatchString(line):
			matches := declarationRegex.FindStringSubmatch(line)
			exported, keyword, name := matches[1] != "", strings.TrimSpace(matches[2]), matches[3]
			symbolType := "variable"
			switch {
			case strings.Contains(keyword, "function"):
				symbolType = "function"
			case keyword == "class":
				symbolType = "class"
			case keyword == "interface":
				symbolType = "interface"
			case keyword == "type" || keyword == "enum":
				symbolType = "type"
			case arrowValueRegex.MatchString(line) || functionValue.MatchString(line):
				symbolType = "function"
			case keyword == "const" && depth > 0:
				// Local constants inside functions are noise for navigation.
				symbolType = ""
			}
			if symbolType != "" && (depth == 0 || exported || symbolType != "variable") {
				doc := leadingDocComment(lines, index, "//")
				newSymIdx = addSymbol(name, symbolType, jsHeaderSignature(lines, index), doc, "", exported, lineNumber)
			}
			if exported {
				addExport(name)
			}
			if keyword == "class" {
				classStack = append(classStack, classFrame{name: name, depth: depth})
			}
		case inClassBody && classArrowRegex.MatchString(line):
			name := classArrowRegex.FindStringSubmatch(line)[1]
			doc := leadingDocComment(lines, index, "//")
			newSymIdx = addSymbol(name, "method", jsHeaderSignature(lines, index), doc, currentClass, !strings.HasPrefix(line, "private "), lineNumber)
		case inClassBody && methodRegex.MatchString(line):
			name := methodRegex.FindStringSubmatch(line)[1]
			// A trailing semicolon means a field or call, except for
			// abstract and overload signatures.
			declaration := !strings.HasSuffix(line, ";") || strings.HasPrefix(line, "abstract ")
			if !notMethodNames[name] && declaration {
				doc := leadingDocComment(lines, index, "//")
				newSymIdx = addSymbol(name, "method", jsHeaderSignature(lines, index), doc, currentClass, !strings.HasPrefix(line, "private "), lineNumber)
			}
		}

		if matches := defaultExport.FindStringSubmatch(line); len(matches) > 1 {
			addExport(matches[1])
		}
		if matches := namedExports.FindStringSubmatch(line); len(matches) > 1 {
			for _, part := range strings.Split(matches[1], ",") {
				fields := strings.Fields(part)
				if len(fields) == 0 {
					continue
				}
				addExport(fields[len(fields)-1])
			}
		}
		if matches := commonJSExport.FindStringSubmatch(line); len(matches) > 1 {
			addExport(matches[1])
			addSymbol(matches[1], "export", line, leadingDocComment(lines, index, "//"), "", true, lineNumber)
		}

		baseDepth := depth
		opens, closes := countBraces(line)
		if newSymIdx >= 0 {
			if opens > closes {
				openBlocks = append(openBlocks, openBlock{symbolIndex: newSymIdx, baseDepth: baseDepth, seenOpen: true})
			} else if opens == 0 && closes == 0 && !strings.HasSuffix(line, ";") {
				// Multi-line signature whose opening brace is on a following line.
				openBlocks = append(openBlocks, openBlock{symbolIndex: newSymIdx, baseDepth: baseDepth, seenOpen: false})
			}
		}
		depth += opens - closes
		if depth < 0 {
			depth = 0
		}
		// Update pending open blocks and close those whose brace depth returned.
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
				// Single-expression arrow function or type alias without braces.
				result.Symbols[block.symbolIndex].Location.EndLine = result.Symbols[block.symbolIndex].Location.Line
				continue
			}
			kept = append(kept, block)
		}
		openBlocks = kept
		for len(classStack) > 0 && depth <= classStack[len(classStack)-1].depth && closes > 0 {
			classStack = classStack[:len(classStack)-1]
		}
	}
	for _, block := range openBlocks {
		if block.seenOpen {
			result.Symbols[block.symbolIndex].Location.EndLine = len(lines)
		}
	}

	// Mark symbols that were exported later via `export { name }` or `export default name`.
	for index := range result.Symbols {
		if seenExports[result.Symbols[index].Name] && result.Symbols[index].Parent == "" {
			result.Symbols[index].Exported = true
		}
	}

	result.Dependencies = append([]string(nil), result.Imports...)
	return result, nil
}

// jsHeaderSignature collects up to 4 lines until `{` or `=>` so multi-line
// TypeScript function signatures stay readable.
func jsHeaderSignature(lines []string, start int) string {
	var parts []string
	for i := start; i < len(lines) && i < start+4; i++ {
		t := strings.TrimSpace(lines[i])
		if cut := strings.Index(t, "{"); cut >= 0 {
			if before := strings.TrimSpace(t[:cut]); before != "" {
				parts = append(parts, before)
			}
			break
		}
		parts = append(parts, t)
		if strings.Contains(t, "=>") || strings.HasSuffix(t, ";") {
			break
		}
	}
	return strings.Join(parts, " ")
}

// countBraces counts braces outside string literals, regex literals, and
// comments.
func countBraces(line string) (int, int) {
	opens, closes := 0, 0
	var quote byte
	for index := 0; index < len(line); index++ {
		char := line[index]
		if quote != 0 {
			if char == '\\' {
				index++
				continue
			}
			if char == quote {
				quote = 0
			}
			continue
		}
		switch char {
		case '"', '\'', '`':
			quote = char
		case '/':
			if index+1 < len(line) && line[index+1] == '/' {
				return opens, closes
			}
			if index+1 < len(line) && line[index+1] == '*' {
				end := strings.Index(line[index+2:], "*/")
				if end < 0 {
					return opens, closes
				}
				index += end + 3
			} else if end := RegexLiteralEnd(line, index); end > 0 {
				index = end - 1
			}
		case '{':
			opens++
		case '}':
			closes++
		}
	}
	return opens, closes
}

func (p *JSParser) SupportedExtensions() []string {
	return []string{".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts"}
}

func detectJSType(path string) string {
	switch filepath.Ext(path) {
	case ".ts", ".tsx", ".mts", ".cts":
		return "ts"
	default:
		return "js"
	}
}

func FindPackageJSON(root string) (string, error) {
	path := filepath.Join(root, "package.json")
	if _, err := os.Stat(path); err == nil {
		return path, nil
	}
	return "", fmt.Errorf("no package.json found in %s", root)
}
