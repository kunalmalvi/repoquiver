package parser

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

type PythonParser struct{}

func NewPythonParser() *PythonParser {
	return &PythonParser{}
}

type pythonBlock struct {
	kind        string
	name        string
	indent      int
	symbolIndex int
}

func (p *PythonParser) ParseFile(path string) (*ParseResult, error) {
	content, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("failed to read %s: %w", path, err)
	}
	return p.ParseSource(path, content)
}

func (p *PythonParser) ParseSource(path string, content []byte) (*ParseResult, error) {
	result := &ParseResult{
		File:     path,
		Language: "python",
		Imports:  []string{},
		Exports:  []string{},
		Symbols:  []Symbol{},
	}

	seenImports := make(map[string]bool)
	seenExports := make(map[string]bool)
	blocks := make([]pythonBlock, 0)
	lines := strings.Split(strings.ReplaceAll(string(content), "\r\n", "\n"), "\n")

	addImport := func(imported string) {
		imported = strings.TrimSpace(strings.Trim(imported, "()"))
		if imported != "" && !seenImports[imported] {
			seenImports[imported] = true
			result.Imports = append(result.Imports, imported)
		}
	}
	addExport := func(name string) {
		if name == "" || strings.HasPrefix(name, "_") || seenExports[name] {
			return
		}
		seenExports[name] = true
		result.Exports = append(result.Exports, name)
	}
	addSymbol := func(name, symbolType, signature, doc, parent string, exported bool, lineNumber int) int {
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
				Line:    lineNumber,
				EndLine: lineNumber,
			},
		})
		return len(result.Symbols) - 1
	}

	lastCodeLine := 0
	inParenImport := false
	parenImportModule := ""

	for index, rawLine := range lines {
		trimmed := strings.TrimSpace(rawLine)
		lineNumber := index + 1
		if inParenImport {
			clean := trimmed
			if cut := strings.Index(clean, "#"); cut >= 0 {
				clean = strings.TrimSpace(clean[:cut])
			}
			closing := strings.Contains(clean, ")")
			clean = strings.TrimSuffix(strings.TrimSpace(strings.TrimSuffix(clean, ")")), ",")
			if parenImportModule != "" && strings.Trim(parenImportModule, ".") == "" {
				for _, part := range strings.Split(clean, ",") {
					name := strings.TrimSpace(strings.SplitN(part, " as ", 2)[0])
					if name != "" && name != "*" {
						addImport(parenImportModule + name)
					}
				}
			}
			if closing {
				inParenImport = false
				parenImportModule = ""
			}
			continue
		}
		if trimmed == "" || strings.HasPrefix(trimmed, "#") || strings.HasPrefix(trimmed, "@") {
			continue
		}

		indent := pythonIndent(rawLine)
		for len(blocks) > 0 && indent <= blocks[len(blocks)-1].indent {
			popped := blocks[len(blocks)-1]
			blocks = blocks[:len(blocks)-1]
			if popped.symbolIndex >= 0 && lastCodeLine >= result.Symbols[popped.symbolIndex].Location.Line {
				result.Symbols[popped.symbolIndex].Location.EndLine = lastCodeLine
			}
		}
		lastCodeLine = lineNumber

		moduleLevel := len(blocks) == 0
		currentClass := ""
		for i := len(blocks) - 1; i >= 0; i-- {
			if blocks[i].kind == "class" {
				currentClass = blocks[i].name
				break
			}
		}

		if strings.HasPrefix(trimmed, "import ") {
			for _, imported := range strings.Split(strings.TrimPrefix(trimmed, "import "), ",") {
				imported = strings.TrimSpace(strings.SplitN(imported, " as ", 2)[0])
				addImport(imported)
			}
		}
		if strings.HasPrefix(trimmed, "from ") {
			parts := strings.SplitN(trimmed, " import ", 2)
			if len(parts) == 2 {
				module := strings.TrimSpace(strings.TrimPrefix(parts[0], "from "))
				addImport(module)
				rhs := strings.TrimSpace(parts[1])
				if strings.HasPrefix(rhs, "(") && !strings.Contains(rhs, ")") {
					inParenImport = true
					parenImportModule = module
					rhs = strings.TrimPrefix(rhs, "(")
				}
				rhs = strings.Trim(rhs, "()")
				if module != "" && strings.Trim(module, ".") == "" {
					for _, imported := range strings.Split(rhs, ",") {
						name := strings.TrimSpace(strings.SplitN(imported, " as ", 2)[0])
						if name != "" && name != "*" {
							addImport(module + name)
						}
					}
				}
			}
		}

		switch {
		case strings.HasPrefix(trimmed, "class "):
			name := strings.TrimPrefix(trimmed, "class ")
			if cut := strings.IndexAny(name, "(: "); cut >= 0 {
				name = name[:cut]
			}
			name = strings.TrimSpace(name)
			exported := moduleLevel && !strings.HasPrefix(name, "_")
			sig, headerEnd := pythonHeaderSignature(lines, index)
			doc := pythonDocstring(lines, headerEnd+1)
			symIdx := addSymbol(name, "class", sig, doc, currentClass, exported, lineNumber)
			if exported {
				addExport(name)
			}
			blocks = append(blocks, pythonBlock{kind: "class", name: name, indent: indent, symbolIndex: symIdx})
		case strings.HasPrefix(trimmed, "def ") || strings.HasPrefix(trimmed, "async def "):
			isAsync := strings.HasPrefix(trimmed, "async def ")
			name := strings.TrimPrefix(trimmed, "def ")
			if isAsync {
				name = strings.TrimPrefix(trimmed, "async def ")
			}
			if cut := strings.Index(name, "("); cut >= 0 {
				name = name[:cut]
			}
			name = strings.TrimSpace(name)
			symbolType := "function"
			if currentClass != "" {
				symbolType = "method"
			}
			if isAsync {
				symbolType = "async_" + symbolType
			}
			exported := !strings.HasPrefix(name, "_")
			sig, headerEnd := pythonHeaderSignature(lines, index)
			doc := pythonDocstring(lines, headerEnd+1)
			symIdx := addSymbol(name, symbolType, sig, doc, currentClass, exported, lineNumber)
			if moduleLevel && exported {
				addExport(name)
			}
			blocks = append(blocks, pythonBlock{kind: "function", name: name, indent: indent, symbolIndex: symIdx})
		default:
			if moduleLevel && strings.Contains(trimmed, "=") && !strings.HasPrefix(trimmed, "if ") {
				lhs := strings.TrimSpace(strings.SplitN(trimmed, "=", 2)[0])
				if colon := strings.Index(lhs, ":"); colon >= 0 {
					lhs = strings.TrimSpace(lhs[:colon])
				}
				if isPythonConstant(lhs) {
					addExport(lhs)
					addSymbol(lhs, "constant", trimmed, leadingDocComment(lines, index, "#"), "", true, lineNumber)
				}
			}
		}
	}

	for _, block := range blocks {
		if block.symbolIndex >= 0 && lastCodeLine >= result.Symbols[block.symbolIndex].Location.Line {
			result.Symbols[block.symbolIndex].Location.EndLine = lastCodeLine
		}
	}

	result.Dependencies = append([]string(nil), result.Imports...)
	return result, nil
}

func pythonIndent(raw string) int {
	indent := 0
	for _, r := range raw {
		switch r {
		case ' ':
			indent++
		case '\t':
			indent += 4
		default:
			return indent
		}
	}
	return indent
}

func pythonHeaderSignature(lines []string, start int) (string, int) {
	var parts []string
	end := start
	for i := start; i < len(lines) && i < start+6; i++ {
		t := strings.TrimSpace(lines[i])
		if cut := strings.Index(t, "#"); cut >= 0 {
			t = strings.TrimSpace(t[:cut])
		}
		parts = append(parts, t)
		end = i
		if strings.HasSuffix(t, ":") {
			break
		}
	}
	return strings.Join(parts, " "), end
}

func pythonDocstring(lines []string, start int) string {
	for i := start; i < len(lines) && i < start+3; i++ {
		t := strings.TrimSpace(lines[i])
		if t == "" {
			continue
		}
		quote := ""
		if strings.HasPrefix(t, `"""`) {
			quote = `"""`
		} else if strings.HasPrefix(t, `'''`) {
			quote = `'''`
		} else {
			return ""
		}
		rest := strings.TrimPrefix(t, quote)
		if end := strings.Index(rest, quote); end >= 0 {
			return cleanDocComment(rest[:end])
		}
		var docLines []string
		if rest != "" {
			docLines = append(docLines, rest)
		}
		for j := i + 1; j < len(lines) && j < i+12; j++ {
			line := strings.TrimSpace(lines[j])
			if end := strings.Index(line, quote); end >= 0 {
				if before := strings.TrimSpace(line[:end]); before != "" {
					docLines = append(docLines, before)
				}
				break
			}
			docLines = append(docLines, line)
		}
		return cleanDocComment(strings.Join(docLines, "\n"))
	}
	return ""
}

func (p *PythonParser) SupportedExtensions() []string {
	return []string{".py"}
}

func isPythonConstant(name string) bool {
	if name == "" || strings.HasPrefix(name, "_") {
		return false
	}
	for _, r := range name {
		if (r < 'A' || r > 'Z') && (r < '0' || r > '9') && r != '_' {
			return false
		}
	}
	return true
}

func FindPythonProjectRoot(path string) (string, error) {
	for _, name := range []string{"pyproject.toml", "setup.py", "requirements.txt", "Pipfile"} {
		fullPath := filepath.Join(path, name)
		if _, err := os.Stat(fullPath); err == nil {
			return path, nil
		}
	}
	parent := filepath.Dir(path)
	if parent != path {
		return FindPythonProjectRoot(parent)
	}
	return "", fmt.Errorf("no Python project root found")
}
