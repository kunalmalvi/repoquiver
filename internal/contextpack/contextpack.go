// Package contextpack assembles the most relevant code for a task into a
// single, token-budgeted block of text that an AI assistant can read in one
// call.
package contextpack

import (
	"fmt"
	"path"
	"sort"
	"strings"

	"github.com/kunalmalvi/repoquiver/internal/graph"
	"github.com/kunalmalvi/repoquiver/internal/indexer"
)

const (
	DefaultBudget   = 8000
	MaxBudget       = 100000
	DefaultMaxFiles = 12
	// fileOverhead approximates the tokens spent on a file's header and fence.
	fileOverhead   = 25
	excerptRadius  = 12
	maxOutlineSyms = 60
	minExcerpt     = 150
	maxSymbolSnap  = 80
)

// Request describes the task to assemble context for.
type Request struct {
	Task string
	// Anchor is an optional file the task is centered on. It is always
	// included first, and its imports and importers are boosted.
	Anchor       string
	Scope        string
	ExcludeTests bool
	Budget       int
	MaxFiles     int
	ExtraTerms   []indexer.WeightedTerm
}

// Mode says how much of a file was included.
type Mode string

const (
	ModeFull    Mode = "full"
	ModeExcerpt Mode = "excerpt"
	ModeOutline Mode = "outline"
)

// Entry is one file in the assembled context.
type Entry struct {
	Path      string
	Reason    string
	Mode      Mode
	Tokens    int
	Body      string
	Lang      string
	DependsOn []string
}

// Result is the assembled context.
type Result struct {
	Task      string
	Budget    int
	Used      int
	Entries   []Entry
	Omitted   []string
	Candidate int
}

type candidate struct {
	file   graph.FileSnapshot
	score  float64
	reason string
	hit    indexer.SearchResult
}

// Build ranks files for the task and packs them into the budget: full
// content for the best matches while it fits, symbol-boundary-aware excerpts
// around matching lines when a file is too large, and signature-rich outlines
// after that.
func Build(idx *indexer.Indexer, req Request) (Result, error) {
	budget := req.Budget
	if budget <= 0 {
		budget = DefaultBudget
	}
	if budget > MaxBudget {
		budget = MaxBudget
	}
	maxFiles := req.MaxFiles
	if maxFiles <= 0 {
		maxFiles = DefaultMaxFiles
	}
	result := Result{Task: req.Task, Budget: budget}

	candidates, err := rank(idx, req, maxFiles*3)
	if err != nil {
		return result, err
	}
	result.Candidate = len(candidates)

	remaining := budget
	// One large file's excerpts may not crowd out every other file.
	excerptCap := budget * 2 / 5
	if excerptCap < minExcerpt*2 {
		excerptCap = minExcerpt * 2
	}
	for _, item := range candidates {
		if len(result.Entries) >= maxFiles {
			result.Omitted = append(result.Omitted, item.file.Path)
			continue
		}
		entry, ok := pack(item, remaining, excerptCap)
		if !ok {
			result.Omitted = append(result.Omitted, item.file.Path)
			continue
		}
		remaining -= entry.Tokens + fileOverhead
		result.Used += entry.Tokens + fileOverhead
		result.Entries = append(result.Entries, entry)
	}

	// Populate local import links between included entries.
	included := make(map[string]bool, len(result.Entries))
	for _, entry := range result.Entries {
		included[entry.Path] = true
	}
	for i := range result.Entries {
		file, ok := idx.GetFileInfo(result.Entries[i].Path)
		if !ok {
			continue
		}
		for _, dep := range file.Resolved {
			if included[dep] && dep != result.Entries[i].Path {
				result.Entries[i].DependsOn = append(result.Entries[i].DependsOn, dep)
			}
		}
		sort.Strings(result.Entries[i].DependsOn)
	}
	return result, nil
}

func rank(idx *indexer.Indexer, req Request, limit int) ([]candidate, error) {
	scopeRel := ""
	if strings.TrimSpace(req.Scope) != "" {
		resolved, err := idx.ResolvePath(req.Scope)
		if err != nil {
			return nil, err
		}
		if resolved != "." {
			scopeRel = resolved
		}
	}

	hits := []indexer.SearchResult{}
	if strings.TrimSpace(req.Task) != "" {
		hits = idx.Search(indexer.SearchOptions{
			Query:      req.Task,
			Scope:      req.Scope,
			Limit:      limit,
			ExtraTerms: req.ExtraTerms,
			MaxLines:   6,
		})
	}
	byPath := make(map[string]*candidate)
	order := make([]string, 0)
	top := 1.0
	if len(hits) > 0 && hits[0].Score > 0 {
		top = hits[0].Score
	}

	inScope := func(rel string) bool {
		if scopeRel == "" {
			return true
		}
		return rel == scopeRel || strings.HasPrefix(rel, scopeRel+"/")
	}

	add := func(rel string, score float64, reason string, hit *indexer.SearchResult, force bool) {
		if !force {
			if !inScope(rel) {
				return
			}
			if req.ExcludeTests && isTestPath(rel) {
				return
			}
		}
		if existing, ok := byPath[rel]; ok {
			existing.score += score
			if hit != nil && existing.hit.FilePath == "" {
				existing.hit = *hit
			}
			if !strings.Contains(existing.reason, reason) {
				existing.reason += "; " + reason
			}
			return
		}
		file, ok := idx.GetFileInfo(rel)
		if !ok {
			return
		}
		item := &candidate{file: file, score: score, reason: reason}
		if hit != nil {
			item.hit = *hit
		}
		byPath[rel] = item
		order = append(order, rel)
	}

	for index := range hits {
		hit := hits[index]
		add(hit.FilePath, hit.Score, "matches "+strings.Join(limitTerms(hit.Terms, 4), ", "), &hit, false)
	}

	// 1-hop graph expansion from the top 3 search hits pulls in critical
	// local dependencies and callers that may not repeat the prompt words.
	expandLimit := 3
	if len(hits) < expandLimit {
		expandLimit = len(hits)
	}
	for i := 0; i < expandLimit; i++ {
		hit := hits[i]
		if req.ExcludeTests && isTestPath(hit.FilePath) {
			continue
		}
		related := idx.GetRelated(hit.FilePath, 1, "both")
		for _, rel := range related {
			reason := "dependency of " + hit.FilePath
			if rel.Type == "dependent" {
				reason = "used by " + hit.FilePath
			}
			add(rel.FilePath, hit.Score*0.35, reason, nil, false)
		}
	}

	if strings.TrimSpace(req.Anchor) != "" {
		anchor, err := idx.ResolvePath(req.Anchor)
		if err != nil {
			return nil, err
		}
		if _, ok := idx.GetFileInfo(anchor); !ok {
			return nil, fmt.Errorf("anchor file is not indexed: %s", req.Anchor)
		}
		add(anchor, top*3+10, "anchor file", nil, true)
		for _, related := range idx.GetRelated(anchor, 1, "both") {
			reason := "imported by the anchor file"
			if related.Type == "dependent" {
				reason = "imports the anchor file"
			}
			add(related.FilePath, top*0.6, reason, nil, false)
		}
	}

	candidates := make([]candidate, 0, len(order))
	for _, rel := range order {
		candidates = append(candidates, *byPath[rel])
	}
	sort.SliceStable(candidates, func(a, b int) bool {
		if candidates[a].score != candidates[b].score {
			return candidates[a].score > candidates[b].score
		}
		return candidates[a].file.Path < candidates[b].file.Path
	})
	if len(candidates) > limit {
		candidates = candidates[:limit]
	}
	return candidates, nil
}

func pack(item candidate, remaining, excerptCap int) (Entry, bool) {
	entry := Entry{Path: item.file.Path, Reason: item.reason, Lang: fenceLanguage(item.file.Path)}
	available := remaining - fileOverhead
	if available <= 0 {
		return entry, false
	}
	content := strings.TrimRight(item.file.Content, "\n")
	if tokens := indexer.EstimateTokens(content); tokens <= available {
		entry.Mode, entry.Body, entry.Tokens = ModeFull, content, tokens
		return entry, true
	}
	excerptBudget := available
	if excerptBudget > excerptCap {
		excerptBudget = excerptCap
	}
	if excerptBudget >= minExcerpt && len(item.hit.Lines) > 0 {
		if excerpt := buildExcerpt(item.file, content, item.hit.Lines, excerptBudget); excerpt != "" {
			entry.Mode, entry.Body, entry.Tokens = ModeExcerpt, excerpt, indexer.EstimateTokens(excerpt)
			return entry, true
		}
	}
	outline := buildOutline(item.file)
	if tokens := indexer.EstimateTokens(outline); outline != "" && tokens <= available {
		entry.Mode, entry.Body, entry.Tokens = ModeOutline, outline, tokens
		return entry, true
	}
	return entry, false
}

// buildExcerpt snaps windows around matching lines to their enclosing symbol
// boundaries when the symbol fits cleanly, prepends a brief file header when
// room allows, merges overlaps, and stops before exceeding the budget.
func buildExcerpt(file graph.FileSnapshot, content string, matches []indexer.LineMatch, budget int) string {
	lines := strings.Split(content, "\n")
	type window struct {
		start int
		end   int
		label string
	}
	windows := make([]window, 0, len(matches))
	for _, match := range matches {
		start := match.Line - 1 - excerptRadius
		end := match.Line - 1 + excerptRadius
		label := ""

		if sym, ok := indexer.EnclosingSymbol(file, match.Line); ok {
			symStart := sym.Location.Line - 1
			symEnd := sym.Location.EndLine - 1
			if symEnd < symStart {
				symEnd = symStart
			}
			span := symEnd - symStart + 1
			if span > 0 && span <= maxSymbolSnap {
				start = symStart - 2
				end = symEnd
				label = sym.Type + " " + sym.QualifiedName()
			} else {
				label = sym.Type + " " + sym.QualifiedName()
			}
		}

		if start < 0 {
			start = 0
		}
		if end >= len(lines) {
			end = len(lines) - 1
		}
		windows = append(windows, window{start: start, end: end, label: label})
	}
	sort.Slice(windows, func(a, b int) bool { return windows[a].start < windows[b].start })
	merged := make([]window, 0, len(windows))
	for _, current := range windows {
		if len(merged) > 0 && current.start <= merged[len(merged)-1].end+1 {
			if current.end > merged[len(merged)-1].end {
				merged[len(merged)-1].end = current.end
			}
			if merged[len(merged)-1].label == "" {
				merged[len(merged)-1].label = current.label
			}
			continue
		}
		merged = append(merged, current)
	}

	var out strings.Builder
	used := 0

	// Prepend package/import header if the first match is further down in the file.
	if len(merged) > 0 && merged[0].start > 15 {
		headerEnd := 11
		if len(file.Symbols) > 0 && file.Symbols[0].Location.Line-2 < headerEnd && file.Symbols[0].Location.Line > 2 {
			headerEnd = file.Symbols[0].Location.Line - 2
		}
		if headerEnd >= len(lines) {
			headerEnd = len(lines) - 1
		}
		if headerEnd >= 0 {
			var header strings.Builder
			fmt.Fprintf(&header, "// ... lines 1-%d (header)\n", headerEnd+1)
			for i := 0; i <= headerEnd; i++ {
				header.WriteString(lines[i])
				header.WriteByte('\n')
			}
			tokens := indexer.EstimateTokens(header.String())
			// Only spend header tokens if plenty of room remains for actual matches.
			if tokens < budget/4 {
				out.WriteString(header.String())
				used += tokens
			}
		}
	}

	for _, current := range merged {
		var block strings.Builder
		if current.label != "" {
			fmt.Fprintf(&block, "// ... lines %d-%d (%s)\n", current.start+1, current.end+1, current.label)
		} else {
			fmt.Fprintf(&block, "// ... lines %d-%d\n", current.start+1, current.end+1)
		}
		for index := current.start; index <= current.end; index++ {
			block.WriteString(lines[index])
			block.WriteByte('\n')
		}
		tokens := indexer.EstimateTokens(block.String())
		if used+tokens > budget {
			// If nothing has been written yet and this single symbol block
			// exceeded budget, fall back to a tighter line window around the match.
			if used == 0 && current.end-current.start > excerptRadius*2 {
				mid := (current.start + current.end) / 2
				s := mid - excerptRadius
				if s < current.start {
					s = current.start
				}
				e := mid + excerptRadius
				if e > current.end {
					e = current.end
				}
				var tight strings.Builder
				fmt.Fprintf(&tight, "// ... lines %d-%d\n", s+1, e+1)
				for idx := s; idx <= e; idx++ {
					tight.WriteString(lines[idx])
					tight.WriteByte('\n')
				}
				if t := indexer.EstimateTokens(tight.String()); t <= budget {
					out.WriteString(tight.String())
					used += t
				}
			}
			break
		}
		out.WriteString(block.String())
		used += tokens
	}
	return strings.TrimRight(out.String(), "\n")
}

func buildOutline(file graph.FileSnapshot) string {
	if len(file.Symbols) == 0 {
		return ""
	}
	var out strings.Builder
	out.WriteString("// outline (file too large to include)\n")
	for index, symbol := range file.Symbols {
		if index >= maxOutlineSyms {
			fmt.Fprintf(&out, "// ... %d more symbols\n", len(file.Symbols)-maxOutlineSyms)
			break
		}
		loc := fmt.Sprintf("L%d", symbol.Location.Line)
		if symbol.Location.EndLine > symbol.Location.Line {
			loc = fmt.Sprintf("L%d-%d", symbol.Location.Line, symbol.Location.EndLine)
		}
		if symbol.Signature != "" {
			fmt.Fprintf(&out, "// %s: %s\n", loc, symbol.Signature)
		} else {
			fmt.Fprintf(&out, "// %s: %s %s\n", loc, symbol.Type, symbol.QualifiedName())
		}
	}
	return strings.TrimRight(out.String(), "\n")
}

// Render formats the result as Markdown.
func Render(result Result) string {
	var out strings.Builder
	fmt.Fprintf(&out, "# Context for: %s\n\n", result.Task)
	if len(result.Entries) == 0 {
		out.WriteString("No relevant indexed files were found. Try different keywords or pass an anchor file_path.\n")
		return out.String()
	}
	counts := map[Mode]int{}
	for _, entry := range result.Entries {
		counts[entry.Mode]++
	}
	fmt.Fprintf(&out, "~%d of %d tokens used: %d full, %d excerpts, %d outlines",
		result.Used, result.Budget, counts[ModeFull], counts[ModeExcerpt], counts[ModeOutline])
	if len(result.Omitted) > 0 {
		fmt.Fprintf(&out, "; %d more candidates omitted", len(result.Omitted))
	}
	out.WriteString(".\n\n")
	for index, entry := range result.Entries {
		line := fmt.Sprintf("%d. %s (%s, ~%d tokens) - %s", index+1, entry.Path, entry.Mode, entry.Tokens, entry.Reason)
		if len(entry.DependsOn) > 0 {
			line += fmt.Sprintf(" [imports: %s]", strings.Join(entry.DependsOn, ", "))
		}
		out.WriteString(line + "\n")
	}
	if len(result.Omitted) > 0 {
		shown := result.Omitted
		if len(shown) > 10 {
			shown = shown[:10]
		}
		fmt.Fprintf(&out, "\nAlso relevant (not included): %s\n", strings.Join(shown, ", "))
	}
	for _, entry := range result.Entries {
		fmt.Fprintf(&out, "\n## %s\n\n```%s\n%s\n```\n", entry.Path, entry.Lang, entry.Body)
	}
	return out.String()
}

func limitTerms(terms []string, max int) []string {
	if len(terms) > max {
		return terms[:max]
	}
	return terms
}

func isTestPath(filePath string) bool {
	lower := strings.ToLower(filePath)
	base := path.Base(lower)
	return strings.HasSuffix(base, "_test.go") ||
		strings.Contains(base, ".test.") ||
		strings.Contains(base, ".spec.") ||
		strings.HasPrefix(base, "test_") ||
		strings.HasSuffix(base, "_test.py") ||
		strings.HasSuffix(base, "_test.rs") ||
		strings.HasSuffix(base, "_spec.rb") ||
		strings.HasSuffix(base, "test.java") ||
		strings.HasSuffix(base, "tests.cs") ||
		strings.Contains(lower, "/__tests__/") ||
		strings.Contains(lower, "/tests/")
}

func fenceLanguage(filePath string) string {
	switch strings.ToLower(path.Ext(filePath)) {
	case ".go":
		return "go"
	case ".js", ".mjs", ".cjs":
		return "javascript"
	case ".jsx":
		return "jsx"
	case ".ts", ".mts", ".cts":
		return "typescript"
	case ".tsx":
		return "tsx"
	case ".py":
		return "python"
	case ".rs":
		return "rust"
	case ".java":
		return "java"
	case ".c", ".h":
		return "c"
	case ".cc", ".cpp", ".cxx", ".hpp", ".hh":
		return "cpp"
	case ".cs":
		return "csharp"
	case ".rb":
		return "ruby"
	case ".php":
		return "php"
	case ".kt", ".kts":
		return "kotlin"
	case ".swift":
		return "swift"
	case ".proto":
		return "protobuf"
	case ".graphql", ".gql":
		return "graphql"
	case ".sql":
		return "sql"
	default:
		return ""
	}
}
