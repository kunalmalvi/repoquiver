package smartsearch

import (
	"fmt"
	"strings"

	"github.com/kunalmalvi/repoquiver/internal/parser"
)

type FileSummary struct {
	FilePath     string   `json:"file_path"`
	Language     string   `json:"language"`
	Purpose      string   `json:"purpose"`
	MainFeatures []string `json:"main_features"`
	Concepts     []string `json:"concepts"`
	Dependencies []string `json:"dependencies"`
	Exports      []string `json:"exports"`
	Complexity   string   `json:"complexity"` // "simple", "moderate", "complex"
	LineCount    int      `json:"line_count"`
}

type Summarizer struct {
	semantic *SemanticSearch
}

func NewSummarizer() *Summarizer {
	return &Summarizer{
		semantic: NewSemanticSearch(),
	}
}

func (s *Summarizer) SummarizeFile(filePath, content string, imports, exports []string) *FileSummary {
	lines := strings.Split(content, "\n")
	lineCount := len(lines)

	summary := &FileSummary{
		FilePath:     filePath,
		LineCount:    lineCount,
		Dependencies: imports,
		Exports:      exports,
	}

	// Detect language from file path
	summary.Language = detectLanguageFromPath(filePath)

	// Detect concepts
	evidence := s.semantic.detect(filePath, content)
	for _, item := range evidence {
		summary.Concepts = append(summary.Concepts, item.name)
	}

	symbols := parseSymbols(filePath, content)
	summary.Purpose = determinePurpose(filePath, evidence, symbols)
	summary.MainFeatures = extractFeatures(evidence, symbols)

	// Determine complexity
	summary.Complexity = s.assessComplexity(lineCount, len(imports), len(exports), len(summary.Concepts))

	return summary
}

// conceptPurposes names the role a file's path points to.
var conceptPurposes = map[string]string{
	"api":            "API endpoint/handler module",
	"database":       "Data access/repository layer",
	"authentication": "Authentication/authorization module",
	"config":         "Configuration module",
	"cache":          "Caching layer",
	"message_queue":  "Message queue/event handling",
}

// parseSymbols returns the symbols the indexer would record for the file.
func parseSymbols(filePath, content string) []parser.Symbol {
	p := parser.ForLanguage(parser.DetectLanguage(filePath))
	if p == nil {
		return nil
	}
	result, err := p.ParseSource(filePath, []byte(content))
	if err != nil || result == nil {
		return nil
	}
	return result.Symbols
}

// determinePurpose claims a role only when the path or the entry point shows it.
func determinePurpose(filePath string, evidence []conceptEvidence, symbols []parser.Symbol) string {
	if parser.IsTestPath(filePath) {
		return "Test code"
	}
	if strings.HasSuffix(filePath, ".go") {
		for _, symbol := range symbols {
			if symbol.Name == "main" && symbol.Type == "function" {
				return "Main application entry point"
			}
		}
	}
	for _, item := range evidence {
		if !item.fromPath {
			continue
		}
		label, ok := conceptPurposes[item.name]
		if !ok {
			label = strings.ReplaceAll(item.name, "_", " ") + " module"
		}
		return label + " (suggested by its path)"
	}
	return "Not determined from the file path"
}

func extractFeatures(evidence []conceptEvidence, symbols []parser.Symbol) []string {
	var features []string
	functions, types := 0, 0
	for _, symbol := range symbols {
		switch symbol.Type {
		case "function", "method", "async_function", "async_method", "rpc":
			functions++
		case "class", "struct", "interface", "type", "enum", "trait", "record", "protocol", "object", "message", "actor":
			types++
		}
	}
	if functions > 0 {
		features = append(features, fmt.Sprintf("%d function(s)", functions))
	}
	if types > 0 {
		features = append(features, fmt.Sprintf("%d type(s) defined", types))
	}

	for _, item := range evidence {
		if len(item.keywords) >= minContentKeywords {
			features = append(features, fmt.Sprintf("Uses %s terms: %s",
				strings.ReplaceAll(item.name, "_", " "), strings.Join(item.keywords, ", ")))
		}
	}

	if len(features) == 0 {
		features = append(features, "No functions or types found")
	}
	return features
}

func (s *Summarizer) assessComplexity(lineCount, importCount, exportCount, conceptCount int) string {
	score := 0

	// Lines of code
	if lineCount > 500 {
		score += 3
	} else if lineCount > 200 {
		score += 2
	} else if lineCount > 100 {
		score += 1
	}

	// Dependencies
	if importCount > 20 {
		score += 3
	} else if importCount > 10 {
		score += 2
	} else if importCount > 5 {
		score += 1
	}

	// Exports/Public API
	if exportCount > 20 {
		score += 3
	} else if exportCount > 10 {
		score += 2
	} else if exportCount > 5 {
		score += 1
	}

	// Concepts (indicates multiple responsibilities)
	if conceptCount > 4 {
		score += 3
	} else if conceptCount > 2 {
		score += 2
	} else if conceptCount > 0 {
		score += 1
	}

	// Determine complexity
	if score >= 8 {
		return "complex"
	} else if score >= 4 {
		return "moderate"
	}
	return "simple"
}

func detectLanguageFromPath(path string) string {
	ext := ""
	for i := len(path) - 1; i >= 0; i-- {
		if path[i] == '.' {
			ext = strings.ToLower(path[i:])
			break
		}
	}

	langMap := map[string]string{
		".go":      "Go",
		".js":      "JavaScript",
		".mjs":     "JavaScript",
		".cjs":     "JavaScript",
		".ts":      "TypeScript",
		".mts":     "TypeScript",
		".cts":     "TypeScript",
		".jsx":     "React (JSX)",
		".tsx":     "React (TSX)",
		".py":      "Python",
		".rs":      "Rust",
		".java":    "Java",
		".rb":      "Ruby",
		".php":     "PHP",
		".cs":      "C#",
		".cpp":     "C++",
		".cc":      "C++",
		".cxx":     "C++",
		".hpp":     "C++",
		".hh":      "C++",
		".c":       "C",
		".h":       "C",
		".swift":   "Swift",
		".kt":      "Kotlin",
		".kts":     "Kotlin",
		".proto":   "Protobuf",
		".graphql": "GraphQL",
		".gql":     "GraphQL",
		".sql":     "SQL",
	}

	if lang, ok := langMap[ext]; ok {
		return lang
	}
	return "Unknown"
}

func (s *Summarizer) GenerateQuickSummary(summary *FileSummary) string {
	output := fmt.Sprintf("File: %s\n", summary.FilePath)
	output += fmt.Sprintf("Language: %s | Lines: %d | Complexity: %s\n\n",
		summary.Language, summary.LineCount, summary.Complexity)

	output += fmt.Sprintf("Purpose: %s\n\n", summary.Purpose)

	if len(summary.MainFeatures) > 0 {
		output += "Features:\n"
		for _, f := range summary.MainFeatures {
			output += fmt.Sprintf("  - %s\n", f)
		}
		output += "\n"
	}

	if len(summary.Concepts) > 0 {
		output += "Detected concepts: "
		output += strings.Join(summary.Concepts, ", ")
		output += "\n"
	}

	return output
}
