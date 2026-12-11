package indexer

import (
	"fmt"
	"math"
	"sort"
	"strings"

	"github.com/kunalmalvi/repoquiver/internal/graph"
)

// RepoMapOptions configures PageRank-ranked repository map generation.
type RepoMapOptions struct {
	Scope      string
	MaxTokens  int
	MaxFiles   int
	FocusFiles []string // optional files to personalize PageRank toward
}

// RepoMapEntry is one ranked file in the architectural map.
type RepoMapEntry struct {
	Path          string
	Language      string
	Rank          float64
	Dependents    int
	Dependencies  int
	Symbols       []graph.Symbol
	OmittedSyms   int
}

// RepoMapResult holds the rendered architectural map and metadata.
type RepoMapResult struct {
	TotalFiles int
	ShownFiles int
	UsedTokens int
	Budget     int
	Entries    []RepoMapEntry
	Rendered   string
}

type repoRankCache struct {
	graph  *graph.Graph
	scored []RepoMapEntry
}

// BuildRepoMap computes PageRank centrality over the local import graph and
// renders a compact, token-budgeted skeleton of the repository's key files and
// public signatures.
func (i *Indexer) BuildRepoMap(opts RepoMapOptions) RepoMapResult {
	budget := opts.MaxTokens
	if budget <= 0 {
		budget = 3000
	}
	if budget > 30000 {
		budget = 30000
	}
	maxFiles := opts.MaxFiles
	if maxFiles <= 0 {
		maxFiles = 40
	}
	if maxFiles > 150 {
		maxFiles = 150
	}

	scope := ""
	if strings.TrimSpace(opts.Scope) != "" {
		if rel, err := i.ResolvePath(opts.Scope); err == nil && rel != "." {
			scope = rel
		}
	}

	g := i.currentGraph()
	var scored []RepoMapEntry
	if scope == "" && len(opts.FocusFiles) == 0 {
		i.graphMu.RLock()
		if i.rankCache != nil && i.rankCache.graph == g {
			scored = i.rankCache.scored
		}
		i.graphMu.RUnlock()
	}

	if scored == nil {
		allFiles := g.Snapshot().Files
		files := make([]graph.FileSnapshot, 0, len(allFiles))
		fileSet := make(map[string]int, len(allFiles))
		for _, f := range allFiles {
			if !inScope(f.Path, scope) {
				continue
			}
			fileSet[f.Path] = len(files)
			files = append(files, f)
		}
		if len(files) == 0 {
			return RepoMapResult{TotalFiles: 0, Budget: budget}
		}

		// Build personalization vector if focus files were provided.
		focusSet := make(map[string]bool)
		for _, fp := range opts.FocusFiles {
			if rel, err := i.ResolvePath(fp); err == nil {
				if _, ok := fileSet[rel]; ok {
					focusSet[rel] = true
				}
			}
		}

		ranks, depCounts := computeFilePageRank(files, fileSet, focusSet)

		scored = make([]RepoMapEntry, 0, len(files))
		for idx, f := range files {
			rank := ranks[idx]
			// Slight down-rank for test files and generated files in architectural map.
			if isTestPath(f.Path) {
				rank *= 0.35
			}
			if IsGenerated(f.Content) {
				rank *= 0.1
			}
			// Boost files that actually define exported APIs.
			exportedCount := 0
			for _, s := range f.Symbols {
				if s.Exported {
					exportedCount++
				}
			}
			rank *= 1.0 + math.Min(float64(exportedCount)*0.04, 0.6)

			syms := selectMapSymbols(f.Symbols, 14)
			omitted := 0
			if len(f.Symbols) > len(syms) {
				omitted = len(f.Symbols) - len(syms)
			}
			scored = append(scored, RepoMapEntry{
				Path:         f.Path,
				Language:     f.Language,
				Rank:         rank,
				Dependents:   depCounts[f.Path],
				Dependencies: len(f.Resolved),
				Symbols:      syms,
				OmittedSyms:  omitted,
			})
		}

		sort.Slice(scored, func(a, b int) bool {
			if scored[a].Rank != scored[b].Rank {
				return scored[a].Rank > scored[b].Rank
			}
			return scored[a].Path < scored[b].Path
		})

		if scope == "" && len(focusSet) == 0 {
			i.graphMu.Lock()
			if i.graph == g {
				i.rankCache = &repoRankCache{graph: g, scored: scored}
			}
			i.graphMu.Unlock()
		}
	}

	result := RepoMapResult{TotalFiles: len(scored), Budget: budget}
	if len(scored) == 0 {
		return result
	}

	var out strings.Builder
	scopeLabel := "project"
	if scope != "" {
		scopeLabel = scope
	}
	header := fmt.Sprintf("# Repository Map (%s — %d indexed files, ranked by architectural centrality)\n\n", scopeLabel, len(scored))
	out.WriteString(header)
	used := EstimateTokens(header)

	for _, entry := range scored {
		if len(result.Entries) >= maxFiles {
			break
		}
		block := renderMapEntry(entry)
		tokens := EstimateTokens(block)
		if used+tokens > budget && len(result.Entries) > 0 {
			// Try a compact version (top 5 symbols) before stopping.
			compact := entry
			if len(compact.Symbols) > 5 {
				compact.OmittedSyms += len(compact.Symbols) - 5
				compact.Symbols = compact.Symbols[:5]
			}
			block = renderMapEntry(compact)
			tokens = EstimateTokens(block)
			if used+tokens > budget {
				break
			}
			entry = compact
		}
		out.WriteString(block)
		used += tokens
		result.Entries = append(result.Entries, entry)
	}
	result.ShownFiles = len(result.Entries)
	result.UsedTokens = used
	if result.ShownFiles < result.TotalFiles {
		fmt.Fprintf(&out, "\n... %d additional files omitted (raise max_tokens or narrow scope).\n", result.TotalFiles-result.ShownFiles)
	}
	result.Rendered = out.String()
	return result
}

func computeFilePageRank(files []graph.FileSnapshot, fileSet map[string]int, focusSet map[string]bool) ([]float64, map[string]int) {
	n := len(files)
	const damping = 0.85
	const iterations = 20
	const tolerance = 1e-6

	outgoing := make([][]int, n)
	depCounts := make(map[string]int, n)
	for idx, f := range files {
		for _, dep := range f.Resolved {
			if target, ok := fileSet[dep]; ok && target != idx {
				outgoing[idx] = append(outgoing[idx], target)
				depCounts[dep]++
			}
		}
	}

	personalization := make([]float64, n)
	if len(focusSet) > 0 {
		focusShare := 0.7 / float64(len(focusSet))
		baseShare := 0.3 / float64(n)
		for idx, f := range files {
			personalization[idx] = baseShare
			if focusSet[f.Path] {
				personalization[idx] += focusShare
			}
		}
	} else {
		uniform := 1.0 / float64(n)
		for idx := range personalization {
			personalization[idx] = uniform
		}
	}

	ranks := make([]float64, n)
	copy(ranks, personalization)
	next := make([]float64, n)

	for iter := 0; iter < iterations; iter++ {
		dangling := 0.0
		for idx := range next {
			next[idx] = (1.0 - damping) * personalization[idx]
		}
		for idx, targets := range outgoing {
			if len(targets) == 0 {
				dangling += ranks[idx]
				continue
			}
			share := damping * ranks[idx] / float64(len(targets))
			for _, t := range targets {
				next[t] += share
			}
		}
		if dangling > 0 {
			for idx := range next {
				next[idx] += damping * dangling * personalization[idx]
			}
		}
		diff := 0.0
		for idx := range next {
			diff += math.Abs(next[idx] - ranks[idx])
		}
		ranks, next = next, ranks
		if diff < tolerance {
			break
		}
	}
	return ranks, depCounts
}

func selectMapSymbols(symbols []graph.Symbol, max int) []graph.Symbol {
	if len(symbols) <= max {
		return append([]graph.Symbol(nil), symbols...)
	}
	// Prefer exported symbols and top-level types/functions first, keeping file order.
	type rankedSym struct {
		idx   int
		prio  int
		sym   graph.Symbol
	}
	ranked := make([]rankedSym, len(symbols))
	for idx, s := range symbols {
		prio := 1
		if s.Exported {
			prio += 4
		}
		switch s.Type {
		case "interface", "trait", "protocol", "struct", "class", "service":
			prio += 3
		case "function", "method", "rpc":
			prio += 2
		}
		ranked[idx] = rankedSym{idx: idx, prio: prio, sym: s}
	}
	sort.Slice(ranked, func(a, b int) bool {
		if ranked[a].prio != ranked[b].prio {
			return ranked[a].prio > ranked[b].prio
		}
		return ranked[a].idx < ranked[b].idx
	})
	chosen := ranked[:max]
	sort.Slice(chosen, func(a, b int) bool { return chosen[a].idx < chosen[b].idx })
	out := make([]graph.Symbol, len(chosen))
	for i, c := range chosen {
		out[i] = c.sym
	}
	return out
}

func renderMapEntry(entry RepoMapEntry) string {
	var out strings.Builder
	fmt.Fprintf(&out, "%s [%s | used by %d, imports %d]\n",
		entry.Path, LanguageName(entry.Language), entry.Dependents, entry.Dependencies)
	for _, sym := range entry.Symbols {
		loc := fmt.Sprintf("L%d", sym.Location.Line)
		if sym.Location.EndLine > sym.Location.Line {
			loc = fmt.Sprintf("L%d-%d", sym.Location.Line, sym.Location.EndLine)
		}
		if sym.Signature != "" {
			fmt.Fprintf(&out, "  %s (%s)\n", sym.Signature, loc)
		} else {
			fmt.Fprintf(&out, "  %s %s (%s)\n", sym.Type, sym.QualifiedName(), loc)
		}
	}
	if entry.OmittedSyms > 0 {
		fmt.Fprintf(&out, "  ... +%d more symbols\n", entry.OmittedSyms)
	}
	return out.String()
}
