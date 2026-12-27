package parser

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

// GenericParser extracts imports, exports, signatures, docs, parent scopes,
// and block end lines for widely used backend, systems, mobile, and schema
// languages beyond Go/JS/TS/Python/Rust: Java, C, C++, C#, Ruby, PHP, Kotlin,
// Swift, Protobuf, GraphQL, and SQL.
type GenericParser struct {
	language   string
	extensions []string
}

func NewGenericParser(language string, extensions []string) *GenericParser {
	return &GenericParser{
		language:   language,
		extensions: append([]string(nil), extensions...),
	}
}

func (p *GenericParser) SupportedExtensions() []string {
	return append([]string(nil), p.extensions...)
}

func (p *GenericParser) ParseFile(filePath string) (*ParseResult, error) {
	content, err := os.ReadFile(filePath)
	if err != nil {
		return nil, fmt.Errorf("failed to read %s: %w", filePath, err)
	}
	return p.ParseSource(filePath, content)
}

var (
	// Java / C# / Kotlin / Swift / PHP / C++ type declarations
	braceTypeRegex = regexp.MustCompile(`^(?:(?:public|private|protected|internal|open|final|abstract|sealed|static|data|enum|value|partial|unsafe|export|fileprivate|actor)\s+)*(class|interface|struct|enum|record|protocol|trait|actor|namespace)\s+([A-Za-z_]\w*)`)
	// Java / C# / C / C++ method/function declarations. Group 1 is a C++
	// qualifier ("Widget::"), group 2 the name. A ";" before any "{" means a
	// prototype or a call.
	cStyleMethodRegex = regexp.MustCompile(`^(?:(?:public|private|protected|internal|static|final|abstract|virtual|override|async|synchronized|inline|extern|constexpr|explicit|friend|sealed|unsafe|partial|readonly|default|native)\s+)*(?:[\w:<>\[\],?*&]+[\s*&]+)+((?:[A-Za-z_]\w*(?:<[^<>]*>)?::)*)([A-Za-z_~]\w*)\s*\([^;{]*(?:\{.*)?$`)
	// C++ out-of-class constructors and destructors have no return type.
	cppCtorRegex = regexp.MustCompile(`^(?:(?:inline|constexpr|explicit)\s+)*((?:[A-Za-z_]\w*(?:<[^<>]*>)?::)+)(~?[A-Za-z_]\w*)\s*\([^;{]*(?:\{.*)?$`)
	// Leading Java / Kotlin / Swift annotations on the declaration line.
	// An export macro or attribute between "class" and the name of a definition.
	cppTypeMacroRegex   = regexp.MustCompile(`^((?:template\s*<.*>\s*)?(?:class|struct)\s+)(?:[A-Z][A-Z0-9_]{2,}|__declspec\([^)]*\)|alignas\([^)]*\))\s+([A-Za-z_]\w*\s*(?:final\s*)?(?:$|\{|:[^:]|:$))`)
	annotationRegex     = regexp.MustCompile(`^(?:@[\w.:]+(?:\((?:[^()]|\([^()]*\))*\))?\s+)+`)
	kotlinObjectRegex   = regexp.MustCompile(`^(?:(?:public|private|protected|internal|data|companion)\s+)*(object)\s+([A-Za-z_]\w*)`)
	swiftExtensionRegex = regexp.MustCompile(`^(?:(?:public|private|internal|fileprivate|open)\s+)?(extension)\s+([A-Za-z_][\w.]*)`)
	// Kotlin fun / Swift func / PHP function
	keywordFuncRegex = regexp.MustCompile(`^(?:(?:public|private|protected|internal|open|final|abstract|override|static|suspend|inline|infix|operator|tailrec|mutating|nonmutating|async|fileprivate|class)\s+)*(?:fun|func|function)\s+(?:<[^>]+>\s*)?(?:[A-Za-z_][\w<>?]*\.)?([A-Za-z_]\w*)\s*[(<]`)
	// Ruby class/module/def
	rubyTypeRegex = regexp.MustCompile(`^(class|module)\s+([A-Za-z_][\w:]*)`)
	rubyDefRegex  = regexp.MustCompile(`^def\s+(?:self\.)?([A-Za-z_]\w*[?!=]?)`)
	rubyReqRegex  = regexp.MustCompile(`^require(?:_relative)?\s+['"]([^'"]+)['"]`)
	// Imports
	javaImportRegex = regexp.MustCompile(`^import\s+(?:static\s+)?([A-Za-z_][\w.*]*)\s*;?`)
	csUsingRegex    = regexp.MustCompile(`^using\s+(?:static\s+)?([A-Za-z_][\w.]*)\s*;`)
	cIncludeRegex   = regexp.MustCompile(`^#\s*include\s*[<"]([^>"]+)[>"]`)
	phpUseRegex     = regexp.MustCompile(`^use\s+([A-Za-z_\\][\w\\]*)(?:\s+as\s+\w+)?\s*;`)
	phpReqRegex     = regexp.MustCompile(`^(?:require|include)(?:_once)?\s*\(?\s*['"]([^'"]+)['"]`)
	// Protobuf / GraphQL / SQL
	protoImportRegex = regexp.MustCompile(`^import\s+(?:public\s+)?["']([^"']+)["']\s*;`)
	protoTypeRegex   = regexp.MustCompile(`^(message|service|enum)\s+([A-Za-z_]\w*)`)
	protoRPCRegex    = regexp.MustCompile(`^rpc\s+([A-Za-z_]\w*)\s*\(`)
	gqlTypeRegex     = regexp.MustCompile(`^(?:extend\s+)?(type|interface|input|enum|union|scalar)\s+([A-Za-z_]\w*)`)
	sqlDeclRegex     = regexp.MustCompile(`(?i)^CREATE\s+(?:OR\s+REPLACE\s+)?(?:TEMP(?:ORARY)?\s+)?(?:MATERIALIZED\s+)?(TABLE|VIEW|FUNCTION|PROCEDURE|INDEX|TYPE|TRIGGER)\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:[A-Za-z_][\w]*\.)?["'\x60]?([A-Za-z_][\w]*)["'\x60]?`)
)

var genericControlKeywords = map[string]bool{
	"if": true, "for": true, "while": true, "switch": true, "catch": true,
	"return": true, "sizeof": true, "typeof": true, "else": true, "do": true,
	"try": true, "throw": true, "new": true, "delete": true, "using": true,
	"lock": true, "fixed": true, "synchronized": true, "guard": true, "when": true,
}

func (p *GenericParser) ParseSource(filePath string, content []byte) (*ParseResult, error) {
	lang := p.language
	if lang == "" {
		lang = DetectLanguage(filePath)
	}
	switch lang {
	case "rb":
		return parseRuby(filePath, content), nil
	case "sql":
		return parseSQL(filePath, content), nil
	default:
		return parseBraceLanguage(filePath, lang, content), nil
	}
}

func parseBraceLanguage(filePath, lang string, content []byte) *ParseResult {
	result := &ParseResult{
		File:     filePath,
		Language: lang,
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
	addSymbol := func(name, kind, sig, doc, parent string, exported bool, line int) int {
		if name == "" {
			return -1
		}
		result.Symbols = append(result.Symbols, Symbol{
			Name:      name,
			Type:      kind,
			Signature: normalizeSignature(sig),
			Doc:       doc,
			Parent:    parent,
			Exported:  exported,
			Location:  Location{File: filePath, Line: line, EndLine: line},
		})
		return len(result.Symbols) - 1
	}

	type typeFrame struct {
		name  string
		depth int
	}
	type openBlock struct {
		symbolIndex int
		baseDepth   int
		seenOpen    bool
	}

	depth := 0
	typeStack := []typeFrame{}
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
		if lang == "graphql" && strings.HasPrefix(line, "#") {
			continue
		}

		// Imports by language
		switch lang {
		case "java", "kt", "swift":
			if m := javaImportRegex.FindStringSubmatch(line); len(m) > 1 {
				addImport(m[1])
			}
		case "cs":
			if m := csUsingRegex.FindStringSubmatch(line); len(m) > 1 {
				addImport(m[1])
			}
		case "c", "cpp":
			if m := cIncludeRegex.FindStringSubmatch(line); len(m) > 1 {
				addImport(m[1])
			}
		case "php":
			if m := phpUseRegex.FindStringSubmatch(line); len(m) > 1 {
				addImport(m[1])
			}
			if m := phpReqRegex.FindStringSubmatch(line); len(m) > 1 {
				addImport(m[1])
			}
		case "proto":
			if m := protoImportRegex.FindStringSubmatch(line); len(m) > 1 {
				addImport(m[1])
			}
		}

		// Match the declaration behind any annotations.
		declaration := line
		if m := cppTypeMacroRegex.FindStringSubmatch(line); lang == "cpp" && m != nil && !strings.HasPrefix(m[2], "final") {
			declaration = m[1] + line[len(m[0])-len(m[2]):]
		}
		if lang == "java" || lang == "kt" || lang == "swift" {
			if m := annotationRegex.FindString(line); m != "" && !strings.HasPrefix(line, "@interface") {
				declaration = line[len(m):]
			}
		}

		currentType := ""
		if len(typeStack) > 0 && depth >= typeStack[len(typeStack)-1].depth+1 {
			currentType = typeStack[len(typeStack)-1].name
		}
		newSymIdx := -1
		doc := leadingDocComment(lines, index, "///", "//", "#")

		switch lang {
		case "proto":
			if m := protoTypeRegex.FindStringSubmatch(line); len(m) > 2 {
				newSymIdx = addSymbol(m[2], m[1], line, doc, currentType, true, lineNumber)
				addExport(m[2])
				typeStack = append(typeStack, typeFrame{name: m[2], depth: depth})
			} else if m := protoRPCRegex.FindStringSubmatch(line); len(m) > 1 {
				newSymIdx = addSymbol(m[1], "rpc", line, doc, currentType, true, lineNumber)
			}
		case "graphql":
			if m := gqlTypeRegex.FindStringSubmatch(line); len(m) > 2 {
				newSymIdx = addSymbol(m[2], m[1], line, doc, "", true, lineNumber)
				addExport(m[2])
				typeStack = append(typeStack, typeFrame{name: m[2], depth: depth})
			}
		default:
			isPublic := !strings.HasPrefix(declaration, "private ") && !strings.HasPrefix(declaration, "fileprivate ")
			if lang == "java" || lang == "cs" || lang == "php" {
				isPublic = strings.Contains(" "+declaration+" ", " public ")
			}
			if m := typeDeclaration(lang, declaration); len(m) > 2 {
				kind, name := m[1], m[2]
				if kind != "namespace" {
					newSymIdx = addSymbol(name, kind, headerUntilBrace(lines, index), doc, currentType, isPublic, lineNumber)
					// An extension adds to a type declared elsewhere.
					if isPublic && currentType == "" && kind != "extension" {
						addExport(name)
					}
					typeStack = append(typeStack, typeFrame{name: name, depth: depth})
				}
			} else if (lang == "kt" || lang == "swift" || lang == "php") && keywordFuncRegex.MatchString(declaration) {
				name := keywordFuncRegex.FindStringSubmatch(declaration)[1]
				if !genericControlKeywords[name] {
					kind := "function"
					if currentType != "" {
						kind = "method"
					}
					newSymIdx = addSymbol(name, kind, headerUntilBrace(lines, index), doc, currentType, isPublic, lineNumber)
					if isPublic && currentType == "" {
						addExport(name)
					}
				}
			} else if (lang == "java" || lang == "cs" || lang == "c" || lang == "cpp") &&
				(depth == 0 || (len(typeStack) > 0 && depth == typeStack[len(typeStack)-1].depth+1)) &&
				!strings.HasPrefix(declaration, "#") {
				qualifier, name := cStyleDeclaration(lang, declaration)
				if name != "" && !genericControlKeywords[name] {
					parent := currentType
					if qualifier != "" {
						parent = qualifier
					}
					kind := "function"
					if parent != "" {
						kind = "method"
					}
					if lang == "c" || lang == "cpp" {
						isPublic = !strings.HasPrefix(declaration, "static ")
					}
					newSymIdx = addSymbol(name, kind, headerUntilBrace(lines, index), doc, parent, isPublic, lineNumber)
					if isPublic && parent == "" {
						addExport(name)
					}
				}
			}
		}

		baseDepth := depth
		opens, closes := countBraces(line)
		if newSymIdx >= 0 && !strings.HasSuffix(line, ";") {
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
		for len(typeStack) > 0 && depth <= typeStack[len(typeStack)-1].depth && closes > 0 {
			typeStack = typeStack[:len(typeStack)-1]
		}
	}
	for _, block := range openBlocks {
		if block.seenOpen {
			result.Symbols[block.symbolIndex].Location.EndLine = len(lines)
		}
	}

	result.Dependencies = append([]string(nil), result.Imports...)
	return result
}

// typeDeclaration returns the kind and name of a type declared on line.
func typeDeclaration(lang, line string) []string {
	switch lang {
	case "kt":
		if m := kotlinObjectRegex.FindStringSubmatch(line); m != nil {
			return m
		}
	case "swift":
		if m := swiftExtensionRegex.FindStringSubmatch(line); m != nil {
			return m
		}
	}
	m := braceTypeRegex.FindStringSubmatch(line)
	if m == nil || (lang != "c" && lang != "cpp") {
		return m
	}
	// In C, "struct node *make_node(..." and "struct node head;" use a type;
	// only these continuations declare one.
	rest := strings.TrimSpace(line[len(m[0]):])
	if rest == "" || rest == "final" || strings.HasPrefix(rest, "final ") {
		return m
	}
	for _, prefix := range []string{"{", ":", ";", "<", "//", "/*"} {
		if strings.HasPrefix(rest, prefix) {
			return m
		}
	}
	return nil
}

// cStyleDeclaration returns the name of a function defined on line and, for a
// C++ out-of-class definition, the class that qualifies it.
func cStyleDeclaration(lang, line string) (string, string) {
	paren := strings.Index(line, "(")
	// "=" before the parameters is an initializer or assignment.
	if paren < 0 || strings.Contains(line[:paren], "=") {
		return "", ""
	}
	m := cStyleMethodRegex.FindStringSubmatch(line)
	constructor := false
	if m == nil && lang == "cpp" {
		m = cppCtorRegex.FindStringSubmatch(line)
		constructor = m != nil
	}
	if m == nil {
		return "", ""
	}
	qualifier := ""
	if parts := strings.Split(strings.TrimSuffix(m[1], "::"), "::"); m[1] != "" {
		qualifier = strings.SplitN(parts[len(parts)-1], "<", 2)[0]
	}
	if constructor && qualifier != strings.TrimPrefix(m[2], "~") {
		return "", ""
	}
	return qualifier, m[2]
}

func parseRuby(filePath string, content []byte) *ParseResult {
	result := &ParseResult{
		File:     filePath,
		Language: "rb",
		Imports:  []string{},
		Exports:  []string{},
		Symbols:  []Symbol{},
	}
	type frame struct {
		kind        string
		name        string
		indent      int
		symbolIndex int
	}
	var stack []frame
	lines := strings.Split(strings.ReplaceAll(string(content), "\r\n", "\n"), "\n")
	for index, rawLine := range lines {
		lineNumber := index + 1
		trimmed := strings.TrimSpace(rawLine)
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			continue
		}
		if m := rubyReqRegex.FindStringSubmatch(trimmed); len(m) > 1 {
			result.Imports = append(result.Imports, m[1])
			continue
		}
		indent := pythonIndent(rawLine)
		if trimmed == "end" && len(stack) > 0 {
			for i := len(stack) - 1; i >= 0; i-- {
				if stack[i].indent == indent {
					popped := stack[i]
					if popped.symbolIndex >= 0 {
						result.Symbols[popped.symbolIndex].Location.EndLine = lineNumber
					}
					stack = stack[:i]
					break
				}
			}
			continue
		}
		currentClass := ""
		for i := len(stack) - 1; i >= 0; i-- {
			if stack[i].kind == "class" || stack[i].kind == "module" {
				currentClass = stack[i].name
				break
			}
		}
		if m := rubyTypeRegex.FindStringSubmatch(trimmed); len(m) > 2 {
			doc := leadingDocComment(lines, index, "#")
			result.Symbols = append(result.Symbols, Symbol{
				Name:      m[2],
				Type:      m[1],
				Signature: normalizeSignature(trimmed),
				Doc:       doc,
				Parent:    currentClass,
				Exported:  true,
				Location:  Location{File: filePath, Line: lineNumber, EndLine: lineNumber},
			})
			result.Exports = append(result.Exports, m[2])
			stack = append(stack, frame{kind: m[1], name: m[2], indent: indent, symbolIndex: len(result.Symbols) - 1})
		} else if m := rubyDefRegex.FindStringSubmatch(trimmed); len(m) > 1 {
			doc := leadingDocComment(lines, index, "#")
			kind := "function"
			if currentClass != "" {
				kind = "method"
			}
			result.Symbols = append(result.Symbols, Symbol{
				Name:      m[1],
				Type:      kind,
				Signature: normalizeSignature(trimmed),
				Doc:       doc,
				Parent:    currentClass,
				Exported:  !strings.HasPrefix(m[1], "_"),
				Location:  Location{File: filePath, Line: lineNumber, EndLine: lineNumber},
			})
			if currentClass == "" {
				result.Exports = append(result.Exports, m[1])
			}
			stack = append(stack, frame{kind: kind, name: m[1], indent: indent, symbolIndex: len(result.Symbols) - 1})
		}
	}
	result.Dependencies = append([]string(nil), result.Imports...)
	return result
}

func parseSQL(filePath string, content []byte) *ParseResult {
	result := &ParseResult{
		File:     filePath,
		Language: "sql",
		Imports:  []string{},
		Exports:  []string{},
		Symbols:  []Symbol{},
	}
	lines := strings.Split(strings.ReplaceAll(string(content), "\r\n", "\n"), "\n")
	for index, rawLine := range lines {
		trimmed := strings.TrimSpace(rawLine)
		if trimmed == "" || strings.HasPrefix(trimmed, "--") {
			continue
		}
		if m := sqlDeclRegex.FindStringSubmatch(trimmed); len(m) > 2 {
			kind := strings.ToLower(m[1])
			name := m[2]
			endLine := index + 1
			for j := index; j < len(lines) && j < index+80; j++ {
				endLine = j + 1
				if strings.Contains(lines[j], ";") {
					break
				}
			}
			result.Symbols = append(result.Symbols, Symbol{
				Name:      name,
				Type:      kind,
				Signature: normalizeSignature(trimmed),
				Doc:       leadingDocComment(lines, index, "--"),
				Exported:  true,
				Location:  Location{File: filePath, Line: index + 1, EndLine: endLine},
			})
			result.Exports = append(result.Exports, name)
		}
	}
	return result
}

func headerUntilBrace(lines []string, start int) string {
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
		if strings.HasSuffix(t, ";") {
			break
		}
	}
	return strings.Join(parts, " ")
}

// AllGenericLanguages returns the extra language parsers beyond Go/JS/TS/Python/Rust.
func AllGenericLanguages() map[string]Parser {
	return map[string]Parser{
		"java":    NewGenericParser("java", []string{".java"}),
		"c":       NewGenericParser("c", []string{".c", ".h"}),
		"cpp":     NewGenericParser("cpp", []string{".cc", ".cpp", ".cxx", ".hpp", ".hh"}),
		"cs":      NewGenericParser("cs", []string{".cs"}),
		"rb":      NewGenericParser("rb", []string{".rb"}),
		"php":     NewGenericParser("php", []string{".php"}),
		"kt":      NewGenericParser("kt", []string{".kt", ".kts"}),
		"swift":   NewGenericParser("swift", []string{".swift"}),
		"proto":   NewGenericParser("proto", []string{".proto"}),
		"graphql": NewGenericParser("graphql", []string{".graphql", ".gql"}),
		"sql":     NewGenericParser("sql", []string{".sql"}),
	}
}

// ExtensionLanguage maps a file path's extension to its canonical language key.
func ExtensionLanguage(filePath string) string {
	return DetectLanguage(filepath.Base(filePath))
}
