package smartsearch

import (
	"fmt"
	"regexp"
	"sort"
	"strings"
)

type Refactoring struct {
	Type        string `json:"type"`
	Severity    string `json:"severity"`
	Title       string `json:"title"`
	Description string `json:"description"`
	Line        int    `json:"line"`
}

type RefactoringDetector struct{}

func NewRefactoringDetector() *RefactoringDetector {
	return &RefactoringDetector{}
}

var (
	longParamListRe  = regexp.MustCompile(`(?:func|function|def|fn)\s+(?:\([^)]*\)\s*)?\w+\s*\(([^)]{70,})\)`)
	explicitNullRe   = regexp.MustCompile(`if\s*\(?.*[!=]==?\s*null\b`)
	typeBlockStartRe = regexp.MustCompile(`^\s*(?:export\s+)?(?:public\s+|private\s+|protected\s+)?(?:abstract\s+|final\s+|sealed\s+|pub(?:\([^)]*\))?\s+)?(?:class|struct|interface|type\s+\w+\s+struct)\b`)
	decisionRe       = regexp.MustCompile(`\b(if|else\s+if|elif|for|while|case|catch|except)\b|&&|\|\|`)
)

func (d *RefactoringDetector) AnalyzeFile(content string) []Refactoring {
	normalized := strings.ReplaceAll(content, "\r\n", "\n")
	lines := strings.Split(normalized, "\n")
	var results []Refactoring
	inBlock := false

	for i, line := range lines {
		lineNum := i + 1
		trimmed := strings.TrimSpace(line)
		isComment, nextBlock := classifyCommentLine(trimmed, inBlock)
		inBlock = nextBlock
		if isComment {
			continue
		}

		if longParamListRe.MatchString(line) {
			results = append(results, Refactoring{
				Type:        "maintainability",
				Severity:    "suggestion",
				Title:       "Long Parameter List",
				Description: "Consider grouping parameters into a struct or options object",
				Line:        lineNum,
			})
		}
		if explicitNullRe.MatchString(line) {
			results = append(results, Refactoring{
				Type:        "null safety",
				Severity:    "suggestion",
				Title:       "Explicit Null Check",
				Description: "Consider using optional chaining or Option/Result types for safer null handling",
				Line:        lineNum,
			})
		}
	}

	results = append(results, d.checkDeadCode(lines)...)
	results = append(results, d.checkDeepNesting(lines)...)
	results = append(results, d.checkGodObject(lines)...)
	results = append(results, d.checkCyclomaticComplexity(lines)...)
	results = append(results, d.checkDuplicateCode(lines)...)
	results = append(results, d.checkComplexityMetrics(lines)...)

	sort.SliceStable(results, func(i, j int) bool {
		if results[i].Line != results[j].Line {
			return results[i].Line < results[j].Line
		}
		return results[i].Title < results[j].Title
	})
	return results
}

func (d *RefactoringDetector) checkDeadCode(lines []string) []Refactoring {
	var results []Refactoring

	for i := 0; i < len(lines)-1; i++ {
		current := strings.TrimSpace(lines[i])
		next := strings.TrimSpace(lines[i+1])

		if (current == "return" || current == "return nil" || current == "return false" || current == "return true") &&
			len(next) > 0 && !strings.HasPrefix(next, "//") && !strings.HasPrefix(next, "#") &&
			!strings.HasPrefix(next, "}") && !strings.HasPrefix(next, "case ") && !strings.HasPrefix(next, "default:") {
			if indentation(lines[i+1]) >= indentation(lines[i]) {
				results = append(results, Refactoring{
					Type:        "dead code",
					Severity:    "warning",
					Title:       "Unreachable Code",
					Description: "Code after return statement may be unreachable",
					Line:        i + 2,
				})
			}
		}
	}
	return results
}

func (d *RefactoringDetector) checkDeepNesting(lines []string) []Refactoring {
	hits := detectDeepNesting(lines, 5)
	results := make([]Refactoring, 0, len(hits))
	for _, hit := range hits {
		results = append(results, Refactoring{
			Type:        "complexity",
			Severity:    "suggestion",
			Title:       "Deeply Nested Code",
			Description: fmt.Sprintf("Control flow reaches %d nested levels; consider early returns or extracting helper functions", hit.depth),
			Line:        hit.line,
		})
	}
	return results
}

func (d *RefactoringDetector) checkGodObject(lines []string) []Refactoring {
	var results []Refactoring
	funcCount := 0
	for i := 0; i < len(lines); i++ {
		trimmed := strings.TrimSpace(lines[i])
		if isBraceFunction(trimmed) || isPythonFunction(trimmed) {
			funcCount++
		}
		if !typeBlockStartRe.MatchString(lines[i]) {
			continue
		}
		open, _ := braceDelta(lines[i])
		if open == 0 {
			continue
		}
		depth := 0
		end := i
		for end < len(lines) {
			o, c := braceDelta(lines[end])
			depth += o - c
			if depth <= 0 {
				break
			}
			end++
		}
		if end >= len(lines) {
			end = len(lines) - 1
		}
		span := end - i + 1
		if span > 200 {
			results = append(results, Refactoring{
				Type:        "complexity",
				Severity:    "warning",
				Title:       "Potential God Object",
				Description: fmt.Sprintf("Type/class spans %d lines (>200); consider splitting responsibilities", span),
				Line:        i + 1,
			})
		}
	}

	if funcCount > 25 && len(results) == 0 {
		results = append(results, Refactoring{
			Type:        "complexity",
			Severity:    "warning",
			Title:       "Potential God Object",
			Description: fmt.Sprintf("File defines %d functions/methods (>25); consider splitting into focused modules", funcCount),
			Line:        1,
		})
	}
	return results
}

// FunctionComplexity describes a function's cyclomatic complexity.
type FunctionComplexity struct {
	StartLine  int
	EndLine    int
	Complexity int
}

// ComputeCyclomaticComplexity estimates per-function cyclomatic complexity.
func ComputeCyclomaticComplexity(content string) []FunctionComplexity {
	lines := strings.Split(strings.ReplaceAll(content, "\r\n", "\n"), "\n")
	return computeCyclomaticLines(lines)
}

func computeCyclomaticLines(lines []string) []FunctionComplexity {
	results := make([]FunctionComplexity, 0)
	for i := 0; i < len(lines); {
		trimmed := strings.TrimSpace(lines[i])
		var end int
		switch {
		case isPythonFunction(trimmed):
			baseIndent := indentation(lines[i])
			end = i + 1
			for end < len(lines) {
				cand := strings.TrimSpace(lines[end])
				if cand != "" && !strings.HasPrefix(cand, "#") && indentation(lines[end]) <= baseIndent {
					break
				}
				end++
			}
			end--
		case isBraceFunction(trimmed):
			depth := 0
			seen := false
			end = i
			for end < len(lines) {
				o, c := braceDelta(lines[end])
				if o > 0 {
					seen = true
				}
				depth += o - c
				if seen && depth <= 0 {
					break
				}
				end++
			}
			if end >= len(lines) {
				end = len(lines) - 1
			}
		default:
			i++
			continue
		}

		complexity := 1
		inBlock := false
		for j := i + 1; j <= end && j < len(lines); j++ {
			t := strings.TrimSpace(lines[j])
			isComment, nextBlock := classifyCommentLine(t, inBlock)
			inBlock = nextBlock
			if isComment {
				continue
			}
			code := stripStringsAndComment(lines[j])
			complexity += len(decisionRe.FindAllString(code, -1))
		}
		results = append(results, FunctionComplexity{
			StartLine:  i + 1,
			EndLine:    end + 1,
			Complexity: complexity,
		})
		if end >= i {
			i = end + 1
		} else {
			i++
		}
	}
	return results
}

func (d *RefactoringDetector) checkCyclomaticComplexity(lines []string) []Refactoring {
	var results []Refactoring
	for _, fn := range computeCyclomaticLines(lines) {
		if fn.Complexity > 15 {
			severity := "suggestion"
			if fn.Complexity > 25 {
				severity = "warning"
			}
			results = append(results, Refactoring{
				Type:        "complexity",
				Severity:    severity,
				Title:       "High Cyclomatic Complexity",
				Description: fmt.Sprintf("Function has cyclomatic complexity %d (>15); consider decomposing branches", fn.Complexity),
				Line:        fn.StartLine,
			})
		}
	}
	return results
}

func (d *RefactoringDetector) checkDuplicateCode(lines []string) []Refactoring {
	const windowSize = 6
	type normLine struct {
		orig int
		text string
	}
	cleaned := make([]normLine, 0, len(lines))
	inBlock := false
	for i, line := range lines {
		trimmed := strings.TrimSpace(line)
		isComment, nextBlock := classifyCommentLine(trimmed, inBlock)
		inBlock = nextBlock
		if isComment || trimmed == "" || trimmed == "{" || trimmed == "}" || trimmed == ");" {
			continue
		}
		// Collapse whitespace for structural matching.
		norm := strings.Join(strings.Fields(stripStringsAndComment(trimmed)), " ")
		if len(norm) < 8 {
			continue
		}
		cleaned = append(cleaned, normLine{orig: i + 1, text: norm})
	}
	if len(cleaned) < windowSize*2 {
		return nil
	}

	seen := make(map[string]int)
	var results []Refactoring
	reported := 0
	for i := 0; i <= len(cleaned)-windowSize; i++ {
		var b strings.Builder
		for k := 0; k < windowSize; k++ {
			b.WriteString(cleaned[i+k].text)
			b.WriteByte('\n')
		}
		key := b.String()
		if firstLine, ok := seen[key]; ok {
			currLine := cleaned[i].orig
			if currLine-firstLine >= windowSize {
				results = append(results, Refactoring{
					Type:        "duplication",
					Severity:    "warning",
					Title:       "Potential Duplicate Code",
					Description: fmt.Sprintf("Block matches lines near %d; consider extracting a shared helper", firstLine),
					Line:        currLine,
				})
				reported++
				i += windowSize - 1
				if reported >= 5 {
					break
				}
			}
			continue
		}
		seen[key] = cleaned[i].orig
	}
	return results
}

func (d *RefactoringDetector) checkComplexityMetrics(lines []string) []Refactoring {
	var results []Refactoring

	branchCount := 0
	for _, line := range lines {
		trimmed := strings.TrimSpace(line)
		if strings.HasPrefix(trimmed, "if ") || strings.HasPrefix(trimmed, "else ") ||
			strings.HasPrefix(trimmed, "for ") || strings.HasPrefix(trimmed, "switch ") ||
			strings.HasPrefix(trimmed, "case ") || strings.HasPrefix(trimmed, "default:") {
			branchCount++
		}
	}

	if branchCount > 40 && branchCount*6 > len(lines) {
		results = append(results, Refactoring{
			Type:        "complexity",
			Severity:    "suggestion",
			Title:       "High Branch Density",
			Description: fmt.Sprintf("%d branches in %d lines; consider splitting conditional logic into smaller functions", branchCount, len(lines)),
			Line:        1,
		})
	}

	return results
}

func (d *RefactoringDetector) GetSuggestions(refactorings []Refactoring) []string {
	var suggestions []string

	for _, r := range refactorings {
		suggestions = append(suggestions, fmt.Sprintf("[%s] %s: %s (line %d)",
			r.Severity, r.Title, r.Description, r.Line))
	}

	return suggestions
}

func (d *RefactoringDetector) GenerateReport(refactorings []Refactoring) string {
	if len(refactorings) == 0 {
		return "No refactoring opportunities detected."
	}

	var out strings.Builder
	out.WriteString("Refactoring suggestions:\n\n")

	bySeverity := make(map[string][]Refactoring)
	for _, r := range refactorings {
		bySeverity[r.Severity] = append(bySeverity[r.Severity], r)
	}

	for _, severity := range []string{"warning", "suggestion", "info"} {
		items, ok := bySeverity[severity]
		if !ok || len(items) == 0 {
			continue
		}
		fmt.Fprintf(&out, "[%s] (%d)\n", strings.ToUpper(severity), len(items))
		for _, r := range items {
			fmt.Fprintf(&out, "  - %s (line %d): %s\n", r.Title, r.Line, r.Description)
		}
		out.WriteString("\n")
	}

	return out.String()
}
