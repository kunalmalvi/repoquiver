package indexer

import (
	"context"
	"path"
	"sort"
	"strings"
	"unicode"

	"github.com/kunalmalvi/repoquiver/internal/graph"
	"github.com/kunalmalvi/repoquiver/internal/parser"
)

// SymbolSearchOptions controls find_symbol queries.
type SymbolSearchOptions struct {
	Query        string
	Kind         string // optional: function, method, struct, class, interface, type, enum, trait, constant, ...
	Scope        string // optional directory or file
	Language     string // optional language filter
	ExportedOnly bool
	IncludeBody  bool
	Limit        int
}

// SymbolMatch is one matched symbol definition.
type SymbolMatch struct {
	FilePath  string
	Language  string
	Symbol    graph.Symbol
	Score     float64
	Body      string // populated when IncludeBody is true
	Truncated bool
}

const maxSymbolBodyLines = 120

// FindSymbols searches all indexed symbol definitions by name, qualified name
// (Parent.Method), or identifier parts.
func (i *Indexer) FindSymbols(opts SymbolSearchOptions) []SymbolMatch {
	query := strings.TrimSpace(opts.Query)
	if query == "" {
		return nil
	}
	limit := opts.Limit
	if limit <= 0 {
		limit = 20
	}
	if limit > 100 {
		limit = 100
	}
	scope := ""
	if strings.TrimSpace(opts.Scope) != "" {
		rel, err := i.ResolvePath(opts.Scope)
		if err != nil {
			return nil
		}
		if rel != "." {
			scope = rel
		}
	}
	langFilter := NormalizeLanguageFilter(opts.Language)
	kindFilter := strings.ToLower(strings.TrimSpace(opts.Kind))

	// Support Type.Method / Type::Method qualified lookups.
	parentQuery := ""
	nameQuery := query
	if sep := strings.LastIndex(query, "::"); sep >= 0 {
		parentQuery = strings.ToLower(strings.TrimSpace(query[:sep]))
		nameQuery = strings.TrimSpace(query[sep+2:])
	} else if dot := strings.LastIndex(query, "."); dot >= 0 {
		parentQuery = strings.ToLower(strings.TrimSpace(query[:dot]))
		nameQuery = strings.TrimSpace(query[dot+1:])
	}
	lowerQuery := strings.ToLower(nameQuery)
	squashedQuery := squash(nameQuery)
	queryParts := identifierParts(nameQuery)

	files := i.snapshotFiles()
	matches := make([]SymbolMatch, 0)
	for _, file := range files {
		if !inScope(file.Path, scope) {
			continue
		}
		if langFilter != "" && file.Language != langFilter {
			continue
		}
		testPenalty := 1.0
		if isTestPath(file.Path) {
			testPenalty = 0.85
		}
		for _, sym := range file.Symbols {
			if opts.ExportedOnly && !sym.Exported {
				continue
			}
			if kindFilter != "" && !matchesKind(sym.Type, kindFilter) {
				continue
			}
			if parentQuery != "" {
				lowerParent := strings.ToLower(sym.Parent)
				if lowerParent == "" || (!strings.Contains(lowerParent, parentQuery) && squash(lowerParent) != squash(parentQuery)) {
					continue
				}
			}
			score := scoreSymbolQuery(sym, nameQuery, lowerQuery, squashedQuery, queryParts)
			if score <= 0 {
				continue
			}
			if parentQuery != "" && strings.ToLower(sym.Parent) == parentQuery {
				score += 40
			}
			if sym.Exported {
				score += 3
			}
			score *= testPenalty
			matches = append(matches, SymbolMatch{
				FilePath: file.Path,
				Language: file.Language,
				Symbol:   sym,
				Score:    score,
			})
		}
	}

	sort.Slice(matches, func(a, b int) bool {
		if matches[a].Score != matches[b].Score {
			return matches[a].Score > matches[b].Score
		}
		if matches[a].FilePath != matches[b].FilePath {
			return matches[a].FilePath < matches[b].FilePath
		}
		return matches[a].Symbol.Location.Line < matches[b].Symbol.Location.Line
	})
	if len(matches) > limit {
		matches = matches[:limit]
	}

	if opts.IncludeBody && len(matches) > 0 {
		byPath := make(map[string]graph.FileSnapshot)
		for _, f := range files {
			byPath[f.Path] = f
		}
		for idx := range matches {
			if f, ok := byPath[matches[idx].FilePath]; ok {
				body, truncated := ExtractSymbolBody(f.Content, matches[idx].Symbol, maxSymbolBodyLines)
				matches[idx].Body = body
				matches[idx].Truncated = truncated
			}
		}
	}
	return matches
}

func matchesKind(symbolType, filter string) bool {
	st := strings.ToLower(symbolType)
	if st == filter {
		return true
	}
	switch filter {
	case "func", "function":
		return st == "function" || st == "async_function" || st == "method" || st == "async_method"
	case "method":
		return st == "method" || st == "async_method"
	case "type":
		return st == "type" || st == "struct" || st == "interface" || st == "class" || st == "enum" || st == "trait" || st == "record" || st == "protocol"
	case "const", "constant":
		return st == "constant"
	case "var", "variable":
		return st == "variable"
	}
	return strings.Contains(st, filter)
}

func scoreSymbolQuery(sym graph.Symbol, rawQuery, lowerQuery, squashedQuery string, queryParts []string) float64 {
	lowerName := strings.ToLower(sym.Name)
	lowerQual := strings.ToLower(sym.QualifiedName())
	switch {
	case sym.Name == rawQuery:
		return 100
	case lowerName == lowerQuery:
		return 92
	case lowerQual == lowerQuery:
		return 90
	case strings.HasPrefix(lowerName, lowerQuery):
		return 75 - float64(len(lowerName)-len(lowerQuery))*0.2
	case squashedQuery != "" && squash(sym.Name) == squashedQuery:
		return 70
	case strings.Contains(lowerName, lowerQuery):
		return 55 - float64(len(lowerName)-len(lowerQuery))*0.15
	}
	if len(queryParts) > 0 {
		symParts := make(map[string]bool)
		for _, p := range identifierParts(sym.QualifiedName()) {
			symParts[p] = true
			symParts[stem(p)] = true
		}
		matched := 0
		for _, qp := range queryParts {
			if symParts[qp] || symParts[stem(qp)] {
				matched++
			}
		}
		if matched == len(queryParts) {
			return 50 - float64(len(lowerName))*0.1
		}
		if matched > 0 && len(queryParts) > 1 && float64(matched)/float64(len(queryParts)) >= 0.6 {
			return 30 * float64(matched) / float64(len(queryParts))
		}
	}
	return 0
}

// ExtractSymbolBody extracts the source lines covering sym.Location.Line..EndLine.
func ExtractSymbolBody(content string, sym graph.Symbol, maxLines int) (string, bool) {
	lines := strings.Split(strings.ReplaceAll(content, "\r\n", "\n"), "\n")
	start := sym.Location.Line - 1
	if start < 0 || start >= len(lines) {
		return "", false
	}
	end := sym.Location.EndLine - 1
	if end < start {
		end = start
	}
	if end >= len(lines) {
		end = len(lines) - 1
	}
	truncated := false
	if maxLines > 0 && end-start+1 > maxLines {
		end = start + maxLines - 1
		truncated = true
	}
	return strings.Join(lines[start:end+1], "\n"), truncated
}

// EnclosingSymbol returns the tightest symbol containing line (1-based).
func EnclosingSymbol(file graph.FileSnapshot, line int) (graph.Symbol, bool) {
	bestSpan := 1<<30 - 1
	var best graph.Symbol
	found := false
	for _, sym := range file.Symbols {
		start := sym.Location.Line
		end := sym.Location.EndLine
		if end < start {
			end = start
		}
		if line >= start && line <= end {
			span := end - start
			// Prefer tighter (inner) symbol such as a method over its enclosing class.
			if !found || span < bestSpan {
				best = sym
				bestSpan = span
				found = true
			}
		}
	}
	return best, found
}

// SymbolsTouchingLines returns every symbol whose line range overlaps any
// [start, end] range (1-based inclusive).
func SymbolsTouchingLines(file graph.FileSnapshot, ranges [][2]int) []graph.Symbol {
	if len(ranges) == 0 || len(file.Symbols) == 0 {
		return nil
	}
	seen := make(map[int]bool)
	touched := make([]graph.Symbol, 0)
	for idx, sym := range file.Symbols {
		sStart := sym.Location.Line
		sEnd := sym.Location.EndLine
		if sEnd < sStart {
			sEnd = sStart
		}
		for _, r := range ranges {
			if sStart <= r[1] && sEnd >= r[0] {
				if !seen[idx] {
					seen[idx] = true
					touched = append(touched, sym)
				}
				break
			}
		}
	}
	return touched
}

// ReferenceOptions configures FindReferences.
type ReferenceOptions struct {
	Symbol       string
	FilePath     string // optional defining file to disambiguate & rank importers first
	Scope        string
	IncludeTests bool
	Limit        int
	Context      context.Context // bounds a server query; may be nil
	NamesOnly    bool            // do not ask language servers
}

// ReferenceHit is one occurrence of a symbol in a file.
type ReferenceHit struct {
	FilePath        string
	Line            int
	Column          int
	Kind            string // "definition", "call", "import", "reference"
	EnclosingSymbol string
	Text            string
	IsTest          bool
	Target          string // the definition used, when a server tells them apart
}

// ReferenceResult summarizes definitions and references across the project.
type ReferenceResult struct {
	Symbol      string
	Definitions []ReferenceHit
	References  []ReferenceHit
	TestRefs    []ReferenceHit
	TotalFiles  int
	TotalHits   int
	Truncated   bool
	Engines     []string // language servers that answered
	Notes       []string // why a server's answer is missing
	// Unconfirmed are name matches in a server's language that it did not
	// report, up to the limit; UnconfirmedTotal counts them all.
	Unconfirmed      []ReferenceHit
	UnconfirmedTotal int
}

// FindReferences locates word-boundary occurrences of a symbol across the
// entire indexed repository, skipping comments and string literals, classifying
// definitions vs call sites vs imports, and tagging each hit with its enclosing
// caller symbol.
func (i *Indexer) FindReferences(opts ReferenceOptions) ReferenceResult {
	raw := strings.TrimSpace(opts.Symbol)
	res := ReferenceResult{Symbol: raw}
	if raw == "" {
		return res
	}
	limit := opts.Limit
	if limit <= 0 {
		limit = 60
	}
	if limit > 300 {
		limit = 300
	}
	scope := ""
	if strings.TrimSpace(opts.Scope) != "" {
		rel, err := i.ResolvePath(opts.Scope)
		if err != nil {
			return res
		}
		if rel != "." {
			scope = rel
		}
	}
	defFile := ""
	if strings.TrimSpace(opts.FilePath) != "" {
		if rel, err := i.ResolvePath(opts.FilePath); err == nil && rel != "." {
			defFile = rel
		}
	}

	// Support qualified queries like Indexer.Search -> search for Search, prefer parent Indexer.
	targetName := raw
	targetParent := ""
	if sep := strings.LastIndex(raw, "::"); sep >= 0 {
		targetParent = strings.TrimSpace(raw[:sep])
		targetName = strings.TrimSpace(raw[sep+2:])
	} else if dot := strings.LastIndex(raw, "."); dot >= 0 {
		targetParent = strings.TrimSpace(raw[:dot])
		targetName = strings.TrimSpace(raw[dot+1:])
	}
	if targetName == "" {
		return res
	}

	files := i.snapshotFiles()
	// Build a set of files that directly depend on defFile (or defining files) for priority sorting.
	defFiles := make(map[string]bool)
	if defFile != "" {
		defFiles[defFile] = true
	} else {
		for _, f := range files {
			for _, sym := range f.Symbols {
				if sym.Name == targetName && (targetParent == "" || sym.Parent == targetParent) {
					defFiles[f.Path] = true
				}
			}
		}
	}
	importersOfDef := make(map[string]bool)
	for _, f := range files {
		for _, dep := range f.Resolved {
			if defFiles[dep] {
				importersOfDef[f.Path] = true
				break
			}
		}
	}

	bucket := make([]fileHits, len(files))
	parallelFor(len(files), func(idx int) {
		f := files[idx]
		if !inScope(f.Path, scope) {
			return
		}
		isTest := isTestPath(f.Path)
		if isTest && !opts.IncludeTests {
			return
		}
		if !strings.Contains(f.Content, targetName) {
			return
		}
		defLines := make(map[int]bool)
		for _, sym := range f.Symbols {
			if sym.Name == targetName && (targetParent == "" || sym.Parent == targetParent) {
				defLines[sym.Location.Line] = true
			}
		}

		prio := 1
		if defFiles[f.Path] {
			prio = 4
		} else if importersOfDef[f.Path] {
			prio = 3
		} else if !isTest {
			prio = 2
		}

		content := strings.ReplaceAll(f.Content, "\r\n", "\n")
		lines := strings.Split(content, "\n")
		mask := codeMask{language: f.Language}
		out := fileHits{filePath: f.Path, priority: prio}
		// The syntax tree knows exactly what is code; the line mask covers other
		// languages and files with syntax errors.
		var codeLines []string
		if f.Lexed {
			codeLines = strings.Split(parser.BlankSpans(content, f.NonCode), "\n")
		}
		for lineIdx, rawLine := range lines {
			lineNum := lineIdx + 1
			var cleaned string
			if lineIdx < len(codeLines) {
				cleaned = codeLines[lineIdx]
			} else {
				cleaned = mask.line(rawLine)
			}

			if defLines[lineNum] {
				out.defs = append(out.defs, ReferenceHit{
					FilePath: f.Path,
					Line:     lineNum,
					Column:   strings.Index(rawLine, targetName) + 1,
					Kind:     "definition",
					Text:     snippet(rawLine),
					IsTest:   isTest,
				})
				continue
			}

			col := findIdentifierOccurrence(cleaned, targetName)
			if col < 0 {
				continue
			}
			kind := classifyReference(cleaned, col, targetName)
			encName := ""
			if sym, ok := EnclosingSymbol(f, lineNum); ok {
				encName = sym.QualifiedName()
			}
			hit := ReferenceHit{
				FilePath:        f.Path,
				Line:            lineNum,
				Column:          col + 1,
				Kind:            kind,
				EnclosingSymbol: encName,
				Text:            snippet(rawLine),
				IsTest:          isTest,
			}
			if isTest {
				out.tests = append(out.tests, hit)
			} else {
				out.refs = append(out.refs, hit)
			}
		}
		bucket[idx] = out
	})

	if !opts.NamesOnly {
		res.Engines, res.Notes = i.refine(opts.Context, files, bucket, refineRequest{
			name: targetName, parent: targetParent, defFile: defFile, scope: scope, includeTests: opts.IncludeTests,
		})
	}

	sort.Slice(bucket, func(a, b int) bool {
		if bucket[a].priority != bucket[b].priority {
			return bucket[a].priority > bucket[b].priority
		}
		return bucket[a].filePath < bucket[b].filePath
	})

	touchedFiles := make(map[string]bool)
	for _, b := range bucket {
		res.UnconfirmedTotal += len(b.unconfirmed)
		for _, u := range b.unconfirmed {
			if len(res.Unconfirmed) < limit {
				res.Unconfirmed = append(res.Unconfirmed, u)
			}
		}
		if len(b.defs) == 0 && len(b.refs) == 0 && len(b.tests) == 0 {
			continue
		}
		touchedFiles[b.filePath] = true
		res.Definitions = append(res.Definitions, b.defs...)
		res.TotalHits += len(b.defs) + len(b.refs) + len(b.tests)
		for _, r := range b.refs {
			if len(res.References) < limit {
				res.References = append(res.References, r)
			} else {
				res.Truncated = true
			}
		}
		for _, t := range b.tests {
			if len(res.TestRefs) < limit/2+10 {
				res.TestRefs = append(res.TestRefs, t)
			} else {
				res.Truncated = true
			}
		}
	}
	res.TotalFiles = len(touchedFiles)
	return res
}

func findIdentifierOccurrence(line, ident string) int {
	offset := 0
	for {
		idx := strings.Index(line[offset:], ident)
		if idx < 0 {
			return -1
		}
		pos := offset + idx
		end := pos + len(ident)
		leftOK := pos == 0 || !isIdentChar(rune(line[pos-1]))
		rightOK := end >= len(line) || !isIdentChar(rune(line[end]))
		if leftOK && rightOK {
			return pos
		}
		offset = pos + 1
	}
}

func isIdentChar(r rune) bool {
	return unicode.IsLetter(r) || unicode.IsDigit(r) || r == '_'
}

func classifyReference(cleanedLine string, col int, ident string) string {
	trimmed := strings.TrimSpace(cleanedLine)
	if strings.HasPrefix(trimmed, "import ") || strings.HasPrefix(trimmed, "from ") || strings.HasPrefix(trimmed, "use ") || strings.HasPrefix(trimmed, "using ") {
		return "import"
	}
	after := col + len(ident)
	for after < len(cleanedLine) && (cleanedLine[after] == ' ' || cleanedLine[after] == '\t') {
		after++
	}
	if after < len(cleanedLine) && (cleanedLine[after] == '(' || cleanedLine[after] == '[' || cleanedLine[after] == '<') {
		// Check for generic call like foo<T>( or foo(
		if cleanedLine[after] == '(' {
			return "call"
		}
		if rest := cleanedLine[after:]; strings.Contains(rest, "(") {
			return "call"
		}
	}
	return "reference"
}

// codeMask blanks comments and string literals line by line, keeping column
// offsets, so identifier scanning sees only code. Code interpolated into JS
// templates and Python f-strings stays visible.
type codeMask struct {
	language string
	inBlock  bool
	frames   []maskFrame // open strings and interpolations, innermost last
}

type maskFrame struct {
	quote  string // closing delimiter of a string; "" for interpolated code
	interp string // what opens interpolated code inside the string
	raw    bool   // backslash does not escape
	depth  int    // braces open inside interpolated code
}

func (m *codeMask) line(line string) string {
	hashComment := m.language == "py" || m.language == "rb" || m.language == "graphql"
	dashComment := m.language == "sql"
	isJS := m.language == "js" || m.language == "ts"
	buf := []byte(line)
	index := 0
	blankTo := func(end int) {
		for ; index < end && index < len(buf); index++ {
			buf[index] = ' '
		}
	}
	for index < len(line) {
		rest := line[index:]
		if m.inBlock {
			if strings.HasPrefix(rest, "*/") {
				m.inBlock = false
				blankTo(index + 2)
			} else {
				blankTo(index + 1)
			}
			continue
		}
		var top *maskFrame
		if len(m.frames) > 0 {
			top = &m.frames[len(m.frames)-1]
		}
		if top != nil && top.quote != "" {
			switch {
			case rest[0] == '\\' && !top.raw:
				blankTo(index + 2)
			case strings.HasPrefix(rest, top.quote):
				blankTo(index + len(top.quote))
				m.frames = m.frames[:len(m.frames)-1]
			case top.interp == "{" && strings.HasPrefix(rest, "{{"):
				blankTo(index + 2)
			case top.interp != "" && strings.HasPrefix(rest, top.interp):
				blankTo(index + len(top.interp))
				m.frames = append(m.frames, maskFrame{})
			default:
				blankTo(index + 1)
			}
			continue
		}
		c := rest[0]
		if top != nil && c == '{' {
			top.depth++
		}
		if top != nil && c == '}' {
			if top.depth == 0 {
				blankTo(index + 1)
				m.frames = m.frames[:len(m.frames)-1]
				continue
			}
			top.depth--
		}
		cLike := !hashComment && !dashComment
		if (cLike && strings.HasPrefix(rest, "//")) || (hashComment && c == '#') ||
			(dashComment && strings.HasPrefix(rest, "--")) {
			blankTo(len(line))
			continue
		}
		if cLike && strings.HasPrefix(rest, "/*") {
			m.inBlock = true
			blankTo(index + 2)
			continue
		}
		if isJS && c == '/' {
			if end := parser.RegexLiteralEnd(line, index); end > 0 {
				blankTo(end)
				continue
			}
		}
		if m.language == "rs" {
			if size, closing, ok := parser.RustRawString(line, index); ok {
				blankTo(index + size)
				m.frames = append(m.frames, maskFrame{quote: closing, raw: true})
				continue
			}
			if c == '\'' {
				if end := parser.RustCharEnd(line, index); end > 0 {
					blankTo(end)
					continue
				}
				// A lifetime: blank its name too, it is not a symbol reference.
				blankTo(index + 1)
				for index < len(line) && isIdentChar(rune(line[index])) {
					blankTo(index + 1)
				}
				continue
			}
		}
		if c == '"' || c == '\'' || c == '`' {
			frame := m.openString(line, index)
			blankTo(index + len(frame.quote))
			m.frames = append(m.frames, frame)
			continue
		}
		index++
	}
	m.endLine(line)
	return string(buf)
}

func (m *codeMask) openString(line string, at int) maskFrame {
	frame := maskFrame{quote: line[at : at+1]}
	switch m.language {
	case "py", "java", "kt", "swift", "cs":
		triple := strings.Repeat(frame.quote, 3)
		if strings.HasPrefix(line[at:], triple) && (m.language == "py" || frame.quote == `"`) {
			frame.quote = triple
		}
		if m.language == "py" {
			// f, rf, fr prefixes make the string interpolated.
			for i := at - 1; i >= 0 && i >= at-2 && isIdentChar(rune(line[i])); i-- {
				if line[i] == 'f' || line[i] == 'F' {
					frame.interp = "{"
				}
			}
		}
	case "js", "ts":
		if frame.quote == "`" {
			frame.interp = "${"
		}
	case "go":
		frame.raw = frame.quote == "`"
	}
	return frame
}

// endLine closes strings that cannot continue onto the next line.
func (m *codeMask) endLine(line string) {
	if strings.HasSuffix(line, `\`) {
		return
	}
	for index, frame := range m.frames {
		multiLine := len(frame.quote) == 3 || frame.quote == "`" || m.language == "rs"
		if frame.quote != "" && !multiLine {
			m.frames = m.frames[:index]
			return
		}
	}
}

// ImpactOptions configures AnalyzeImpact.
type ImpactOptions struct {
	FilePath string
	Symbol   string // optional: narrow caller analysis to a specific symbol
	Depth    int    // max transitive dependent hops (default 3)
	Context  context.Context
}

// ImpactReport describes the blast radius of changing a file or symbol.
type ImpactReport struct {
	TargetFile           string
	TargetSymbol         string
	RiskLevel            string // low, medium, high, critical, unknown
	DirectDependents     []string
	TransitiveDependents []RelatedResult
	AffectedTests        []string
	SymbolReferences     *ReferenceResult
	ExportedSymbols      []graph.Symbol
}

// AnalyzeImpact computes the blast radius of modifying a file or symbol:
// direct & transitive dependents, affected test files, and symbol callers.
func (i *Indexer) AnalyzeImpact(opts ImpactOptions) (ImpactReport, bool) {
	rel, err := i.ResolvePath(opts.FilePath)
	if err != nil {
		return ImpactReport{}, false
	}
	file, ok := i.GetFileInfo(rel)
	if !ok {
		return ImpactReport{}, false
	}
	depth := opts.Depth
	if depth <= 0 {
		depth = 3
	}
	if depth > 6 {
		depth = 6
	}

	report := ImpactReport{
		TargetFile:   file.Path,
		TargetSymbol: strings.TrimSpace(opts.Symbol),
	}
	for _, sym := range file.Symbols {
		if sym.Exported {
			report.ExportedSymbols = append(report.ExportedSymbols, sym)
		}
	}

	allDependents := i.GetRelated(file.Path, depth, "dependents")
	testSet := make(map[string]bool)
	for _, dep := range allDependents {
		if isTestPath(dep.FilePath) {
			testSet[dep.FilePath] = true
			continue
		}
		if dep.Distance == 1 {
			report.DirectDependents = append(report.DirectDependents, dep.FilePath)
		} else {
			report.TransitiveDependents = append(report.TransitiveDependents, dep)
		}
	}

	// Also locate sibling test files even if they share a package (e.g. Go *_test.go
	// in the same directory doesn't import the package, it's in the same package!).
	allFiles := i.snapshotFiles()
	targetDir := path.Dir(file.Path)
	targetStem := strings.TrimSuffix(path.Base(file.Path), path.Ext(file.Path))
	for _, candidate := range allFiles {
		if !isTestPath(candidate.Path) {
			continue
		}
		if path.Dir(candidate.Path) == targetDir {
			if file.Language == "go" || strings.Contains(strings.ToLower(path.Base(candidate.Path)), strings.ToLower(targetStem)) {
				testSet[candidate.Path] = true
			}
		} else if strings.Contains(strings.ToLower(path.Base(candidate.Path)), strings.ToLower(targetStem)) && len(targetStem) >= 4 {
			testSet[candidate.Path] = true
		}
	}

	if report.TargetSymbol != "" {
		refs := i.FindReferences(ReferenceOptions{
			Symbol:       report.TargetSymbol,
			FilePath:     file.Path,
			IncludeTests: true,
			Limit:        300,
			Context:      opts.Context,
		})
		report.SymbolReferences = &refs
		// Unconfirmed matches still count: missing a test is worse than
		// running one too many.
		for _, t := range refs.TestRefs {
			testSet[t.FilePath] = true
		}
		for _, u := range refs.Unconfirmed {
			if u.IsTest {
				testSet[u.FilePath] = true
			}
		}
	}

	for t := range testSet {
		report.AffectedTests = append(report.AffectedTests, t)
	}
	sort.Strings(report.DirectDependents)
	sort.Strings(report.AffectedTests)

	// Risk tier based on blast radius + symbol call count.
	blast := len(report.DirectDependents)*2 + len(report.TransitiveDependents)
	if report.SymbolReferences != nil {
		blast += len(report.SymbolReferences.References) + report.SymbolReferences.UnconfirmedTotal
	}
	switch {
	case blast >= 25 || len(report.DirectDependents) >= 10:
		report.RiskLevel = "critical"
	case blast >= 10 || len(report.DirectDependents) >= 5:
		report.RiskLevel = "high"
	case blast >= 3 || len(report.DirectDependents) >= 2:
		report.RiskLevel = "medium"
	default:
		report.RiskLevel = "low"
		if !resolvedLanguages[file.Language] {
			// No dependents were looked for, so "low" would be a guess.
			report.RiskLevel = "unknown"
		}
	}
	return report, true
}
