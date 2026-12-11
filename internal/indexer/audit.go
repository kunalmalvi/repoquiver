package indexer

import (
	"sort"
	"strings"

	"github.com/kunalmalvi/repoquiver/internal/graph"
)

type importCycleCache struct {
	graph     *graph.Graph
	limit     int
	truncated bool
	cycles    [][]string
}

// FindImportCycles detects directed circular dependencies in the local import
// graph using deterministic DFS. Each returned slice starts and ends with the
// canonically smallest node in the cycle (e.g. ["a.go", "b.go", "a.go"]).
func (i *Indexer) FindImportCycles(maxCycles int) [][]string {
	if maxCycles <= 0 {
		maxCycles = 25
	}

	g := i.currentGraph()
	i.graphMu.RLock()
	cached := i.cycleCache
	i.graphMu.RUnlock()
	if cached != nil && cached.graph == g && (!cached.truncated || cached.limit >= maxCycles) {
		return cloneCycles(cached.cycles, maxCycles)
	}

	files := g.Snapshot().Files
	adj := make(map[string][]string, len(files))
	nodes := make([]string, 0, len(files))
	for _, f := range files {
		nodes = append(nodes, f.Path)
		if len(f.Resolved) > 0 {
			deps := make([]string, len(f.Resolved))
			copy(deps, f.Resolved)
			sort.Strings(deps)
			adj[f.Path] = deps
		}
	}
	sort.Strings(nodes)

	const (
		unvisited = 0
		visiting  = 1
		visited   = 2
	)
	color := make(map[string]int, len(nodes))
	stack := make([]string, 0, 16)
	stackPos := make(map[string]int, 16)
	seen := make(map[string]bool)
	cycles := make([][]string, 0)

	var dfs func(u string)
	dfs = func(u string) {
		if len(cycles) >= maxCycles {
			return
		}
		color[u] = visiting
		stackPos[u] = len(stack)
		stack = append(stack, u)

		for _, v := range adj[u] {
			if len(cycles) >= maxCycles {
				break
			}
			switch color[v] {
			case visiting:
				pos, ok := stackPos[v]
				if !ok {
					continue
				}
				raw := append([]string(nil), stack[pos:]...)
				canon := canonicalizeCycle(raw)
				key := strings.Join(canon, "->")
				if !seen[key] {
					seen[key] = true
					cycles = append(cycles, append(canon, canon[0]))
				}
			case unvisited:
				dfs(v)
			}
		}

		stack = stack[:len(stack)-1]
		delete(stackPos, u)
		color[u] = visited
	}

	for _, n := range nodes {
		if len(cycles) >= maxCycles {
			break
		}
		if color[n] == unvisited {
			dfs(n)
		}
	}

	entry := &importCycleCache{
		graph:     g,
		limit:     maxCycles,
		truncated: len(cycles) >= maxCycles,
		cycles:    cycles,
	}
	i.graphMu.Lock()
	if i.graph == g {
		i.cycleCache = entry
	}
	i.graphMu.Unlock()

	return cloneCycles(cycles, maxCycles)
}

func cloneCycles(cycles [][]string, maxCycles int) [][]string {
	n := len(cycles)
	if maxCycles > 0 && n > maxCycles {
		n = maxCycles
	}
	out := make([][]string, n)
	for idx := 0; idx < n; idx++ {
		out[idx] = append([]string(nil), cycles[idx]...)
	}
	return out
}

func canonicalizeCycle(nodes []string) []string {
	if len(nodes) <= 1 {
		return nodes
	}
	minIdx := 0
	for i := 1; i < len(nodes); i++ {
		if nodes[i] < nodes[minIdx] {
			minIdx = i
		}
	}
	out := make([]string, len(nodes))
	for i := range nodes {
		out[i] = nodes[(minIdx+i)%len(nodes)]
	}
	return out
}
