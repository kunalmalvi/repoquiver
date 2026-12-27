package indexer

import (
	"context"
	"fmt"
	"path"
	"slices"
	"strings"
	"time"

	"github.com/kunalmalvi/repoquiver/internal/graph"
	"github.com/kunalmalvi/repoquiver/internal/lsp"
	"github.com/kunalmalvi/repoquiver/internal/parser"
)

// ReferenceProvider answers reference queries with language knowledge, as
// language servers do.
type ReferenceProvider interface {
	// Server names what answers for a language, or "" if nothing does.
	// It returns an error saying why a supported server cannot be used.
	Server(language string) (string, error)
	References(ctx context.Context, language string, at lsp.Position, files map[string]string) ([]lsp.Position, error)
}

// SetReferenceProvider makes FindReferences type-aware where the provider can
// answer. Call it before serving queries.
func (i *Indexer) SetReferenceProvider(p ReferenceProvider) { i.precise = p }

const (
	// preciseTimeout covers a server loading a project for the first time.
	preciseTimeout = 60 * time.Second
	// maxPreciseDefinitions bounds the queries for a common name.
	maxPreciseDefinitions = 8
)

type definition struct {
	file  graph.FileSnapshot
	line  int
	label string
}

type refineRequest struct {
	name, parent, defFile, scope string
	includeTests                 bool
}

// fileHits are the matches in one file.
type fileHits struct {
	filePath string
	priority int
	defs     []ReferenceHit
	refs     []ReferenceHit
	tests    []ReferenceHit
	// unconfirmed are name matches that a server did not report.
	unconfirmed []ReferenceHit
}

func definitionsOf(files []graph.FileSnapshot, request refineRequest) []definition {
	out := []definition{}
	labels := map[string]int{}
	for _, f := range files {
		if request.defFile != "" && f.Path != request.defFile {
			continue
		}
		for _, s := range f.Symbols {
			if s.Name != request.name || (request.parent != "" && s.Parent != request.parent) {
				continue
			}
			label := s.Name
			if s.Parent != "" {
				label = s.Parent + "." + s.Name
			}
			labels[label]++
			out = append(out, definition{file: f, line: s.Location.Line, label: label})
		}
	}
	for n := range out {
		if labels[out[n].label] > 1 {
			out[n].label += " (" + path.Base(out[n].file.Path) + ")"
		}
	}
	return out
}

// codeLines are a file's lines with comments and literals blanked when known.
func codeLines(f graph.FileSnapshot) (raw, code []string) {
	content := strings.ReplaceAll(f.Content, "\r\n", "\n")
	raw = strings.Split(content, "\n")
	if f.Lexed {
		return raw, strings.Split(parser.BlankSpans(content, f.NonCode), "\n")
	}
	return raw, raw
}

// refine replaces name matches with type-aware usages for every language whose
// server can answer. It returns the servers used and notes for the reader;
// where a server cannot answer, the name matches stay.
func (i *Indexer) refine(ctx context.Context, files []graph.FileSnapshot, bucket []fileHits, request refineRequest) (engines, notes []string) {
	if i.precise == nil {
		return nil, nil
	}
	definitions := definitionsOf(files, request)
	if len(definitions) == 0 {
		return nil, nil
	}
	if len(definitions) > maxPreciseDefinitions {
		return nil, []string{fmt.Sprintf("%d definitions share this name; pass file_path or Type.name for type-aware results.", len(definitions))}
	}
	if ctx == nil {
		ctx = context.Background()
	}
	ctx, cancel := context.WithTimeout(ctx, preciseTimeout)
	defer cancel()

	hashes := make(map[string]string, len(files))
	position := make(map[string]int, len(files))
	for n, f := range files {
		hashes[f.Path], position[f.Path] = f.Hash, n
	}
	type usage struct {
		at    lsp.Position
		label string
	}
	found := map[string][]usage{} // by server
	failed := map[string]error{}
	servers := map[string]string{} // language to server
	server := func(language string) string {
		if _, ok := servers[language]; !ok {
			name, err := i.precise.Server(language)
			if note := ""; err != nil {
				note = fmt.Sprintf("%v; those files are matched by name.", err)
				if !slices.Contains(notes, note) {
					notes = append(notes, note)
				}
			}
			servers[language] = name
		}
		return servers[language]
	}
	asked := []string{}
	for _, d := range definitions {
		name := server(d.file.Language)
		if name == "" || failed[name] != nil {
			continue
		}
		_, code := codeLines(d.file)
		if d.line < 1 || d.line > len(code) {
			continue
		}
		column := declaredColumn(code[d.line-1], request.name)
		if column < 0 {
			continue
		}
		if !slices.Contains(asked, name) {
			asked = append(asked, name)
		}
		positions, err := i.precise.References(ctx, d.file.Language,
			lsp.Position{Path: d.file.Path, Line: d.line, Column: column, Name: request.name}, hashes)
		if err != nil {
			failed[name] = err
			continue
		}
		for _, p := range positions {
			found[name] = append(found[name], usage{p, d.label})
		}
	}

	for _, name := range asked {
		switch {
		case failed[name] != nil:
			notes = append(notes, fmt.Sprintf("%s could not answer (%v); those files are matched by name.", name, failed[name]))
		case len(found[name]) == 0:
			notes = append(notes, fmt.Sprintf("%s found no usages; matches in its files are by name only.", name))
		default:
			engines = append(engines, name)
		}
	}
	if len(engines) == 0 {
		return nil, notes
	}

	// A server only sees what its project settings include, so name matches it
	// did not report are listed separately, never dropped. Declarations of the
	// name are not usages.
	confirmed := map[lsp.Position]bool{}
	for _, name := range engines {
		for _, u := range found[name] {
			confirmed[lsp.Position{Path: u.at.Path, Line: u.at.Line}] = true
		}
	}
	for n := range bucket {
		if bucket[n].filePath == "" || !slices.Contains(engines, server(files[n].Language)) {
			continue
		}
		declared := map[int]bool{}
		for _, s := range files[n].Symbols {
			if s.Name == request.name {
				declared[s.Location.Line] = true
			}
		}
		for _, hit := range append(bucket[n].refs, bucket[n].tests...) {
			if !declared[hit.Line] && !confirmed[lsp.Position{Path: hit.FilePath, Line: hit.Line}] {
				bucket[n].unconfirmed = append(bucket[n].unconfirmed, hit)
			}
		}
		bucket[n].refs, bucket[n].tests = nil, nil
	}
	seen := map[lsp.Position]bool{}
	lines := map[int][2][]string{}
	for _, name := range engines {
		for _, u := range found[name] {
			n, indexed := position[u.at.Path]
			if !indexed || seen[u.at] {
				continue
			}
			seen[u.at] = true
			f := files[n]
			isTest := isTestPath(f.Path)
			if (isTest && !request.includeTests) || !inScope(f.Path, request.scope) {
				continue
			}
			if _, ok := lines[n]; !ok {
				raw, code := codeLines(f)
				lines[n] = [2][]string{raw, code}
			}
			raw, code := lines[n][0], lines[n][1]
			if u.at.Line > len(raw) || u.at.Column > len(code[u.at.Line-1]) {
				continue
			}
			hit := ReferenceHit{
				FilePath: f.Path, Line: u.at.Line, Column: u.at.Column + 1,
				Kind: classifyReference(code[u.at.Line-1], u.at.Column, request.name),
				Text: snippet(raw[u.at.Line-1]), IsTest: isTest,
			}
			if sym, ok := EnclosingSymbol(f, u.at.Line); ok {
				hit.EnclosingSymbol = sym.QualifiedName()
			}
			if len(definitions) > 1 {
				hit.Target = u.label
			}
			if bucket[n].filePath == "" {
				bucket[n] = fileHits{filePath: f.Path, priority: 2}
			}
			if isTest {
				bucket[n].tests = append(bucket[n].tests, hit)
			} else {
				bucket[n].refs = append(bucket[n].refs, hit)
			}
		}
	}
	return engines, notes
}

// declaredColumn finds the declared name on a definition line. In
// `func (e *Error) Error()` that is the one followed by a parameter list, not
// the receiver type.
func declaredColumn(line, name string) int {
	first, generic := -1, -1
	for from := 0; from < len(line); {
		at := findIdentifierOccurrence(line[from:], name)
		if at < 0 {
			break
		}
		at += from
		from = at + len(name)
		if first < 0 {
			first = at
		}
		rest := strings.TrimLeft(line[from:], " \t")
		if strings.HasPrefix(rest, "(") {
			return at
		}
		if generic < 0 && (strings.HasPrefix(rest, "[") || strings.HasPrefix(rest, "<")) {
			generic = at
		}
	}
	if generic >= 0 {
		return generic
	}
	return first
}
