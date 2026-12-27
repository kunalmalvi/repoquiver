package mcp

import (
	"context"
	"encoding/json"
	"fmt"
	"path"
	"path/filepath"
	"runtime/debug"
	"sort"
	"strings"
	"time"

	"github.com/kunalmalvi/repoquiver/internal/contextpack"
	"github.com/kunalmalvi/repoquiver/internal/errors"
	"github.com/kunalmalvi/repoquiver/internal/git"
	"github.com/kunalmalvi/repoquiver/internal/graph"
	"github.com/kunalmalvi/repoquiver/internal/indexer"
	"github.com/kunalmalvi/repoquiver/internal/logger"
	"github.com/kunalmalvi/repoquiver/internal/monorepo"
	"github.com/kunalmalvi/repoquiver/internal/session"
	"github.com/kunalmalvi/repoquiver/internal/smartsearch"
	"github.com/mark3labs/mcp-go/mcp"
	"github.com/mark3labs/mcp-go/server"
)

const (
	// maxOutputRunes keeps any single response to roughly 25k tokens.
	maxOutputRunes = 100000
	// maxDiffRunes is tighter because diffs are rarely read in full.
	maxDiffRunes = 60000
)

// safe converts a panic in a handler into a tool error instead of crashing
// the server or returning a protocol-level failure.
func safe(name string, handler server.ToolHandlerFunc) server.ToolHandlerFunc {
	return func(ctx context.Context, req mcp.CallToolRequest) (result *mcp.CallToolResult, err error) {
		defer func() {
			if recovered := recover(); recovered != nil {
				logger.Error("panic in %s: %v\n%s", name, recovered, debug.Stack())
				result = mcp.NewToolResultError(fmt.Sprintf("internal error in %s: %v", name, recovered))
				err = nil
			}
		}()
		return handler(ctx, req)
	}
}

func textResult(text string) *mcp.CallToolResult {
	return mcp.NewToolResultText(capOutput(text, maxOutputRunes, ""))
}

func errorResult(format string, args ...interface{}) *mcp.CallToolResult {
	return mcp.NewToolResultError(fmt.Sprintf(format, args...))
}

func capOutput(text string, limit int, hint string) string {
	runes := []rune(text)
	if len(runes) <= limit {
		return text
	}
	notice := fmt.Sprintf("\n\n[output truncated: showing %d of %d characters", limit, len(runes))
	if hint != "" {
		notice += "; " + hint
	}
	return string(runes[:limit]) + notice + "]"
}

func validateRequired(args map[string]interface{}, fields ...string) error {
	for _, field := range fields {
		value, exists := args[field]
		if !exists {
			return errors.InvalidInput(field, "is required")
		}
		text, isString := value.(string)
		if !isString || strings.TrimSpace(text) == "" {
			return errors.InvalidInput(field, "is required")
		}
	}
	return nil
}

func getStringArg(args map[string]interface{}, key, defaultValue string) string {
	if value, ok := args[key].(string); ok && strings.TrimSpace(value) != "" {
		return strings.TrimSpace(value)
	}
	return defaultValue
}

func getIntArg(args map[string]interface{}, key string, defaultValue int) int {
	switch value := args[key].(type) {
	case float64:
		return int(value)
	case int:
		return value
	case string:
		var parsed int
		if _, err := fmt.Sscanf(value, "%d", &parsed); err == nil {
			return parsed
		}
	}
	return defaultValue
}

func getBoolArg(args map[string]interface{}, key string, defaultValue bool) bool {
	switch value := args[key].(type) {
	case bool:
		return value
	case string:
		switch strings.ToLower(value) {
		case "true", "1", "yes":
			return true
		case "false", "0", "no":
			return false
		}
	}
	return defaultValue
}

func boundedInt(value, defaultValue, min, max int) int {
	if value == 0 {
		value = defaultValue
	}
	if value < min {
		return min
	}
	if value > max {
		return max
	}
	return value
}

func emptyIndexMessage(index *indexer.Indexer) string {
	return fmt.Sprintf("The index for %s has no supported source files (Go, JS/TS, Python, Rust, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL).", index.Root())
}

// ---- Project intelligence & symbol navigation ----

func handleGetRepoMap(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	args := req.GetArguments()
	scope := getStringArg(args, "scope", "")
	if scope != "" {
		if _, _, err := resolveProjectPath(scope, true); err != nil {
			return errorResult("Invalid scope: %v", err), nil
		}
	}
	maxTokens := boundedInt(getIntArg(args, "max_tokens", 3000), 3000, 300, 30000)
	maxFiles := boundedInt(getIntArg(args, "max_files", 40), 40, 1, 150)

	var focusFiles []string
	if rawFocus := getStringArg(args, "focus_files", ""); rawFocus != "" {
		for _, part := range strings.Split(rawFocus, ",") {
			part = strings.TrimSpace(part)
			if part == "" {
				continue
			}
			if _, rel, err := resolveProjectPath(part, false); err == nil {
				focusFiles = append(focusFiles, rel)
			}
		}
	}

	result := index.BuildRepoMap(indexer.RepoMapOptions{
		Scope:      scope,
		MaxTokens:  maxTokens,
		MaxFiles:   maxFiles,
		FocusFiles: focusFiles,
	})
	if result.TotalFiles == 0 {
		return textResult("No indexed files match the requested scope."), nil
	}
	return textResult(result.Rendered), nil
}

func handleFindSymbol(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "query"); err != nil {
		return errorResult("%v", err), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	scope := getStringArg(args, "scope", "")
	if scope != "" {
		if _, _, err := resolveProjectPath(scope, true); err != nil {
			return errorResult("Invalid scope: %v", err), nil
		}
	}
	query := getStringArg(args, "query", "")
	kind := getStringArg(args, "kind", "")
	language := getStringArg(args, "language", "")
	exportedOnly := getBoolArg(args, "exported_only", false)
	includeBody := getBoolArg(args, "include_body", false)
	limit := boundedInt(getIntArg(args, "limit", 20), 20, 1, 100)

	matches := index.FindSymbols(indexer.SymbolSearchOptions{
		Query:        query,
		Kind:         kind,
		Scope:        scope,
		Language:     language,
		ExportedOnly: exportedOnly,
		IncludeBody:  includeBody,
		Limit:        limit,
	})
	if len(matches) == 0 {
		return textResult(fmt.Sprintf("No symbol definitions found for %q. Try a shorter query, remove kind/language filters, or use search_codebase.", query)), nil
	}

	var out strings.Builder
	fmt.Fprintf(&out, "Found %d symbol definition(s) for %q:\n", len(matches), query)
	for idx, m := range matches {
		loc := fmt.Sprintf("L%d", m.Symbol.Location.Line)
		if m.Symbol.Location.EndLine > m.Symbol.Location.Line {
			loc = fmt.Sprintf("L%d-%d", m.Symbol.Location.Line, m.Symbol.Location.EndLine)
		}
		vis := ""
		if m.Symbol.Exported {
			vis = " [exported]"
		}
		fmt.Fprintf(&out, "\n%d. %s (%s)%s — %s:%s\n",
			idx+1, m.Symbol.QualifiedName(), m.Symbol.Type, vis, m.FilePath, loc)
		if m.Symbol.Signature != "" {
			fmt.Fprintf(&out, "   %s\n", m.Symbol.Signature)
		}
		if m.Symbol.Doc != "" {
			fmt.Fprintf(&out, "   // %s\n", truncate(m.Symbol.Doc, 180))
		}
		if includeBody && m.Body != "" {
			fmt.Fprintf(&out, "```%s\n%s\n```\n", m.Language, m.Body)
			if m.Truncated {
				out.WriteString("   [body truncated at 120 lines]\n")
			}
		}
	}
	return textResult(out.String()), nil
}

func handleFindReferences(ctx context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "symbol"); err != nil {
		return errorResult("%v", err), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	scope := getStringArg(args, "scope", "")
	if scope != "" {
		if _, _, err := resolveProjectPath(scope, true); err != nil {
			return errorResult("Invalid scope: %v", err), nil
		}
	}
	filePath := getStringArg(args, "file_path", "")
	if filePath != "" {
		if _, _, err := resolveProjectPath(filePath, false); err != nil {
			return errorResult("Invalid file_path: %v", err), nil
		}
	}
	symbol := getStringArg(args, "symbol", "")
	includeTests := getBoolArg(args, "include_tests", true)
	limit := boundedInt(getIntArg(args, "limit", 60), 60, 1, 300)

	result := index.FindReferences(indexer.ReferenceOptions{
		Symbol:       symbol,
		FilePath:     filePath,
		Scope:        scope,
		IncludeTests: includeTests,
		Limit:        limit,
		Context:      ctx,
	})
	if result.TotalHits == 0 && result.UnconfirmedTotal == 0 {
		return textResult(strings.Join(append([]string{fmt.Sprintf("No references found for %q.", symbol)}, result.Notes...), "\n")), nil
	}

	var out strings.Builder
	fmt.Fprintf(&out, "References for %q (%d total hits across %d files):\n", symbol, result.TotalHits, result.TotalFiles)
	if len(result.Engines) > 0 {
		fmt.Fprintf(&out, "Type-aware results from %s.\n", strings.Join(result.Engines, ", "))
	}
	for _, note := range result.Notes {
		fmt.Fprintf(&out, "Note: %s\n", note)
	}
	if len(result.Definitions) > 0 {
		fmt.Fprintf(&out, "\nDefinitions (%d):\n", len(result.Definitions))
		for _, d := range result.Definitions {
			fmt.Fprintf(&out, "  - %s:%d: %s\n", d.FilePath, d.Line, d.Text)
		}
	}
	if len(result.References) > 0 {
		fmt.Fprintf(&out, "\nUsages (%d):\n", len(result.References))
		for _, r := range result.References {
			caller := ""
			if r.EnclosingSymbol != "" {
				caller = fmt.Sprintf(" in %s", r.EnclosingSymbol)
			}
			if r.Target != "" {
				caller += " -> " + r.Target
			}
			fmt.Fprintf(&out, "  - %s:%d [%s%s]: %s\n", r.FilePath, r.Line, r.Kind, caller, r.Text)
		}
	}
	if len(result.TestRefs) > 0 {
		fmt.Fprintf(&out, "\nTest usages (%d):\n", len(result.TestRefs))
		for _, t := range result.TestRefs {
			caller := ""
			if t.EnclosingSymbol != "" {
				caller = fmt.Sprintf(" in %s", t.EnclosingSymbol)
			}
			if t.Target != "" {
				caller += " -> " + t.Target
			}
			fmt.Fprintf(&out, "  - %s:%d [%s%s]: %s\n", t.FilePath, t.Line, t.Kind, caller, t.Text)
		}
	}
	if result.UnconfirmedTotal > 0 {
		fmt.Fprintf(&out, "\nMatched by name only, not reported by the language server (%d):\n", result.UnconfirmedTotal)
		for n, u := range result.Unconfirmed {
			if n >= maxUnconfirmedShown {
				fmt.Fprintf(&out, "  ... +%d more\n", result.UnconfirmedTotal-n)
				break
			}
			fmt.Fprintf(&out, "  - %s:%d [%s]: %s\n", u.FilePath, u.Line, u.Kind, u.Text)
		}
	}
	if result.Truncated {
		out.WriteString("\n[additional references omitted; pass scope or raise limit]\n")
	}
	return textResult(out.String()), nil
}

// maxUnconfirmedShown keeps unrelated same-named matches from crowding out the
// confirmed ones.
const maxUnconfirmedShown = 25

func handleAnalyzeImpact(ctx context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	filePath := getStringArg(args, "file_path", "")
	if _, _, err := resolveProjectPath(filePath, false); err != nil {
		return errorResult("Invalid file path: %v", err), nil
	}
	symbol := getStringArg(args, "symbol", "")
	depth := boundedInt(getIntArg(args, "depth", 3), 3, 1, 6)

	report, ok := index.AnalyzeImpact(indexer.ImpactOptions{
		Context:  ctx,
		FilePath: filePath,
		Symbol:   symbol,
		Depth:    depth,
	})
	if !ok {
		return errorResult("File not found in index: %s", filePath), nil
	}

	var out strings.Builder
	target := report.TargetFile
	if report.TargetSymbol != "" {
		target += " :: " + report.TargetSymbol
	}
	fmt.Fprintf(&out, "Impact analysis for %s\n", target)
	fmt.Fprintf(&out, "Risk level: %s\n", strings.ToUpper(report.RiskLevel))
	fmt.Fprintf(&out, "Direct dependents: %d | Transitive dependents: %d | Affected tests: %d\n",
		len(report.DirectDependents), len(report.TransitiveDependents), len(report.AffectedTests))
	if refs := report.SymbolReferences; refs != nil {
		if len(refs.Engines) > 0 {
			fmt.Fprintf(&out, "Type-aware references from %s; %d further matches are by name only.\n",
				strings.Join(refs.Engines, ", "), refs.UnconfirmedTotal)
		}
		for _, note := range refs.Notes {
			fmt.Fprintf(&out, "Note: %s\n", note)
		}
	}
	if note := indexer.DependencyNote(report.TargetFile); note != "" {
		out.WriteString(note + "\n")
	}

	if len(report.ExportedSymbols) > 0 && report.TargetSymbol == "" {
		out.WriteString("\nExported API surface:\n")
		for idx, sym := range report.ExportedSymbols {
			if idx >= 15 {
				fmt.Fprintf(&out, "  ... +%d more exported symbols\n", len(report.ExportedSymbols)-15)
				break
			}
			label := sym.Signature
			if label == "" {
				label = sym.Type + " " + sym.QualifiedName()
			}
			fmt.Fprintf(&out, "  - %s (L%d)\n", label, sym.Location.Line)
		}
	}

	if len(report.DirectDependents) > 0 {
		out.WriteString("\nDirect dependents (distance 1):\n")
		for _, dep := range report.DirectDependents {
			fmt.Fprintf(&out, "  - %s\n", dep)
		}
	}
	if len(report.TransitiveDependents) > 0 {
		fmt.Fprintf(&out, "\nTransitive dependents (distance 2..%d):\n", depth)
		for idx, dep := range report.TransitiveDependents {
			if idx >= 25 {
				fmt.Fprintf(&out, "  ... +%d more\n", len(report.TransitiveDependents)-25)
				break
			}
			fmt.Fprintf(&out, "  - %s (distance %d)\n", dep.FilePath, dep.Distance)
		}
	}
	if report.SymbolReferences != nil {
		refs := report.SymbolReferences
		fmt.Fprintf(&out, "\nSymbol callers & references for %q (%d non-test, %d test):\n",
			report.TargetSymbol, len(refs.References), len(refs.TestRefs))
		for idx, r := range refs.References {
			if idx >= 25 {
				fmt.Fprintf(&out, "  ... +%d more references\n", len(refs.References)-25)
				break
			}
			caller := ""
			if r.EnclosingSymbol != "" {
				caller = fmt.Sprintf(" in %s", r.EnclosingSymbol)
			}
			if r.Target != "" {
				caller += " -> " + r.Target
			}
			fmt.Fprintf(&out, "  - %s:%d [%s%s]: %s\n", r.FilePath, r.Line, r.Kind, caller, r.Text)
		}
	}
	if len(report.AffectedTests) > 0 {
		out.WriteString("\nAffected tests to run:\n")
		for _, t := range report.AffectedTests {
			fmt.Fprintf(&out, "  - %s\n", t)
		}
	}

	if analyzer := getGitAnalyzer(); analyzer != nil {
		if coChanged, err := analyzer.GetCoChangedFiles(report.TargetFile, 50, 8); err == nil && len(coChanged) > 0 {
			out.WriteString("\nHistorical co-change coupling (files often modified together in git):\n")
			for _, cc := range coChanged {
				fmt.Fprintf(&out, "  - %s (%d/%d commits, %.0f%%)\n",
					cc.Path, cc.CoChangeCount, cc.TotalCommits, cc.CouplingRatio*100)
			}
		}
	}
	return textResult(out.String()), nil
}

func handleReviewChanges(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}

	args := req.GetArguments()
	from := getStringArg(args, "from", "")
	to := getStringArg(args, "to", "")
	includeAnalysis := getBoolArg(args, "include_analysis", true)

	hunks, err := analyzer.GetChangedHunks(from, to)
	if err != nil {
		return errorResult("Failed to inspect changes: %v", err), nil
	}
	if len(hunks) == 0 {
		return textResult("No diff changes found for the requested range."), nil
	}

	totalAdd, totalDel := 0, 0
	for _, h := range hunks {
		totalAdd += h.Additions
		totalDel += h.Deletions
	}
	label := "working tree vs HEAD"
	if from != "" || to != "" {
		label = fmt.Sprintf("%s..%s", from, to)
	}

	var out strings.Builder
	fmt.Fprintf(&out, "# Change Review (%s)\n\n", label)
	fmt.Fprintf(&out, "Changed files: %d (+%d / -%d lines)\n", len(hunks), totalAdd, totalDel)

	_, _, detector, refactor := getSmartSearch()
	affectedTests := make(map[string]bool)
	externalDependents := make(map[string]bool)
	changedSet := make(map[string]bool, len(hunks))
	for _, h := range hunks {
		changedSet[h.Path] = true
	}

	var findings []string

	out.WriteString("\n## Modified Files & Symbols\n")
	for _, h := range hunks {
		fmt.Fprintf(&out, "\n- %s [%s, +%d/-%d]\n", h.Path, h.Status, h.Additions, h.Deletions)
		if h.Status == "deleted" {
			continue
		}
		fileSnap, indexed := index.GetFileInfo(h.Path)
		if !indexed {
			continue
		}

		// Map changed hunks to exact touched symbols.
		ranges := make([][2]int, 0, len(h.Ranges))
		for _, r := range h.Ranges {
			ranges = append(ranges, [2]int{r.Start, r.End})
		}
		touched := indexer.SymbolsTouchingLines(fileSnap, ranges)
		if len(touched) > 0 {
			out.WriteString("  Modified symbols:\n")
			for idx, sym := range touched {
				if idx >= 12 {
					fmt.Fprintf(&out, "    ... +%d more symbols\n", len(touched)-12)
					break
				}
				sig := sym.Signature
				if sig == "" {
					sig = sym.Type + " " + sym.QualifiedName()
				}
				fmt.Fprintf(&out, "    * %s (L%d)\n", sig, sym.Location.Line)
				if sym.Exported {
					refs := index.FindReferences(indexer.ReferenceOptions{
						NamesOnly:    true, // one server query per changed symbol would be too slow
						Symbol:       sym.QualifiedName(),
						FilePath:     fileSnap.Path,
						IncludeTests: true,
						Limit:        15,
					})
					extCallers := 0
					for _, r := range refs.References {
						if !changedSet[r.FilePath] {
							extCallers++
						}
					}
					if extCallers > 0 {
						fmt.Fprintf(&out, "      external callers: %d reference(s) outside changed files\n", extCallers)
					}
					for _, tr := range refs.TestRefs {
						affectedTests[tr.FilePath] = true
					}
				}
			}
		}

		// Blast radius for this changed file.
		if impact, ok := index.AnalyzeImpact(indexer.ImpactOptions{FilePath: fileSnap.Path, Depth: 2}); ok {
			for _, dep := range impact.DirectDependents {
				if !changedSet[dep] {
					externalDependents[dep] = true
				}
			}
			for _, t := range impact.AffectedTests {
				affectedTests[t] = true
			}
		}

		// Static security & high-signal quality findings on changed lines (or file).
		if includeAnalysis {
			inChangedLine := func(line int) bool {
				if h.Status == "added" || len(h.Ranges) == 0 {
					return true
				}
				for _, r := range h.Ranges {
					if line >= r.Start-2 && line <= r.End+2 {
						return true
					}
				}
				return false
			}
			for _, m := range detector.AnalyzeFile(fileSnap.Content) {
				if (m.Category == "security" || m.Severity == "warning") && inChangedLine(m.Line) {
					findings = append(findings, fmt.Sprintf("[%s/%s] %s:%d %s: %s",
						m.Severity, m.Category, h.Path, m.Line, m.Pattern, truncate(m.Content, 120)))
				}
			}
			for _, r := range refactor.AnalyzeFile(fileSnap.Content) {
				if r.Severity == "warning" && inChangedLine(r.Line) {
					findings = append(findings, fmt.Sprintf("[warning/%s] %s:%d %s: %s",
						r.Type, h.Path, r.Line, r.Title, r.Description))
				}
			}
		}
	}

	if len(externalDependents) > 0 {
		deps := make([]string, 0, len(externalDependents))
		for d := range externalDependents {
			deps = append(deps, d)
		}
		sort.Strings(deps)
		fmt.Fprintf(&out, "\n## Downstream Dependents Not In This Diff (%d)\n", len(deps))
		for idx, d := range deps {
			if idx >= 25 {
				fmt.Fprintf(&out, "  ... +%d more\n", len(deps)-25)
				break
			}
			fmt.Fprintf(&out, "  - %s\n", d)
		}
	}

	if len(affectedTests) > 0 {
		tests := make([]string, 0, len(affectedTests))
		for t := range affectedTests {
			tests = append(tests, t)
		}
		sort.Strings(tests)
		fmt.Fprintf(&out, "\n## Recommended Tests To Run (%d)\n", len(tests))
		for _, t := range tests {
			fmt.Fprintf(&out, "  - %s\n", t)
		}
	}

	if includeAnalysis {
		out.WriteString("\n## Static Analysis Findings on Changed Code\n")
		if len(findings) == 0 {
			out.WriteString("  No security or warning-level issues detected on modified lines.\n")
		} else {
			for idx, f := range findings {
				if idx >= 40 {
					fmt.Fprintf(&out, "  ... +%d more findings\n", len(findings)-40)
					break
				}
				fmt.Fprintf(&out, "  - %s\n", f)
			}
		}
	}

	return textResult(out.String()), nil
}

func handleSearch(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "query"); err != nil {
		return errorResult("%v", err), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	query := getStringArg(args, "query", "")
	scope := getStringArg(args, "scope", "")
	if scope != "" {
		if _, _, err := resolveProjectPath(scope, true); err != nil {
			return errorResult("Invalid scope: %v", err), nil
		}
	}
	language := getStringArg(args, "language", "")
	exclude := getStringArg(args, "exclude", "")
	isRegex := getBoolArg(args, "regex", false)
	limit := boundedInt(getIntArg(args, "limit", 10), 10, 1, 100)

	opts := indexer.SearchOptions{
		Query:    query,
		Scope:    scope,
		Language: language,
		Exclude:  exclude,
		Regex:    isRegex,
		Limit:    limit,
	}

	var results []indexer.SearchResult
	if isRegex {
		results, err = index.RegexSearch(opts)
		if err != nil {
			return errorResult("Invalid regular expression %q: %v", query, err), nil
		}
	} else {
		results = index.Search(opts)
	}
	if len(results) == 0 {
		return textResult(fmt.Sprintf("No results for %q. Try fewer or different words, adjust filters, or use semantic_search for concepts.", query)), nil
	}
	return textResult(formatSearchResults(fmt.Sprintf("Found %d results for %q", len(results), query), results)), nil
}

func formatSearchResults(title string, results []indexer.SearchResult) string {
	var out strings.Builder
	out.WriteString(title + ":\n")
	for index, result := range results {
		fmt.Fprintf(&out, "\n%d. %s", index+1, result.FilePath)
		if result.Symbol != "" {
			fmt.Fprintf(&out, " (%s, line %d)", result.Match, result.Line)
		}
		out.WriteString("\n")
		if len(result.Lines) == 0 {
			fmt.Fprintf(&out, "   %s\n", result.Match)
		}
		for _, line := range result.Lines {
			if line.Symbol != "" {
				fmt.Fprintf(&out, "   %d [%s]: %s\n", line.Line, line.Symbol, line.Text)
			} else {
				fmt.Fprintf(&out, "   %d: %s\n", line.Line, line.Text)
			}
		}
	}
	return out.String()
}

func handleGetRelated(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	filePath := getStringArg(args, "file_path", "")
	depth := boundedInt(getIntArg(args, "depth", 2), 2, 1, 8)
	direction := getStringArg(args, "direction", "both")
	switch direction {
	case "both", "dependencies", "dependents":
	default:
		return errorResult("direction must be one of: both, dependencies, dependents"), nil
	}
	if _, _, err := resolveProjectPath(filePath, false); err != nil {
		return errorResult("Invalid file path: %v", err), nil
	}
	if _, ok := index.GetFileInfo(filePath); !ok {
		return errorResult("File not found in index: %s", filePath), nil
	}
	related := index.GetRelated(filePath, depth, direction)
	if len(related) == 0 {
		return textResult(fmt.Sprintf("No local files import or are imported by %s (searched depth %d).", filePath, depth)), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Files related to %s (depth %d):\n", filePath, depth)
	for _, kind := range []string{"dependency", "dependent"} {
		title := "\nDepends on:\n"
		if kind == "dependent" {
			title = "\nUsed by:\n"
		}
		wrote := false
		for _, item := range related {
			if item.Type != kind {
				continue
			}
			if !wrote {
				out.WriteString(title)
				wrote = true
			}
			fmt.Fprintf(&out, "  - %s (distance %d)\n", item.FilePath, item.Distance)
		}
	}
	return textResult(out.String()), nil
}

func handleGetProjectGraph(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	limit := boundedInt(getIntArg(args, "limit", 100), 100, 1, 2000)
	scope := getStringArg(args, "scope", "")
	scopeRel := ""
	if scope != "" {
		_, rel, err := resolveProjectPath(scope, true)
		if err != nil {
			return errorResult("Invalid scope: %v", err), nil
		}
		if rel != "." {
			scopeRel = rel
		}
	}

	files := index.Files(0)
	dependents := make(map[string]int)
	for _, file := range files {
		for _, dep := range file.Resolved {
			dependents[dep]++
		}
	}
	shown := 0
	total := 0
	byDir := make(map[string]int)
	var out strings.Builder
	for _, file := range files {
		if scopeRel != "" && file.Path != scopeRel && !strings.HasPrefix(file.Path, scopeRel+"/") {
			continue
		}
		total++
		byDir[path.Dir(file.Path)]++
		if shown >= limit {
			continue
		}
		shown++
		fmt.Fprintf(&out, "- %s [%s] %d symbols, imports %d local, used by %d\n",
			file.Path, indexer.LanguageName(file.Language), len(file.Symbols), len(file.Resolved), dependents[file.Path])
	}
	header := fmt.Sprintf("Project graph for %s: %d files", index.Root(), total)
	if shown < total {
		header += fmt.Sprintf(" (showing %d; raise limit or set scope)", shown)
	}
	dirs := make([]string, 0, len(byDir))
	for dir := range byDir {
		dirs = append(dirs, dir)
	}
	sort.Strings(dirs)
	var summary strings.Builder
	summary.WriteString("\nDirectories:\n")
	for _, dir := range dirs {
		fmt.Fprintf(&summary, "  %s/ (%d files)\n", dir, byDir[dir])
	}
	return textResult(header + "\n" + summary.String() + "\nFiles:\n" + out.String()), nil
}

func handleIndexProject(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	index := getIndexer()
	if index == nil {
		return errorResult("indexer not initialized"), nil
	}
	target := getStringArg(req.GetArguments(), "path", "")
	if target != "" {
		if _, _, err := resolveProjectPath(target, true); err != nil {
			return errorResult("Invalid path: %v", err), nil
		}
	}
	result, err := index.Index(target)
	if err != nil {
		return errorResult("Indexing failed: %v", err), nil
	}
	recordIndex(index)
	status := index.Status()
	scope := index.Root()
	if target != "" {
		scope = target
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Indexed %s in %s\n\n", scope, result.Duration.Round(time.Millisecond))
	fmt.Fprintf(&out, "Files in index: %d\n", status.Files)
	fmt.Fprintf(&out, "Added: %d | Updated: %d | Removed: %d | Unchanged: %d\n", result.Added, result.Updated, result.Removed, result.Unchanged)
	if result.Skipped > 0 {
		fmt.Fprintf(&out, "Skipped: %d (binary, minified, or larger than %d KiB)\n", result.Skipped, indexer.MaxFileSize>>10)
	}
	if result.Failed > 0 {
		fmt.Fprintf(&out, "Unreadable: %d (run with VERBOSE=true for details)\n", result.Failed)
	}
	if result.Truncated {
		fmt.Fprintf(&out, "Warning: the project has more than %d source files; only the first %d are indexed.\n", indexer.MaxFiles, indexer.MaxFiles)
	}
	if !status.Persistent {
		fmt.Fprintf(&out, "Note: the on-disk index is unavailable (%s), so this index lasts for this session only.\n", status.PersistReason)
	}
	return textResult(out.String()), nil
}

func handleGetFileContext(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	contextType := getStringArg(args, "context_type", "all")
	switch contextType {
	case "all", "imports", "exports", "dependencies":
	default:
		return errorResult("context_type must be one of: all, imports, exports, dependencies"), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	filePath := getStringArg(args, "file_path", "")
	if _, _, err := resolveProjectPath(filePath, false); err != nil {
		return errorResult("Invalid file path: %v", err), nil
	}
	if _, ok := index.GetFileInfo(filePath); !ok {
		return errorResult("File not found in index: %s", filePath), nil
	}
	output := index.GetFileContext(filePath, contextType)
	if analyzer := getGitAnalyzer(); analyzer != nil && contextType == "all" {
		if rel, err := index.ResolvePath(filePath); err == nil {
			if commits, err := analyzer.GetFileHistory(rel, 3); err == nil && len(commits) > 0 {
				output += "\nRecent commits:\n"
				for _, commit := range commits {
					output += fmt.Sprintf("  - %s %s (%s, %s)\n", shortHash(commit.Hash), commit.Message, commit.Author, commit.Date.Format("2006-01-02"))
				}
			}
		}
	}
	return textResult(output), nil
}

func handleGetTaskContext(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	task := getStringArg(args, "task", "")
	anchor := getStringArg(args, "file_path", "")
	if task == "" && anchor == "" {
		return errorResult("provide a task description, a file_path, or both"), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	if anchor != "" {
		if _, _, err := resolveProjectPath(anchor, false); err != nil {
			return errorResult("Invalid file path: %v", err), nil
		}
	}
	scope := getStringArg(args, "scope", "")
	if scope != "" {
		if _, _, err := resolveProjectPath(scope, true); err != nil {
			return errorResult("Invalid scope: %v", err), nil
		}
	}
	excludeTests := getBoolArg(args, "exclude_tests", false)
	budget := boundedInt(getIntArg(args, "max_tokens", contextpack.DefaultBudget), contextpack.DefaultBudget, 500, contextpack.MaxBudget)
	maxFiles := boundedInt(getIntArg(args, "max_files", contextpack.DefaultMaxFiles), contextpack.DefaultMaxFiles, 1, 50)
	// No concept expansion here: a task description already carries enough
	// specific words, and expanding "session" into auth terms adds noise.
	result, err := contextpack.Build(index, contextpack.Request{
		Task:         task,
		Anchor:       anchor,
		Scope:        scope,
		ExcludeTests: excludeTests,
		Budget:       budget,
		MaxFiles:     maxFiles,
	})
	if err != nil {
		return errorResult("%v", err), nil
	}
	if task == "" {
		result.Task = anchor
	}
	// The budget already bounds the size; only cap pathological cases.
	return mcp.NewToolResultText(capOutput(contextpack.Render(result), contextpack.MaxBudget*5, "")), nil
}

// conceptTerms expands a natural-language query into weighted concept
// keywords ("auth" -> login, jwt, token, ...).
func conceptTerms(semantic *smartsearch.SemanticSearch, query string) []indexer.WeightedTerm {
	terms := make([]indexer.WeightedTerm, 0)
	concepts := semantic.SearchByConcept(query)
	if len(concepts) > 2 {
		concepts = concepts[:2]
	}
	for _, concept := range concepts {
		for _, keyword := range semantic.GetKeywords(concept) {
			terms = append(terms, indexer.WeightedTerm{Text: keyword, Weight: 0.35})
		}
	}
	return terms
}

// ---- Sessions ----

func handleCreateSession(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	sessions := getSessions()
	if sessions == nil {
		return errorResult("session manager not initialized"), nil
	}
	projectPath := CurrentConfig().ProjectPath
	projectID := getStringArg(req.GetArguments(), "project_id", projectPath)
	created, err := sessions.CreateSession(projectID)
	if err != nil {
		return errorResult("Failed to create session: %v", err), nil
	}
	if projects := getProjectIndex(); projects != nil {
		if err := projects.RecordSession(projectPath, detectLanguage(projectPath)); err != nil {
			logger.Debug("failed to record session in project history: %v", err)
		}
	}
	return textResult(fmt.Sprintf("Created session: %s\nProject: %s\nCreated at: %s",
		created.ID, created.ProjectID, created.CreatedAt.Format(time.RFC3339))), nil
}

func handleGetSession(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "session_id"); err != nil {
		return errorResult("%v", err), nil
	}
	sessions := getSessions()
	if sessions == nil {
		return errorResult("session manager not initialized"), nil
	}
	sessionID := getStringArg(args, "session_id", "")
	found, ok := sessions.GetSession(sessionID)
	if !ok {
		return errorResult("Session not found: %s", sessionID), nil
	}
	output := fmt.Sprintf("Session: %s\nProject: %s\nMessages: %d\nCreated: %s\nUpdated: %s",
		found.ID, found.ProjectID, len(found.Messages),
		found.CreatedAt.Format(time.RFC3339), found.UpdatedAt.Format(time.RFC3339))
	if len(found.Messages) > 0 {
		last := found.Messages[len(found.Messages)-1]
		output += fmt.Sprintf("\nLast message (%s): %s", last.Role, truncate(last.Content, 300))
	}
	return textResult(output), nil
}

func handleListSessions(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	sessions := getSessions()
	if sessions == nil {
		return errorResult("session manager not initialized"), nil
	}
	limit := boundedInt(getIntArg(req.GetArguments(), "limit", 20), 20, 1, 500)
	all := sessions.ListSessions()
	if len(all) == 0 {
		return textResult("No sessions yet. Use create_session to start one."), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "%d sessions (most recent first):\n\n", len(all))
	for index, item := range all {
		if index >= limit {
			fmt.Fprintf(&out, "... %d more (raise limit to see them)\n", len(all)-limit)
			break
		}
		fmt.Fprintf(&out, "- %s | %d messages | updated %s\n", item.ID, len(item.Messages), item.UpdatedAt.Format("2006-01-02 15:04"))
		if len(item.Messages) > 0 {
			last := item.Messages[len(item.Messages)-1]
			fmt.Fprintf(&out, "  last %s: %s\n", last.Role, truncate(strings.ReplaceAll(last.Content, "\n", " "), 120))
		}
	}
	return textResult(out.String()), nil
}

func handleAddMessage(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "session_id", "role", "content"); err != nil {
		return errorResult("%v", err), nil
	}
	sessions := getSessions()
	if sessions == nil {
		return errorResult("session manager not initialized"), nil
	}
	sessionID := getStringArg(args, "session_id", "")
	role := strings.ToLower(getStringArg(args, "role", ""))
	content, _ := args["content"].(string)
	if err := sessions.AddMessage(sessionID, role, content); err != nil {
		return errorResult("Failed to add message: %v", err), nil
	}
	return textResult(fmt.Sprintf("Added %s message to session %s", role, sessionID)), nil
}

func handleGetConversationHistory(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "session_id"); err != nil {
		return errorResult("%v", err), nil
	}
	sessions := getSessions()
	if sessions == nil {
		return errorResult("session manager not initialized"), nil
	}
	sessionID := getStringArg(args, "session_id", "")
	if _, ok := sessions.GetSession(sessionID); !ok {
		return errorResult("Session not found: %s", sessionID), nil
	}
	messages := sessions.GetMessages(sessionID)
	if len(messages) == 0 {
		return textResult(fmt.Sprintf("No messages in session %s", sessionID)), nil
	}
	limit := getIntArg(args, "limit", 0)
	start := 0
	if limit > 0 && len(messages) > limit {
		start = len(messages) - limit
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Conversation history for session %s", sessionID)
	if start > 0 {
		fmt.Fprintf(&out, " (last %d of %d messages)", len(messages)-start, len(messages))
	}
	out.WriteString(":\n\n")
	for _, message := range messages[start:] {
		fmt.Fprintf(&out, "[%s] %s: %s\n", message.Time.Format("2006-01-02 15:04"), message.Role, message.Content)
	}
	return textResult(out.String()), nil
}

// ---- Tokens ----

func handleEstimateTokens(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "text"); err != nil {
		return errorResult("%v", err), nil
	}
	text, _ := args["text"].(string)
	count := getCompressor().EstimateTokens(text)
	return textResult(fmt.Sprintf("Estimated tokens: %d (characters: %d). Fast approximate heuristic (~4 characters per token; not model-specific BPE).", count, len([]rune(text)))), nil
}

func handleOptimizeContext(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "text"); err != nil {
		return errorResult("%v", err), nil
	}
	text, _ := args["text"].(string)
	maxTokens := boundedInt(getIntArg(args, "max_tokens", 32000), 32000, 1, 200000)
	level := getStringArg(args, "level", "medium")
	switch level {
	case "low", "medium", "high":
	default:
		return errorResult("level must be one of: low, medium, high"), nil
	}
	compressor := getCompressor()
	optimized := compressor.OptimizeText(text, maxTokens, level)
	originalTokens := compressor.EstimateTokens(text)
	optimizedTokens := compressor.EstimateTokens(optimized)
	savings := 0.0
	if originalTokens > 0 {
		savings = float64(originalTokens-optimizedTokens) / float64(originalTokens) * 100
	}
	truncatedNote := ""
	if compressor.EstimateTokens(compressor.Compress(text, level)) > maxTokens {
		truncatedNote = " (truncated to fit the budget)"
	}
	return mcp.NewToolResultText(fmt.Sprintf(
		"Original: ~%d tokens\nOptimized: ~%d tokens%s\nBudget: %d tokens\nSavings: %.1f%%\n\n%s",
		originalTokens, optimizedTokens, truncatedNote, maxTokens, savings, optimized)), nil
}

func handleGetTokenStats(_ context.Context, _ mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	stats := index.Stats()
	status := index.Status()
	var out strings.Builder
	fmt.Fprintf(&out, "Index for %s\n\n", status.Root)
	fmt.Fprintf(&out, "Indexed files: %d\nSource size: %d KiB\nEstimated tokens (all files): ~%d (~approx chars/4 heuristic)\n", stats.Files, stats.TotalBytes>>10, stats.TotalTokens)
	if len(stats.Languages) > 0 {
		languages := make([]string, 0, len(stats.Languages))
		for language, count := range stats.Languages {
			languages = append(languages, fmt.Sprintf("%s %d", language, count))
		}
		sort.Strings(languages)
		fmt.Fprintf(&out, "Languages: %s\n", strings.Join(languages, ", "))
	}
	if len(stats.Largest) > 0 {
		out.WriteString("\nLargest files:\n")
		for _, file := range stats.Largest {
			fmt.Fprintf(&out, "  - %s (~%d tokens)\n", file.Path, file.Tokens)
		}
	}
	if !status.LastScan.IsZero() {
		fmt.Fprintf(&out, "\nLast full scan: %s\n", status.LastScan.Format(time.RFC3339))
	}
	persistence := "persistent on disk (BadgerDB)"
	if !status.Persistent {
		persistence = "DEGRADED memory-only (" + status.PersistReason + ")"
	}
	fmt.Fprintf(&out, "Persistence: %s\n", persistence)
	return textResult(out.String()), nil
}

// ---- Monorepo ----

func handleDetectMonorepo(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	target := getStringArg(req.GetArguments(), "path", "")
	absolute, _, err := resolveProjectPath(target, true)
	if err != nil {
		return errorResult("Invalid path: %v", err), nil
	}
	projects, err := getMonorepoDetector().Detect(absolute)
	if err != nil {
		return errorResult("Failed to detect monorepo: %v", err), nil
	}
	if len(projects) == 0 {
		return textResult("No project markers (go.mod, package.json, Cargo.toml, pyproject.toml, ...) found at: " + absolute), nil
	}
	if len(projects) == 1 {
		return textResult(fmt.Sprintf("Single project detected:\n\n- Name: %s\n- Type: %s\n- Language: %s\n- Path: %s",
			projects[0].Name, projects[0].Type, projects[0].Language, projects[0].Path)), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Monorepo detected with %d projects:\n\n", len(projects))
	for index, item := range projects {
		fmt.Fprintf(&out, "%d. %s (%s)\n   Path: %s\n", index+1, item.Name, item.Language, item.Path)
		if len(item.Modules) > 0 {
			fmt.Fprintf(&out, "   Workspaces: %d\n", len(item.Modules))
		}
	}
	if kind := monorepo.DetectMonorepoType(absolute); kind != "" {
		fmt.Fprintf(&out, "\nMonorepo type: %s", kind)
	}
	return textResult(out.String()), nil
}

func handleGetProjectInfo(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "path"); err != nil {
		return errorResult("%v", err), nil
	}
	absolute, _, err := resolveProjectPath(getStringArg(args, "path", ""), true)
	if err != nil {
		return errorResult("Invalid path: %v", err), nil
	}
	found := getMonorepoDetector().DetectProject(absolute, monorepo.Indicators)
	if found == nil {
		return textResult(fmt.Sprintf("No project found at: %s", absolute)), nil
	}
	output := fmt.Sprintf("Project: %s\nType: %s\nLanguage: %s\nPath: %s\n", found.Name, found.Type, found.Language, found.Path)
	if len(found.Modules) > 0 {
		output += "\nWorkspaces:\n"
		for _, module := range found.Modules {
			output += "  - " + module + "\n"
		}
	}
	return textResult(output), nil
}

func truncate(value string, maxLen int) string {
	if maxLen <= 0 {
		return ""
	}
	runes := []rune(value)
	if len(runes) <= maxLen {
		return value
	}
	return string(runes[:maxLen]) + "..."
}

// ---- Analysis ----

func handleAnalyzeCode(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	absolute, relative, content, err := readProjectFile(getStringArg(args, "file_path", ""))
	if err != nil {
		return errorResult("Failed to read file: %v", err), nil
	}
	includePatterns := getBoolArg(args, "include_patterns", true)
	includeSummary := getBoolArg(args, "include_summary", true)
	_, summarizer, patterns, refactoring := getSmartSearch()
	imports, exports := indexedMetadata(absolute)

	output := fmt.Sprintf("Analysis for: %s\n\n", relative)
	if includeSummary {
		summary := summarizer.SummarizeFile(relative, content, imports, exports)
		output += summarizer.GenerateQuickSummary(summary) + "\n"
	}
	if includePatterns {
		output += formatPatternMatches(patterns.AnalyzeFile(content))
		output += "\n" + refactoring.GenerateReport(refactoring.AnalyzeFile(content))
	}
	return textResult(output), nil
}

func handleSemanticSearch(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "query"); err != nil {
		return errorResult("%v", err), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	if index.NodeCount() == 0 {
		return textResult(emptyIndexMessage(index)), nil
	}
	query := getStringArg(args, "query", "")
	scope := getStringArg(args, "file_path", getStringArg(args, "scope", ""))
	if scope != "" {
		if _, _, err := resolveProjectPath(scope, true); err != nil {
			return errorResult("Invalid file path: %v", err), nil
		}
	}
	limit := boundedInt(getIntArg(args, "limit", 10), 10, 1, 50)
	semantic, _, _, _ := getSmartSearch()
	concepts := semantic.SearchByConcept(query)
	results := index.Search(indexer.SearchOptions{
		Query:      query,
		Scope:      scope,
		Limit:      limit,
		ExtraTerms: conceptTerms(semantic, query),
	})

	title := fmt.Sprintf("Concept-expanded lexical search for %q", query)
	if len(concepts) > 0 {
		shown := concepts
		if len(shown) > 2 {
			shown = shown[:2]
		}
		title += " (lexicon concepts: " + strings.Join(shown, ", ") + ")"
	}
	if len(results) == 0 {
		return textResult(title + ":\n\nNo matching files. Try other words or search_codebase for exact identifiers."), nil
	}
	return textResult(formatSearchResults(title, results)), nil
}

func handleGetCodeSummary(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	absolute, relative, content, err := readProjectFile(getStringArg(args, "file_path", ""))
	if err != nil {
		return errorResult("Failed to read file: %v", err), nil
	}
	_, summarizer, _, _ := getSmartSearch()
	imports, exports := indexedMetadata(absolute)
	summary := summarizer.SummarizeFile(relative, content, imports, exports)
	output := summarizer.GenerateQuickSummary(summary)
	if file, ok := indexedFile(absolute); ok && len(file.Symbols) > 0 {
		output += "\nTop-level symbols:\n"
		for index, symbol := range file.Symbols {
			if index >= 40 {
				output += fmt.Sprintf("  ... %d more\n", len(file.Symbols)-40)
				break
			}
			loc := fmt.Sprintf("L%d", symbol.Location.Line)
			if symbol.Location.EndLine > symbol.Location.Line {
				loc = fmt.Sprintf("L%d-%d", symbol.Location.Line, symbol.Location.EndLine)
			}
			if symbol.Signature != "" {
				output += fmt.Sprintf("  - %s (%s)\n", symbol.Signature, loc)
			} else {
				output += fmt.Sprintf("  - %s %s (%s)\n", symbol.Type, symbol.QualifiedName(), loc)
			}
		}
	}
	return textResult(output), nil
}

func handleDetectPatterns(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	_, relative, content, err := readProjectFile(getStringArg(args, "file_path", ""))
	if err != nil {
		return errorResult("Failed to read file: %v", err), nil
	}
	category := getStringArg(args, "category", "all")
	switch category {
	case "all", "security", "quality", "style", "maintainability":
	default:
		return errorResult("category must be one of: all, security, quality, style, maintainability"), nil
	}
	_, _, detector, _ := getSmartSearch()
	matches := detector.AnalyzeFile(content)
	if category != "all" {
		filtered := make([]smartsearch.PatternMatch, 0)
		for _, match := range matches {
			if match.Category == category {
				filtered = append(filtered, match)
			}
		}
		matches = filtered
	}
	if len(matches) == 0 {
		return textResult(fmt.Sprintf("No patterns detected in %s", relative)), nil
	}
	return textResult(fmt.Sprintf("Pattern detection for %s:\n\n%s", relative, formatPatternMatches(matches))), nil
}

// ---- Git ----

func gitUnavailable() *mcp.CallToolResult {
	return errorResult("Git tools are unavailable: %s is not inside a git repository, or git is not installed.", CurrentConfig().ProjectPath)
}

// repoRelative converts a user path to the project-relative form git expects.
func repoRelative(filePath string) (string, error) {
	_, rel, err := resolveProjectPath(filePath, false)
	if err != nil {
		return "", err
	}
	return rel, nil
}

func handleGetGitInfo(_ context.Context, _ mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	info, err := analyzer.GetRepoInfo()
	if err != nil {
		return errorResult("Failed to get git info: %v", err), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Git repository: %s\nActive branch: %s\n", info.Root, info.ActiveBranch)
	if len(info.Remotes) > 0 {
		fmt.Fprintf(&out, "Remotes: %s\n", strings.Join(info.Remotes, ", "))
	}
	if len(info.Branches) > 0 {
		out.WriteString("\nBranches:\n")
		for index, branch := range info.Branches {
			if index >= 50 {
				fmt.Fprintf(&out, "  ... %d more\n", len(info.Branches)-50)
				break
			}
			marker := " "
			if branch.IsActive {
				marker = "*"
			}
			fmt.Fprintf(&out, "  %s %s\n", marker, branch.Name)
		}
	}
	if status, err := analyzer.GetCurrentChanges(); err == nil {
		if strings.TrimSpace(status) == "" {
			out.WriteString("\nWorking tree: clean\n")
		} else {
			lines := strings.Split(status, "\n")
			fmt.Fprintf(&out, "\nUncommitted changes (%d files):\n", len(lines))
			for index, line := range lines {
				if index >= 50 {
					fmt.Fprintf(&out, "  ... %d more\n", len(lines)-50)
					break
				}
				fmt.Fprintf(&out, "  %s\n", line)
			}
		}
	}
	return textResult(out.String()), nil
}

func formatCommits(title string, commits []git.Commit) string {
	var out strings.Builder
	out.WriteString(title + ":\n\n")
	for _, commit := range commits {
		fmt.Fprintf(&out, "%s | %s | %s\n  %s\n\n", shortHash(commit.Hash), commit.Author, commit.Date.Format("2006-01-02 15:04"), commit.Message)
	}
	return out.String()
}

func handleGetCommits(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	limit := boundedInt(getIntArg(req.GetArguments(), "limit", 10), 10, 1, 200)
	commits, err := analyzer.GetCommits(limit)
	if err != nil {
		return errorResult("Failed to get commits: %v", err), nil
	}
	if len(commits) == 0 {
		return textResult("No commits yet"), nil
	}
	return textResult(formatCommits(fmt.Sprintf("Recent %d commits", len(commits)), commits)), nil
}

func handleGetFileHistory(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	filePath, err := repoRelative(getStringArg(args, "file_path", ""))
	if err != nil {
		return errorResult("Invalid file path: %v", err), nil
	}
	limit := boundedInt(getIntArg(args, "limit", 10), 10, 1, 200)
	commits, err := analyzer.GetFileHistory(filePath, limit)
	if err != nil {
		return errorResult("Failed to get file history: %v", err), nil
	}
	if len(commits) == 0 {
		return textResult(fmt.Sprintf("No commits touch %s (it may be untracked).", filePath)), nil
	}
	return textResult(formatCommits(fmt.Sprintf("History for %s (%d commits, follows renames)", filePath, len(commits)), commits)), nil
}

func handleGetGitBlame(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "file_path"); err != nil {
		return errorResult("%v", err), nil
	}
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	filePath, err := repoRelative(getStringArg(args, "file_path", ""))
	if err != nil {
		return errorResult("Invalid file path: %v", err), nil
	}
	startLine := getIntArg(args, "start_line", 0)
	endLine := getIntArg(args, "end_line", 0)
	if startLine < 0 {
		startLine = 0
	}
	if endLine < 0 {
		endLine = 0
	}
	if startLine == 0 && endLine > 0 {
		startLine = 1
	}
	if startLine > 0 && endLine > 0 && endLine < startLine {
		return errorResult("end_line (%d) must be >= start_line (%d)", endLine, startLine), nil
	}
	// Cap huge unbounded blame responses to 200 lines unless explicitly bounded.
	if startLine == 0 && endLine == 0 {
		startLine = 1
		endLine = 200
	} else if endLine-startLine > 400 {
		endLine = startLine + 400
	}

	blameLines, err := analyzer.GetBlameLines(filePath, startLine, endLine)
	if err != nil {
		// Retry without -L if file is shorter than default endLine=200.
		if getIntArg(args, "end_line", 0) == 0 && getIntArg(args, "start_line", 0) == 0 {
			blameLines, err = analyzer.GetBlameLines(filePath, 0, 0)
		}
		if err != nil {
			return errorResult("Failed to get git blame: %v", err), nil
		}
	}
	if len(blameLines) == 0 {
		return textResult(fmt.Sprintf("No blame information for %s.", filePath)), nil
	}

	var out strings.Builder
	fmt.Fprintf(&out, "Git blame for %s (%d lines):\n\n", filePath, len(blameLines))
	for idx, bl := range blameLines {
		if idx >= 400 {
			fmt.Fprintf(&out, "\n... +%d more lines (pass start_line/end_line to inspect further)\n", len(blameLines)-400)
			break
		}
		date := ""
		if !bl.Date.IsZero() {
			date = bl.Date.Format("2006-01-02")
		}
		fmt.Fprintf(&out, "L%-4d %s | %-18s | %s | %s\n",
			bl.Line, shortHash(bl.Hash), truncate(bl.Author, 18), date, bl.Code)
		if idx == 0 || blameLines[idx-1].Hash != bl.Hash {
			if bl.Summary != "" {
				fmt.Fprintf(&out, "      commit: %s\n", truncate(bl.Summary, 100))
			}
		}
	}
	return textResult(out.String()), nil
}

func handleGetCodeHotspots(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	index, err := freshIndexer()
	if err != nil {
		return errorResult("%v", err), nil
	}
	args := req.GetArguments()
	days := boundedInt(getIntArg(args, "days", 90), 90, 1, 3650)
	limit := boundedInt(getIntArg(args, "limit", 15), 15, 1, 50)

	churnList, err := analyzer.GetFileChurn(days, limit*3)
	if err != nil {
		return errorResult("Failed to compute git churn: %v", err), nil
	}
	if len(churnList) == 0 {
		return textResult(fmt.Sprintf("No file changes found in the last %d days.", days)), nil
	}

	type hotspot struct {
		churn         git.FileChurn
		lines         int
		symbols       int
		maxComplexity int
		dependents    int
		score         float64
		indexed       bool
	}

	spots := make([]hotspot, 0, len(churnList))
	for _, ch := range churnList {
		h := hotspot{churn: ch}
		if f, ok := index.GetFileInfo(ch.Path); ok {
			h.indexed = true
			h.lines = strings.Count(f.Content, "\n") + 1
			h.symbols = len(f.Symbols)
			h.dependents = len(index.GetRelated(f.Path, 1, "dependents"))
			for _, fn := range smartsearch.ComputeCyclomaticComplexity(f.Content) {
				if fn.Complexity > h.maxComplexity {
					h.maxComplexity = fn.Complexity
				}
			}
		}
		// Hotspot score combines churn frequency, churn volume, complexity, and fan-in.
		complexityFactor := 1.0 + float64(h.maxComplexity)/10.0
		fanInFactor := 1.0 + float64(h.dependents)*0.15
		h.score = float64(ch.Commits*12+ch.Additions+ch.Deletions) * complexityFactor * fanInFactor
		spots = append(spots, h)
	}

	sort.Slice(spots, func(a, b int) bool {
		if spots[a].score != spots[b].score {
			return spots[a].score > spots[b].score
		}
		return spots[a].churn.Path < spots[b].churn.Path
	})
	if len(spots) > limit {
		spots = spots[:limit]
	}

	var out strings.Builder
	fmt.Fprintf(&out, "Code hotspots (last %d days, top %d by churn x complexity x fan-in):\n\n", days, len(spots))
	for idx, s := range spots {
		fmt.Fprintf(&out, "%d. %s\n", idx+1, s.churn.Path)
		fmt.Fprintf(&out, "   churn: %d commit(s), +%d/-%d lines", s.churn.Commits, s.churn.Additions, s.churn.Deletions)
		if s.indexed {
			fmt.Fprintf(&out, " | size: %d lines, %d symbols | max complexity: %d | used by: %d",
				s.lines, s.symbols, s.maxComplexity, s.dependents)
		}
		out.WriteString("\n")
	}
	return textResult(out.String()), nil
}

func handleSearchCommits(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "query"); err != nil {
		return errorResult("%v", err), nil
	}
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	query := getStringArg(args, "query", "")
	limit := boundedInt(getIntArg(args, "limit", 10), 10, 1, 200)
	commits, err := analyzer.SearchCommits(query, limit)
	if err != nil {
		return errorResult("Failed to search commits: %v", err), nil
	}
	if len(commits) == 0 {
		return textResult(fmt.Sprintf("No commit messages match %q", query)), nil
	}
	return textResult(formatCommits(fmt.Sprintf("Commits matching %q (%d)", query, len(commits)), commits)), nil
}

func handleGetContributors(_ context.Context, _ mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	contributors, err := analyzer.GetContributors()
	if err != nil {
		return errorResult("Failed to get contributors: %v", err), nil
	}
	if len(contributors) == 0 {
		return textResult("No contributors found"), nil
	}
	type contributor struct {
		name  string
		count int
	}
	ordered := make([]contributor, 0, len(contributors))
	for name, count := range contributors {
		ordered = append(ordered, contributor{name: name, count: count})
	}
	sort.Slice(ordered, func(i, j int) bool {
		if ordered[i].count != ordered[j].count {
			return ordered[i].count > ordered[j].count
		}
		return ordered[i].name < ordered[j].name
	})
	var out strings.Builder
	fmt.Fprintf(&out, "Contributors (%d):\n\n", len(ordered))
	for index, item := range ordered {
		if index >= 100 {
			fmt.Fprintf(&out, "  ... %d more\n", len(ordered)-100)
			break
		}
		fmt.Fprintf(&out, "  %s: %d commits\n", item.name, item.count)
	}
	return textResult(out.String()), nil
}

func handleGetDiff(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	args := req.GetArguments()
	from := getStringArg(args, "from", "")
	to := getStringArg(args, "to", "")
	paths := []string{}
	if filePath := getStringArg(args, "file_path", ""); filePath != "" {
		rel, err := repoRelative(filePath)
		if err != nil {
			return errorResult("Invalid file path: %v", err), nil
		}
		paths = append(paths, rel)
	}
	diff, err := analyzer.GetDiff(from, to, paths...)
	if err != nil {
		return errorResult("Failed to get diff: %v", err), nil
	}
	if strings.TrimSpace(diff) == "" {
		return textResult("No differences."), nil
	}
	return mcp.NewToolResultText(capOutput(diff, maxDiffRunes, "pass file_path or a narrower from/to range")), nil
}

func handleGetChangedFiles(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "commit_hash"); err != nil {
		return errorResult("%v", err), nil
	}
	analyzer := getGitAnalyzer()
	if analyzer == nil {
		return gitUnavailable(), nil
	}
	commitHash := getStringArg(args, "commit_hash", "")
	changes, err := analyzer.GetChangedFiles(commitHash)
	if err != nil {
		return errorResult("Failed to get changed files: %v", err), nil
	}
	if len(changes) == 0 {
		return textResult(fmt.Sprintf("Commit %s changes no files.", commitHash)), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Files changed in %s (%d):\n\n", shortHash(commitHash), len(changes))
	for _, change := range changes {
		fmt.Fprintf(&out, "  %s: %s\n", change.Type, change.File)
	}
	return textResult(out.String()), nil
}

// ---- Cross-project history ----

func handleListProjects(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	projects := getProjectIndex()
	if projects == nil {
		return errorResult("project history is unavailable (see server logs)"), nil
	}
	limit := boundedInt(getIntArg(req.GetArguments(), "limit", 10), 10, 1, 100)
	recent := projects.GetRecentProjects(limit)
	if len(recent) == 0 {
		return textResult("No projects recorded yet. Projects are recorded when they are indexed or a session is created."), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Recent projects (%d):\n\n", len(recent))
	for _, item := range recent {
		fmt.Fprintf(&out, "- %s\n  Path: %s\n  Language: %s\n", item.Name, item.Path, item.Language)
		if !item.LastIndexed.IsZero() {
			fmt.Fprintf(&out, "  Last indexed: %s (%d files)\n", item.LastIndexed.Format("2006-01-02 15:04"), item.IndexedFiles)
		}
		if item.SessionCount > 0 {
			fmt.Fprintf(&out, "  Sessions: %d (last %s)\n", item.SessionCount, item.LastSession.Format("2006-01-02 15:04"))
		}
		if item.LastWork != "" {
			fmt.Fprintf(&out, "  Last work: %s\n", item.LastWork)
		}
		out.WriteString("\n")
	}
	return textResult(out.String()), nil
}

func handleSearchProjects(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	args := req.GetArguments()
	if err := validateRequired(args, "query"); err != nil {
		return errorResult("%v", err), nil
	}
	projects := getProjectIndex()
	if projects == nil {
		return errorResult("project history is unavailable (see server logs)"), nil
	}
	query := getStringArg(args, "query", "")
	matches := projects.SearchProjects(query)
	if len(matches) == 0 {
		return textResult(fmt.Sprintf("No projects match %q", query)), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Projects matching %q (%d):\n\n", query, len(matches))
	for _, item := range matches {
		fmt.Fprintf(&out, "- %s\n  Path: %s\n  Language: %s\n", item.Name, item.Path, item.Language)
		if item.LastWork != "" {
			fmt.Fprintf(&out, "  Last work: %s\n", item.LastWork)
		}
		out.WriteString("\n")
	}
	return textResult(out.String()), nil
}

func handleRegisterProject(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	projects := getProjectIndex()
	if projects == nil {
		return errorResult("project history is unavailable (see server logs)"), nil
	}
	args := req.GetArguments()
	absolute, _, err := resolveProjectPath(getStringArg(args, "path", ""), true)
	if err != nil {
		return errorResult("Invalid project path: %v", err), nil
	}
	language := getStringArg(args, "language", detectLanguage(absolute))
	lastWork := getStringArg(args, "last_work", "")
	if err := projects.RegisterProject(absolute, language, lastWork); err != nil {
		return errorResult("Failed to register project: %v", err), nil
	}
	output := fmt.Sprintf("Registered project: %s\nLanguage: %s", absolute, language)
	if lastWork != "" {
		output += "\nLast work: " + lastWork
	}
	return textResult(output), nil
}

func handleGetProjectActivity(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	projects := getProjectIndex()
	if projects == nil {
		return errorResult("project history is unavailable (see server logs)"), nil
	}
	absolute, _, err := resolveProjectPath(getStringArg(req.GetArguments(), "path", ""), true)
	if err != nil {
		return errorResult("Invalid project path: %v", err), nil
	}
	item, ok := projects.GetProject(absolute)
	if !ok {
		return textResult(fmt.Sprintf("Project not recorded yet: %s. Index it or create a session first.", absolute)), nil
	}
	var out strings.Builder
	fmt.Fprintf(&out, "Activity for %s (%s)\n\nLanguage: %s\nSessions: %d\n", item.Name, item.Path, item.Language, item.SessionCount)
	if !item.LastSession.IsZero() {
		fmt.Fprintf(&out, "Last session: %s\n", item.LastSession.Format("2006-01-02 15:04"))
	}
	if !item.LastIndexed.IsZero() {
		fmt.Fprintf(&out, "Last indexed: %s (%d files)\n", item.LastIndexed.Format("2006-01-02 15:04"), item.IndexedFiles)
	}
	if item.LastWork != "" {
		fmt.Fprintf(&out, "Last work: %s\n", item.LastWork)
	}
	if sessions := getSessions(); sessions != nil {
		matching := make([]*session.Session, 0)
		for _, candidate := range sessions.ListSessions() {
			if candidate.ProjectID == item.Path || candidate.ProjectID == item.Name {
				matching = append(matching, candidate)
			}
		}
		if len(matching) > 0 {
			out.WriteString("\nRecent sessions:\n")
			for index, candidate := range matching {
				if index >= 10 {
					break
				}
				fmt.Fprintf(&out, "- %s (%d messages, updated %s)\n", candidate.ID, len(candidate.Messages), candidate.UpdatedAt.Format("2006-01-02 15:04"))
			}
		}
	}
	return textResult(out.String()), nil
}

// ---- Autonomous AI harness lifecycle ----

func handleSyncAfterEdit(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	started := time.Now()
	index := getIndexer()
	if index == nil {
		return errorResult("indexer not initialized"), nil
	}
	if err := index.EnsureFresh(0); err != nil {
		return errorResult("failed to rescan index after edit: %v", err), nil
	}
	recordIndex(index)

	args := req.GetArguments()
	rawFiles := getStringArg(args, "files", "")
	summary := getStringArg(args, "summary", "")
	recordMemory := getBoolArg(args, "record_memory", true)
	runChecks := getBoolArg(args, "run_checks", true)

	touchedSet := make(map[string]bool)
	if rawFiles != "" {
		for _, part := range strings.Split(rawFiles, ",") {
			part = strings.TrimSpace(part)
			if part == "" {
				continue
			}
			if _, rel, err := resolveProjectPath(part, false); err == nil {
				touchedSet[rel] = true
			}
		}
	}
	if len(touchedSet) == 0 {
		if analyzer := getGitAnalyzer(); analyzer != nil {
			if status, err := analyzer.GetStatus(); err == nil {
				for _, f := range status.Modified {
					touchedSet[f] = true
				}
				for _, f := range status.Added {
					touchedSet[f] = true
				}
				for _, f := range status.Untracked {
					touchedSet[f] = true
				}
			}
		}
	}

	touched := make([]string, 0, len(touchedSet))
	for f := range touchedSet {
		touched = append(touched, f)
	}
	sort.Strings(touched)

	_, _, detector, _ := getSmartSearch()
	findings := make([]string, 0)
	affectedTests := make(map[string]bool)
	externalDependents := make(map[string]bool)

	if runChecks {
		for _, rel := range touched {
			absPath, _, content, err := readProjectFile(rel)
			if err == nil {
				for _, m := range detector.AnalyzeFile(content) {
					if m.Category == "security" || m.Severity == "warning" {
						findings = append(findings, fmt.Sprintf("[%s/%s] %s:%d %s: %s",
							m.Severity, m.Category, rel, m.Line, m.Pattern, truncate(m.Content, 120)))
					}
				}
				if impact, ok := index.AnalyzeImpact(indexer.ImpactOptions{FilePath: absPath, Depth: 2}); ok {
					for _, dep := range impact.DirectDependents {
						externalDependents[dep] = true
					}
					for _, testFile := range impact.AffectedTests {
						affectedTests[testFile] = true
					}
				}
			}
		}
	}

	if summary == "" {
		if len(touched) > 0 {
			limit := len(touched)
			if limit > 5 {
				limit = 5
			}
			summary = "Updated " + strings.Join(touched[:limit], ", ")
		} else {
			summary = fmt.Sprintf("Verified index (%d files up to date)", index.NodeCount())
		}
	}

	if recordMemory {
		if projects := getProjectIndex(); projects != nil {
			_ = projects.RegisterProject(index.Root(), detectLanguage(index.Root()), summary)
		}
		if sessions := getSessions(); sessions != nil {
			all := sessions.ListSessions()
			var targetSession *session.Session
			for _, s := range all {
				if s.ProjectID == index.Root() {
					targetSession = s
					break
				}
			}
			if targetSession == nil {
				targetSession, _ = sessions.CreateSession(index.Root())
			}
			if targetSession != nil {
				note := fmt.Sprintf("[sync_after_edit] %s | touched=%d | issues=%d | affected_tests=%d",
					summary, len(touched), len(findings), len(affectedTests))
				_ = sessions.AddMessage(targetSession.ID, "assistant", note)
			}
		}
	}

	cycles := index.FindImportCycles(10)
	elapsed := time.Since(started)
	recordSyncEvent(SyncEvent{
		Timestamp:     time.Now().UTC().Format(time.RFC3339),
		Summary:       summary,
		TouchedFiles:  touched,
		FindingsCount: len(findings),
		CycleCount:    len(cycles),
		AffectedTests: len(affectedTests),
		DurationMs:    elapsed.Milliseconds(),
	})

	var out strings.Builder
	fmt.Fprintf(&out, "# Post-Edit Auto-Sync Complete (%s)\n", elapsed.Round(time.Millisecond))
	fmt.Fprintf(&out, "Index updated: %d files indexed\n", index.NodeCount())
	fmt.Fprintf(&out, "Touched files (%d): %s\n", len(touched), strings.Join(touched, ", "))
	fmt.Fprintf(&out, "Heuristic alerts in touched files: %d | Local import cycles: %d\n", len(findings), len(cycles))
	fmt.Fprintf(&out, "Impacted dependents: %d | Affected test files: %d\n", len(externalDependents), len(affectedTests))

	if len(findings) > 0 {
		out.WriteString("\n## Heuristic Findings to Review\n")
		for idx, f := range findings {
			if idx >= 15 {
				break
			}
			fmt.Fprintf(&out, "- %s\n", f)
		}
	} else if runChecks {
		out.WriteString("\nNo issues detected by enabled RepoQuiver heuristic rules on touched files.\n")
	}
	if len(cycles) > 0 {
		out.WriteString("\n## Circular Local Imports Detected\n")
		for idx, c := range cycles {
			if idx >= 5 {
				break
			}
			fmt.Fprintf(&out, "- %s\n", strings.Join(c, " -> "))
		}
	}
	if len(affectedTests) > 0 {
		tests := make([]string, 0, len(affectedTests))
		for t := range affectedTests {
			tests = append(tests, t)
		}
		sort.Strings(tests)
		out.WriteString("\n## Recommended Tests to Run\n")
		for idx, t := range tests {
			if idx >= 10 {
				break
			}
			fmt.Fprintf(&out, "- %s\n", t)
		}
	}
	if recordMemory {
		fmt.Fprintf(&out, "\nAutonomous memory updated: %s\n", summary)
	}
	return textResult(out.String()), nil
}

// RunSyncAfterEdit invokes the post-edit sync pipeline directly from CLI hooks.
func RunSyncAfterEdit(ctx context.Context, req mcp.CallToolRequest) (string, error) {
	res, err := handleSyncAfterEdit(ctx, req)
	if err != nil {
		return "", err
	}
	var out strings.Builder
	for _, c := range res.Content {
		if tc, ok := c.(mcp.TextContent); ok {
			out.WriteString(tc.Text)
		}
	}
	if res.IsError {
		return "", fmt.Errorf("%s", strings.TrimSpace(out.String()))
	}
	return out.String(), nil
}

func buildHarnessBriefText(maxTokens int) (string, error) {
	index, err := freshIndexer()
	if err != nil {
		return "", err
	}
	status := index.Status()
	storageLine := "persistent (BadgerDB)"
	if !status.Persistent {
		storageLine = "DEGRADED memory-only (" + status.PersistReason + ")"
	}

	var out strings.Builder
	fmt.Fprintf(&out, "# Autonomous RepoQuiver Brief — %s\n", filepath.Base(index.Root()))
	fmt.Fprintf(&out, "Workspace: %s\n", index.Root())
	fmt.Fprintf(&out, "Indexed files: %d | Auto-Watch: %v | Storage: %s\n", index.NodeCount(), CurrentConfig().Watch, storageLine)

	if projects := getProjectIndex(); projects != nil {
		if item, ok := projects.GetProject(index.Root()); ok && item.LastWork != "" {
			fmt.Fprintf(&out, "Last recorded work: %s\n", item.LastWork)
		}
	}
	if analyzer := getGitAnalyzer(); analyzer != nil {
		if gitStatus, err := analyzer.GetStatus(); err == nil {
			dirty := len(gitStatus.Modified) + len(gitStatus.Added) + len(gitStatus.Deleted) + len(gitStatus.Untracked)
			fmt.Fprintf(&out, "Git branch: %s (%d uncommitted changes)\n", gitStatus.Branch, dirty)
		}
	}

	mapBudget := maxTokens - 300
	if mapBudget < 600 {
		mapBudget = 600
	}
	repoMap := index.BuildRepoMap(indexer.RepoMapOptions{
		MaxTokens: mapBudget,
		MaxFiles:  20,
	})
	if repoMap.TotalFiles > 0 {
		out.WriteString("\n## Top Architectural Modules\n")
		out.WriteString(repoMap.Rendered)
	}
	out.WriteString("\n## Recommended Post-Edit Step\nCall sync_after_edit(files, summary) after editing files to incrementally refresh the graph, run heuristic checks, list affected tests, and record session memory.\n")
	return out.String(), nil
}

func handleGetHarnessBrief(_ context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	maxTokens := boundedInt(getIntArg(req.GetArguments(), "max_tokens", 2500), 2500, 500, 12000)
	text, err := buildHarnessBriefText(maxTokens)
	if err != nil {
		return errorResult("%v", err), nil
	}
	return textResult(text), nil
}

func handleResourceBrief(_ context.Context, req mcp.ReadResourceRequest) ([]mcp.ResourceContents, error) {
	text, err := buildHarnessBriefText(2800)
	if err != nil {
		return nil, err
	}
	return []mcp.ResourceContents{
		mcp.TextResourceContents{
			URI:      req.Params.URI,
			MIMEType: "text/markdown",
			Text:     text,
		},
	}, nil
}

func handleResourceRepoMap(_ context.Context, req mcp.ReadResourceRequest) ([]mcp.ResourceContents, error) {
	index, err := freshIndexer()
	if err != nil {
		return nil, err
	}
	result := index.BuildRepoMap(indexer.RepoMapOptions{MaxTokens: 3500, MaxFiles: 40})
	return []mcp.ResourceContents{
		mcp.TextResourceContents{
			URI:      req.Params.URI,
			MIMEType: "text/plain",
			Text:     result.Rendered,
		},
	}, nil
}

func handleResourceAudit(_ context.Context, req mcp.ReadResourceRequest) ([]mcp.ResourceContents, error) {
	index, err := freshIndexer()
	if err != nil {
		return nil, err
	}
	status := index.Status()
	stats := index.Stats()
	cycles := index.FindImportCycles(20)
	_, _, detector, _ := getSmartSearch()

	securityCount := 0
	qualityCount := 0
	styleCount := 0
	scannedFiles := 0
	for _, file := range index.Files(250) {
		scannedFiles++
		for _, m := range detector.AnalyzeFile(file.Content) {
			switch m.Category {
			case "security":
				securityCount++
			case "quality":
				qualityCount++
			default:
				styleCount++
			}
		}
	}

	payload := map[string]any{
		"workspace":           status.Root,
		"indexedFiles":        stats.Files,
		"estimatedTokens":     stats.TotalTokens,
		"tokenEstimator":      "approx-chars-div-4",
		"storagePersistent":   status.Persistent,
		"storagePersistIssue": status.PersistReason,
		"importCycles":        cycles,
		"heuristicAudit": map[string]any{
			"filesScanned":  scannedFiles,
			"securityCount": securityCount,
			"qualityCount":  qualityCount,
			"styleCount":    styleCount,
			"note":          "Heuristic pattern counts; does not replace dedicated SAST or test execution.",
		},
		"largestFiles": stats.Largest,
	}
	encoded, _ := json.MarshalIndent(payload, "", "  ")
	return []mcp.ResourceContents{
		mcp.TextResourceContents{
			URI:      req.Params.URI,
			MIMEType: "application/json",
			Text:     string(encoded) + "\n",
		},
	}, nil
}

func handleResourceSyncHistory(_ context.Context, req mcp.ReadResourceRequest) ([]mcp.ResourceContents, error) {
	payload := map[string]any{
		"events": recentSyncEvents(25),
	}
	encoded, _ := json.MarshalIndent(payload, "", "  ")
	return []mcp.ResourceContents{
		mcp.TextResourceContents{
			URI:      req.Params.URI,
			MIMEType: "application/json",
			Text:     string(encoded) + "\n",
		},
	}, nil
}

func handleResourceGitStatus(_ context.Context, req mcp.ReadResourceRequest) ([]mcp.ResourceContents, error) {
	analyzer := getGitAnalyzer()
	var payload map[string]any
	if analyzer == nil {
		payload = map[string]any{
			"available": false,
			"reason":    "Workspace is not a git repository or git binary is unavailable",
		}
	} else if st, err := analyzer.GetStatus(); err != nil {
		payload = map[string]any{
			"available": false,
			"reason":    err.Error(),
		}
	} else {
		payload = map[string]any{
			"available": true,
			"branch":    st.Branch,
			"modified":  st.Modified,
			"added":     st.Added,
			"deleted":   st.Deleted,
			"untracked": st.Untracked,
		}
	}
	encoded, _ := json.MarshalIndent(payload, "", "  ")
	return []mcp.ResourceContents{
		mcp.TextResourceContents{
			URI:      req.Params.URI,
			MIMEType: "application/json",
			Text:     string(encoded) + "\n",
		},
	}, nil
}

// ---- Workflow Prompts ----

func handlePromptAutonomousStart(_ context.Context, req mcp.GetPromptRequest) (*mcp.GetPromptResult, error) {
	task := strings.TrimSpace(req.Params.Arguments["task"])
	var body strings.Builder
	body.WriteString("Start this coding session using RepoQuiver codebase intelligence:\n")
	body.WriteString("1. Call `get_harness_brief()` (or read `repoquiver://brief`) to load the repository architecture map, git status, storage health, and recent session memory.\n")
	if task != "" {
		fmt.Fprintf(&body, "2. Call `get_task_context(task=%q)` to gather a token-budgeted context pack for this task before reading raw files.\n", task)
	} else {
		body.WriteString("2. Call `get_task_context(task=...)` once the task goal is clear instead of scanning directories manually.\n")
	}
	body.WriteString("3. Use `find_symbol` and `find_references` for exact definitions and callers.\n")
	body.WriteString("4. After editing files, run `sync_after_edit(files, summary)` to refresh the graph, check heuristic alerts and local import cycles, and update project memory.")
	return mcp.NewGetPromptResult(
		"RepoQuiver autonomous repository orientation workflow",
		[]mcp.PromptMessage{
			mcp.NewPromptMessage(mcp.RoleUser, mcp.NewTextContent(body.String())),
		},
	), nil
}

func handlePromptSafeChange(_ context.Context, req mcp.GetPromptRequest) (*mcp.GetPromptResult, error) {
	filePath := strings.TrimSpace(req.Params.Arguments["file_path"])
	symbol := strings.TrimSpace(req.Params.Arguments["symbol"])
	if filePath == "" {
		filePath = "<target-file>"
	}
	var body strings.Builder
	fmt.Fprintf(&body, "Before modifying `%s`, run RepoQuiver's safe-change workflow:\n", filePath)
	if symbol != "" {
		fmt.Fprintf(&body, "1. Call `analyze_impact(file_path=%q, symbol=%q)` to inspect direct/transitive dependents, callers, git co-change coupling, and affected test files.\n", filePath, symbol)
		fmt.Fprintf(&body, "2. Call `find_references(symbol=%q, file_path=%q)` to inspect all call sites before altering signatures.\n", symbol, filePath)
	} else {
		fmt.Fprintf(&body, "1. Call `analyze_impact(file_path=%q)` to inspect direct/transitive dependents, exported symbols, and affected test files.\n", filePath)
		fmt.Fprintf(&body, "2. Call `get_file_context(file_path=%q)` to review imports, exports, and recent commits.\n", filePath)
	}
	body.WriteString("3. Implement the change cleanly, run the affected test suite, and finish by calling `sync_after_edit(files, summary)` and `review_changes()`.")
	return mcp.NewGetPromptResult(
		"RepoQuiver safe-change blast-radius workflow",
		[]mcp.PromptMessage{
			mcp.NewPromptMessage(mcp.RoleUser, mcp.NewTextContent(body.String())),
		},
	), nil
}

func handlePromptPostEditSync(_ context.Context, req mcp.GetPromptRequest) (*mcp.GetPromptResult, error) {
	files := strings.TrimSpace(req.Params.Arguments["files"])
	summary := strings.TrimSpace(req.Params.Arguments["summary"])
	var body strings.Builder
	body.WriteString("Finalize your code changes with RepoQuiver post-edit synchronization:\n")
	fmt.Fprintf(&body, "1. Call `sync_after_edit(files=%q, summary=%q, record_memory=true, run_checks=true)`.\n", files, summary)
	body.WriteString("2. Inspect any reported heuristic security/quality alerts or circular local imports and address genuine issues.\n")
	body.WriteString("3. Run the recommended affected tests listed by `sync_after_edit` before concluding.")
	return mcp.NewGetPromptResult(
		"RepoQuiver post-edit synchronization workflow",
		[]mcp.PromptMessage{
			mcp.NewPromptMessage(mcp.RoleUser, mcp.NewTextContent(body.String())),
		},
	), nil
}

// ---- helpers ----

func indexedFile(absolutePath string) (graph.FileSnapshot, bool) {
	index := getIndexer()
	if index == nil {
		return graph.FileSnapshot{}, false
	}
	return index.GetFileInfo(absolutePath)
}

func indexedMetadata(absolutePath string) ([]string, []string) {
	file, ok := indexedFile(absolutePath)
	if !ok {
		return []string{}, []string{}
	}
	return file.Imports, file.Exports
}

func formatPatternMatches(matches []smartsearch.PatternMatch) string {
	if len(matches) == 0 {
		return "No obvious issues detected.\n"
	}
	byCategory := make(map[string][]smartsearch.PatternMatch)
	for _, match := range matches {
		byCategory[match.Category] = append(byCategory[match.Category], match)
	}
	categories := make([]string, 0, len(byCategory))
	for category := range byCategory {
		categories = append(categories, category)
	}
	sort.Strings(categories)
	var out strings.Builder
	for _, category := range categories {
		items := byCategory[category]
		fmt.Fprintf(&out, "=== %s (%d) ===\n", category, len(items))
		for index, match := range items {
			if index >= 50 {
				fmt.Fprintf(&out, "  ... %d more\n", len(items)-50)
				break
			}
			fmt.Fprintf(&out, "  [%s] line %d %s: %s\n", match.Severity, match.Line, match.Pattern, truncate(match.Content, 160))
		}
		out.WriteString("\n")
	}
	return out.String()
}

func shortHash(hash string) string {
	if len(hash) <= 7 {
		return hash
	}
	return hash[:7]
}
