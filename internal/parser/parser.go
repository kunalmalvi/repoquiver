// Package parser extracts imports, exports, and symbols from source files.
package parser

import (
	"path/filepath"
	"strings"
)

// Parser extracts structure from one source file.
type Parser interface {
	// ParseFile reads and parses the file at path.
	ParseFile(path string) (*ParseResult, error)
	// ParseSource parses already-read content. path is used for language
	// detection and symbol locations only.
	ParseSource(path string, src []byte) (*ParseResult, error)
	SupportedExtensions() []string
}

type ParseResult struct {
	File         string
	Language     string
	Imports      []string
	Exports      []string
	Symbols      []Symbol
	Dependencies []string
	// SubImports lists names that may be modules rather than symbols, such as
	// "app.models" for `from app import models`.
	SubImports []string
	// Lexed reports that NonCode holds the positions of all comments and
	// literal text, as start and end byte offsets in pairs.
	Lexed bool
	// Degraded reports that the syntax parser gave up, possibly only because
	// the machine was busy, so the file is worth parsing again later.
	Degraded bool
	NonCode  []uint32
	// ParseError is set when the parser recovered from a syntax error and
	// the result is partial.
	ParseError string
}

type Symbol struct {
	Name      string
	Type      string
	Signature string
	Doc       string
	Parent    string
	Exported  bool
	Location  Location
}

type Location struct {
	File      string
	Line      int
	Column    int
	EndLine   int
	EndColumn int
}

// DetectLanguage maps a file extension to the parser key used by the indexer.
func DetectLanguage(filePath string) string {
	languageMap := map[string]string{
		".go":      "go",
		".js":      "js",
		".jsx":     "js",
		".ts":      "ts",
		".tsx":     "ts",
		".mjs":     "js",
		".cjs":     "js",
		".mts":     "ts",
		".cts":     "ts",
		".py":      "py",
		".pyi":     "py",
		".rs":      "rs",
		".java":    "java",
		".c":       "c",
		".h":       "c",
		".cc":      "cpp",
		".cpp":     "cpp",
		".cxx":     "cpp",
		".hpp":     "cpp",
		".hh":      "cpp",
		".cs":      "cs",
		".rb":      "rb",
		".php":     "php",
		".kt":      "kt",
		".kts":     "kt",
		".swift":   "swift",
		".proto":   "proto",
		".graphql": "graphql",
		".gql":     "graphql",
		".sql":     "sql",
	}
	return languageMap[strings.ToLower(filepath.Ext(filePath))]
}

const (
	maxSignatureRunes = 180
	maxDocRunes       = 220
)

// normalizeSignature collapses internal whitespace, trims trailing block
// openers, and bounds signature length so outlines and maps stay concise.
func normalizeSignature(raw string) string {
	fields := strings.Fields(raw)
	if len(fields) == 0 {
		return ""
	}
	sig := strings.Join(fields, " ")
	sig = strings.TrimSpace(strings.TrimSuffix(sig, "{"))
	sig = strings.TrimSpace(strings.TrimSuffix(sig, ":"))
	sig = strings.TrimSpace(strings.TrimSuffix(sig, "=>"))
	runes := []rune(sig)
	if len(runes) > maxSignatureRunes {
		return string(runes[:maxSignatureRunes-1]) + "…"
	}
	return sig
}

// cleanDocComment extracts the first concise summary line/paragraph from a
// doc comment so symbol search results stay crisp and token-efficient.
func cleanDocComment(raw string) string {
	var parts []string
	for _, line := range strings.Split(strings.ReplaceAll(raw, "\r\n", "\n"), "\n") {
		trimmed := strings.TrimSpace(line)
		trimmed = strings.TrimPrefix(trimmed, "/**")
		trimmed = strings.TrimPrefix(trimmed, "/*")
		trimmed = strings.TrimSuffix(trimmed, "*/")
		trimmed = strings.TrimPrefix(trimmed, "///")
		trimmed = strings.TrimPrefix(trimmed, "//")
		trimmed = strings.TrimPrefix(trimmed, "*")
		trimmed = strings.TrimPrefix(trimmed, "#")
		trimmed = strings.TrimSpace(trimmed)
		if trimmed == "" {
			if len(parts) > 0 {
				break
			}
			continue
		}
		if strings.HasPrefix(trimmed, "@param") || strings.HasPrefix(trimmed, "@return") || strings.HasPrefix(trimmed, "@throws") {
			break
		}
		parts = append(parts, trimmed)
		if len(parts) >= 2 {
			break
		}
	}
	doc := strings.Join(parts, " ")
	runes := []rune(doc)
	if len(runes) > maxDocRunes {
		return string(runes[:maxDocRunes-1]) + "…"
	}
	return doc
}

// leadingDocComment collects contiguous comment lines immediately preceding
// lineIndex (0-based) for line-based parsers.
func leadingDocComment(lines []string, lineIndex int, prefixes ...string) string {
	if lineIndex <= 0 {
		return ""
	}
	// Walk backward across decorators/attributes if needed.
	cursor := lineIndex - 1
	for cursor >= 0 {
		t := strings.TrimSpace(lines[cursor])
		if strings.HasPrefix(t, "@") || strings.HasPrefix(t, "#[") || strings.HasPrefix(t, "[") && strings.HasSuffix(t, "]") {
			cursor--
			continue
		}
		break
	}
	if cursor < 0 {
		return ""
	}
	last := strings.TrimSpace(lines[cursor])
	// Handle block comment ending right before the declaration (/** ... */).
	if strings.HasSuffix(last, "*/") {
		start := cursor
		for start >= 0 && !strings.Contains(lines[start], "/*") {
			if cursor-start > 25 {
				return ""
			}
			start--
		}
		if start >= 0 {
			return cleanDocComment(strings.Join(lines[start:cursor+1], "\n"))
		}
		return ""
	}
	// Collect contiguous single-line comments.
	start := cursor + 1
	for i := cursor; i >= 0 && cursor-i < 12; i-- {
		t := strings.TrimSpace(lines[i])
		matched := false
		for _, p := range prefixes {
			if strings.HasPrefix(t, p) {
				matched = true
				break
			}
		}
		if !matched {
			break
		}
		start = i
	}
	if start <= cursor {
		return cleanDocComment(strings.Join(lines[start:cursor+1], "\n"))
	}
	return ""
}

// ForLanguage returns the parser for a DetectLanguage key, or nil.
func ForLanguage(language string) Parser {
	switch language {
	case "go":
		return NewGoParser()
	case "js", "ts":
		return NewJSParser()
	case "py":
		return NewPythonParser()
	case "rs":
		return NewRustParser()
	}
	return AllGenericLanguages()[language]
}
