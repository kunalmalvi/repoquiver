package git

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode"

	"github.com/kunalmalvi/repoquiver/internal/indexer"
)

const (
	gitTimeout        = 30 * time.Second
	maxGitOutputBytes = 16 << 20
	// maxPathArgBytes keeps one command line under the Windows 32k limit.
	maxPathArgBytes = 24 << 10
	commitFormat    = "%H%x1f%an%x1f%ae%x1f%at%x1f%s%x1e"
)

type Commit struct {
	Hash    string
	Author  string
	Email   string
	Date    time.Time
	Message string
	Files   []string
}

type Branch struct {
	Name     string
	IsActive bool
}

type FileChange struct {
	File      string
	Type      string
	Additions int
	Deletions int
}

type RepoInfo struct {
	Root         string
	Branches     []Branch
	ActiveBranch string
	Remotes      []string
}

type GitAnalyzer struct {
	repoPath string
	// prefix is the project's path below the repository root ("sub/dir/"), or
	// empty at the root. Output is limited to it so that a project inside a
	// larger repository never reports the files around it.
	prefix string
}

func NewGitAnalyzer(repoPath string) (*GitAnalyzer, error) {
	if _, err := runGitCommand(repoPath, "rev-parse", "--git-dir"); err != nil {
		return nil, fmt.Errorf("not a git repository: %w", err)
	}
	prefix, err := runGitCommandRaw(repoPath, "rev-parse", "--show-prefix")
	if err != nil {
		return nil, fmt.Errorf("locate project in repository: %w", err)
	}
	return &GitAnalyzer{repoPath: repoPath, prefix: strings.TrimRight(prefix, "\r\n")}, nil
}

// scoped limits a history command to the project when it is a subdirectory.
// At the root it adds nothing, which keeps merge commits in the log.
func (g *GitAnalyzer) scoped(args ...string) []string {
	if g.prefix == "" {
		return args
	}
	return append(args, "--", ".")
}

func (g *GitAnalyzer) GetRepoInfo() (*RepoInfo, error) {
	info := &RepoInfo{
		Root:     g.repoPath,
		Branches: []Branch{},
	}
	if root, err := runGitCommand(g.repoPath, "rev-parse", "--show-toplevel"); err == nil && root != "" {
		info.Root = root
	}

	branchOutput, err := runGitCommand(g.repoPath, "branch", "-a", "--no-color")
	if err == nil {
		lines := strings.Split(branchOutput, "\n")
		for _, line := range lines {
			line = strings.TrimSpace(line)
			if line == "" {
				continue
			}
			isActive := strings.HasPrefix(line, "*")
			name := strings.TrimSpace(strings.TrimPrefix(line, "*"))
			info.Branches = append(info.Branches, Branch{Name: name, IsActive: isActive})
			if isActive {
				info.ActiveBranch = name
			}
		}
	}

	remoteOutput, err := runGitCommand(g.repoPath, "remote")
	if err == nil {
		seen := make(map[string]bool)
		for _, remote := range strings.Split(remoteOutput, "\n") {
			remote = strings.TrimSpace(remote)
			if remote != "" && !seen[remote] {
				info.Remotes = append(info.Remotes, remote)
				seen[remote] = true
			}
		}
	}
	return info, nil
}

func (g *GitAnalyzer) GetCommits(limit int) ([]Commit, error) {
	limit = normalizeLimit(limit)
	output, err := runGitCommand(g.repoPath, g.scoped("log", "--format="+commitFormat, "-n", strconv.Itoa(limit))...)
	if err != nil {
		return nil, err
	}
	return parseCommits(output, ""), nil
}

func (g *GitAnalyzer) GetFileHistory(filePath string, limit int) ([]Commit, error) {
	filePath, err := safeRepoPath(filePath)
	if err != nil {
		return nil, err
	}
	limit = normalizeLimit(limit)
	output, err := runGitCommand(g.repoPath, "log", "--follow", "--format="+commitFormat, "-n", strconv.Itoa(limit), "--", filePath)
	if err != nil {
		return nil, err
	}
	return parseCommits(output, filePath), nil
}

func (g *GitAnalyzer) GetChangedFiles(commitHash string) ([]FileChange, error) {
	resolved, err := g.resolveCommit(commitHash)
	if err != nil {
		return nil, err
	}
	parents, err := runGitCommand(g.repoPath, "rev-list", "--parents", "-n", "1", resolved)
	if err != nil {
		return nil, err
	}
	var output string
	if len(strings.Fields(parents)) > 2 {
		// Merge commit: report what it brought in relative to its first parent.
		output, err = runGitCommand(g.repoPath, "diff", "--name-status", "-z", "--no-renames", "--relative", resolved+"^1", resolved, "--")
	} else {
		output, err = runGitCommand(g.repoPath, "diff-tree", "--root", "--no-commit-id", "--name-status", "-r", "-z", "--relative", resolved, "--")
	}
	if err != nil {
		return nil, err
	}
	return parseNameStatus(output), nil
}

// WorkingTree is the special "to" value that diffs against uncommitted files.
const WorkingTree = "WORKTREE"

// GetDiff returns a unified diff. With no refs it shows the last commit. A
// "to" of WORKTREE (or "working") diffs "from" (default HEAD) against the
// working tree, including staged and unstaged changes. Paths limit the diff
// to files or directories relative to the project. Secret files are left out.
func (g *GitAnalyzer) GetDiff(from, to string, paths ...string) (string, error) {
	from = strings.TrimSpace(from)
	to = strings.TrimSpace(to)
	pathArgs := make([]string, 0, len(paths)+1)
	pathArgs = append(pathArgs, "--")
	for _, p := range paths {
		safe, err := visiblePath(p)
		if err != nil {
			return "", err
		}
		pathArgs = append(pathArgs, safe)
	}

	if strings.EqualFold(to, WorkingTree) || strings.EqualFold(to, "working") {
		if from == "" {
			from = "HEAD"
		}
		resolvedFrom, err := g.resolveCommit(from)
		if err != nil {
			return "", err
		}
		return g.diffVisible([]string{resolvedFrom}, pathArgs)
	}

	if to == "" {
		to = "HEAD"
	}
	resolvedTo, err := g.resolveCommit(to)
	if err != nil {
		return "", err
	}
	var resolvedFrom string
	if from != "" {
		if resolvedFrom, err = g.resolveCommit(from); err != nil {
			return "", err
		}
	} else if resolvedFrom, err = g.resolveCommit(resolvedTo + "^"); err != nil {
		// Root commit: show it against the empty tree.
		if resolvedFrom, err = runGitCommand(g.repoPath, "hash-object", "-t", "tree", "--stdin"); err != nil {
			return "", err
		}
	}
	return g.diffVisible([]string{resolvedFrom, resolvedTo}, pathArgs)
}

// diffVisible lists the changed files, drops the secret ones, and diffs the
// rest by name.
func (g *GitAnalyzer) diffVisible(revs, pathArgs []string) (string, error) {
	base := []string{"--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color",
		"--relative", "--submodule=short", "--src-prefix=a/", "--dst-prefix=b/"}
	listArgs := slices.Concat(base, []string{"--name-only", "-z", "--no-renames"}, revs, pathArgs)
	listed, err := runGitCommandRaw(g.repoPath, listArgs...)
	if err != nil {
		return "", err
	}
	var files, secrets []string
	for _, file := range strings.Split(listed, "\x00") {
		switch {
		case file == "":
		case indexer.IsSecretFile(file):
			secrets = append(secrets, file)
		default:
			files = append(files, file)
		}
	}
	// A pathspec also matches everything below it, so a name that changed
	// between file and directory must not pull a secret file back in.
	files = slices.DeleteFunc(files, func(file string) bool {
		return slices.ContainsFunc(secrets, func(secret string) bool { return strings.HasPrefix(secret, file+"/") })
	})

	var out strings.Builder
	for len(files) > 0 && out.Len() < maxGitOutputBytes {
		count, size := 1, len(files[0])
		for count < len(files) && size+len(files[count]) < maxPathArgBytes {
			size += len(files[count]) + 1
			count++
		}
		patch, err := runGitCommandRaw(g.repoPath, slices.Concat(base, revs, []string{"--"}, files[:count])...)
		if err != nil {
			return "", err
		}
		out.WriteString(patch)
		files = files[count:]
	}
	return strings.TrimSpace(out.String()), nil
}

func (g *GitAnalyzer) GetCurrentChanges() (string, error) {
	return runGitCommand(g.repoPath, "-c", "status.relativePaths=true", "status", "--short", "--", ".")
}

// RepoStatus summarizes the active branch and working-tree file changes.
type RepoStatus struct {
	Branch    string
	Modified  []string
	Added     []string
	Deleted   []string
	Untracked []string
}

// GetStatus parses `git status --porcelain=v1 -b` into structured branch and
// file status lists normalized to forward slashes.
func (g *GitAnalyzer) GetStatus() (*RepoStatus, error) {
	output, err := runGitCommandRaw(g.repoPath, "status", "--porcelain=v1", "-z", "-b", "--untracked-files=all", "--", ".")
	if err != nil {
		return nil, err
	}
	return parsePorcelainStatus(output, g.prefix), nil
}

// parsePorcelainStatus reads `status --porcelain=v1 -z` output, whose names are
// unquoted and relative to the repository root.
func parsePorcelainStatus(output, prefix string) *RepoStatus {
	status := &RepoStatus{
		Modified:  []string{},
		Added:     []string{},
		Deleted:   []string{},
		Untracked: []string{},
	}
	seenMod := make(map[string]bool)
	seenAdd := make(map[string]bool)
	seenDel := make(map[string]bool)
	seenUnt := make(map[string]bool)

	entries := strings.Split(output, "\x00")
	for i := 0; i < len(entries); i++ {
		line := entries[i]
		if strings.HasPrefix(line, "## ") {
			header := strings.TrimSpace(strings.TrimPrefix(line, "## "))
			if strings.HasPrefix(header, "No commits yet on ") {
				header = strings.TrimPrefix(header, "No commits yet on ")
			} else if strings.HasPrefix(header, "Initial commit on ") {
				header = strings.TrimPrefix(header, "Initial commit on ")
			}
			if idx := strings.Index(header, "..."); idx >= 0 {
				header = header[:idx]
			}
			if idx := strings.Index(header, " ["); idx >= 0 {
				header = header[:idx]
			}
			status.Branch = strings.TrimSpace(header)
			continue
		}
		if len(line) < 4 {
			continue
		}
		x := line[0]
		y := line[1]
		if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
			i++ // the next entry is the original name
		}
		filePath, inProject := strings.CutPrefix(line[3:], prefix)
		if !inProject || filePath == "" {
			continue
		}

		if x == '?' && y == '?' {
			if !seenUnt[filePath] {
				seenUnt[filePath] = true
				status.Untracked = append(status.Untracked, filePath)
			}
			continue
		}
		if x == '!' && y == '!' {
			continue
		}
		switch {
		case x == 'D' || y == 'D':
			if !seenDel[filePath] {
				seenDel[filePath] = true
				status.Deleted = append(status.Deleted, filePath)
			}
		case x == 'A' || y == 'A':
			if !seenAdd[filePath] {
				seenAdd[filePath] = true
				status.Added = append(status.Added, filePath)
			}
		default:
			if !seenMod[filePath] {
				seenMod[filePath] = true
				status.Modified = append(status.Modified, filePath)
			}
		}
	}
	return status
}

func (g *GitAnalyzer) GetStagedChanges() (string, error) {
	return runGitCommand(g.repoPath, "diff", "--cached", "--stat", "--relative")
}

func (g *GitAnalyzer) GetBlame(filePath string) (string, error) {
	filePath, err := visiblePath(filePath)
	if err != nil {
		return "", err
	}
	return runGitCommand(g.repoPath, "blame", "--line-porcelain", "--", filePath)
}

// BlameLine is a structured git blame record for one line.
type BlameLine struct {
	Line    int
	Hash    string
	Author  string
	Date    time.Time
	Summary string
	Code    string
}

// GetBlameLines returns structured per-line blame for a file (optionally bounded
// to [startLine, endLine] 1-based inclusive).
func (g *GitAnalyzer) GetBlameLines(filePath string, startLine, endLine int) ([]BlameLine, error) {
	filePath, err := visiblePath(filePath)
	if err != nil {
		return nil, err
	}
	args := []string{"blame", "--line-porcelain"}
	if startLine > 0 {
		if endLine < startLine {
			endLine = startLine
		}
		args = append(args, fmt.Sprintf("-L%d,%d", startLine, endLine))
	}
	args = append(args, "--", filePath)
	output, err := runGitCommandRaw(g.repoPath, args...)
	if err != nil {
		return nil, err
	}
	return parseBlamePorcelain(output), nil
}

func parseBlamePorcelain(output string) []BlameLine {
	if strings.TrimSpace(output) == "" {
		return nil
	}
	lines := strings.Split(strings.ReplaceAll(output, "\r\n", "\n"), "\n")
	result := make([]BlameLine, 0)
	var cur BlameLine
	hasCur := false

	for _, line := range lines {
		if strings.HasPrefix(line, "\t") {
			if hasCur {
				cur.Code = line[1:]
				result = append(result, cur)
				cur = BlameLine{}
				hasCur = false
			}
			continue
		}
		if !hasCur {
			fields := strings.Fields(line)
			if len(fields) >= 3 && len(fields[0]) >= 7 {
				lineNum, err := strconv.Atoi(fields[2])
				if err == nil {
					cur = BlameLine{Hash: fields[0], Line: lineNum}
					hasCur = true
				}
			}
			continue
		}
		switch {
		case strings.HasPrefix(line, "author "):
			cur.Author = strings.TrimPrefix(line, "author ")
		case strings.HasPrefix(line, "author-time "):
			if ts, err := strconv.ParseInt(strings.TrimSpace(strings.TrimPrefix(line, "author-time ")), 10, 64); err == nil {
				cur.Date = time.Unix(ts, 0)
			}
		case strings.HasPrefix(line, "summary "):
			cur.Summary = strings.TrimPrefix(line, "summary ")
		}
	}
	return result
}

// CoChangedFile reports a file that frequently changes in the same commits as
// the target file.
type CoChangedFile struct {
	Path          string
	CoChangeCount int
	TotalCommits  int
	CouplingRatio float64
}

// GetCoChangedFiles inspects recent commits touching filePath and ranks other
// files that change alongside it.
func (g *GitAnalyzer) GetCoChangedFiles(filePath string, commitWindow, limit int) ([]CoChangedFile, error) {
	filePath, err := safeRepoPath(filePath)
	if err != nil {
		return nil, err
	}
	if commitWindow <= 0 {
		commitWindow = 50
	}
	if commitWindow > 300 {
		commitWindow = 300
	}
	if limit <= 0 {
		limit = 10
	}
	// First get hashes touching filePath.
	hashOut, err := runGitCommand(g.repoPath, "log", "--follow", "--format=%H", "-n", strconv.Itoa(commitWindow), "--", filePath)
	if err != nil {
		return nil, err
	}
	hashes := make([]string, 0)
	for _, line := range strings.Split(hashOut, "\n") {
		if h := strings.TrimSpace(line); h != "" {
			hashes = append(hashes, h)
		}
	}
	if len(hashes) == 0 {
		return nil, nil
	}

	// Single git log invocation for those commits using --no-walk.
	args := append([]string{"log", "--no-walk", "--name-only", "--relative", "--format=COMMIT:%H"}, hashes...)
	out, err := runGitCommand(g.repoPath, args...)
	if err != nil {
		return nil, err
	}

	counts := make(map[string]int)
	var currentFiles []string
	flush := func() {
		// Skip huge bulk commits (>40 files) such as formatting sweeps.
		if len(currentFiles) > 40 {
			currentFiles = nil
			return
		}
		seen := make(map[string]bool)
		for _, f := range currentFiles {
			if f == "" || f == filePath || seen[f] {
				continue
			}
			seen[f] = true
			counts[f]++
		}
		currentFiles = nil
	}

	for _, line := range strings.Split(out, "\n") {
		trimmed := strings.TrimSpace(line)
		if strings.HasPrefix(trimmed, "COMMIT:") {
			flush()
			continue
		}
		if trimmed != "" {
			currentFiles = append(currentFiles, filepath.ToSlash(trimmed))
		}
	}
	flush()

	total := len(hashes)
	coChanged := make([]CoChangedFile, 0, len(counts))
	for p, count := range counts {
		if count < 2 && total >= 3 {
			continue
		}
		coChanged = append(coChanged, CoChangedFile{
			Path:          p,
			CoChangeCount: count,
			TotalCommits:  total,
			CouplingRatio: float64(count) / float64(total),
		})
	}
	// Sort by co-change count desc, then path asc.
	for i := 0; i < len(coChanged); i++ {
		for j := i + 1; j < len(coChanged); j++ {
			if coChanged[j].CoChangeCount > coChanged[i].CoChangeCount ||
				(coChanged[j].CoChangeCount == coChanged[i].CoChangeCount && coChanged[j].Path < coChanged[i].Path) {
				coChanged[i], coChanged[j] = coChanged[j], coChanged[i]
			}
		}
	}
	if len(coChanged) > limit {
		coChanged = coChanged[:limit]
	}
	return coChanged, nil
}

// FileChurn captures git churn metrics for one file over a time window.
type FileChurn struct {
	Path      string
	Commits   int
	Additions int
	Deletions int
}

// GetFileChurn computes per-file commit count and lines added/deleted over the
// last N days.
func (g *GitAnalyzer) GetFileChurn(days, limit int) ([]FileChurn, error) {
	if days <= 0 {
		days = 90
	}
	if days > 3650 {
		days = 3650
	}
	if limit <= 0 {
		limit = 20
	}
	since := fmt.Sprintf("--since=%d.days.ago", days)
	output, err := runGitCommand(g.repoPath, g.scoped("log", "--numstat", "--relative", "--format=COMMIT:%H", since)...)
	if err != nil {
		return nil, err
	}
	byFile := make(map[string]*FileChurn)
	for _, line := range strings.Split(output, "\n") {
		if line == "" || strings.HasPrefix(line, "COMMIT:") {
			continue
		}
		parts := strings.Split(line, "\t")
		if len(parts) < 3 {
			continue
		}
		add, errA := strconv.Atoi(strings.TrimSpace(parts[0]))
		del, errD := strconv.Atoi(strings.TrimSpace(parts[1]))
		if errA != nil || errD != nil {
			// Binary file ("-\t-\tpath")
			continue
		}
		p := filepath.ToSlash(strings.TrimSpace(parts[2]))
		if p == "" {
			continue
		}
		entry, ok := byFile[p]
		if !ok {
			entry = &FileChurn{Path: p}
			byFile[p] = entry
		}
		entry.Commits++
		entry.Additions += add
		entry.Deletions += del
	}

	items := make([]FileChurn, 0, len(byFile))
	for _, item := range byFile {
		items = append(items, *item)
	}
	for i := 0; i < len(items); i++ {
		for j := i + 1; j < len(items); j++ {
			scoreI := items[i].Commits*10 + items[i].Additions + items[i].Deletions
			scoreJ := items[j].Commits*10 + items[j].Additions + items[j].Deletions
			if scoreJ > scoreI || (scoreJ == scoreI && items[j].Path < items[i].Path) {
				items[i], items[j] = items[j], items[i]
			}
		}
	}
	if len(items) > limit {
		items = items[:limit]
	}
	return items, nil
}

// LineRange is a 1-based inclusive line span.
type LineRange struct {
	Start int
	End   int
}

// FileDiffHunks summarizes the modified line ranges for one file in a diff.
type FileDiffHunks struct {
	Path      string
	Status    string // "added", "modified", "deleted", "renamed"
	Additions int
	Deletions int
	Ranges    []LineRange
}

// GetChangedHunks parses a diff (same ref semantics as GetDiff, defaulting to
// WORKTREE when both from and to are empty) into per-file changed line ranges.
func (g *GitAnalyzer) GetChangedHunks(from, to string) ([]FileDiffHunks, error) {
	if strings.TrimSpace(from) == "" && strings.TrimSpace(to) == "" {
		from = "HEAD"
		to = WorkingTree
	}
	diffText, err := g.GetDiff(from, to)
	if err != nil {
		return nil, err
	}
	return parseDiffHunks(diffText), nil
}

func parseDiffHunks(diffText string) []FileDiffHunks {
	if strings.TrimSpace(diffText) == "" {
		return nil
	}
	lines := strings.Split(strings.ReplaceAll(diffText, "\r\n", "\n"), "\n")
	files := make([]FileDiffHunks, 0)
	var cur *FileDiffHunks
	flush := func() {
		if cur != nil && cur.Path != "" {
			files = append(files, *cur)
		}
		cur = nil
	}

	for _, line := range lines {
		if strings.HasPrefix(line, "diff --git ") {
			flush()
			cur = &FileDiffHunks{Status: "modified"}
			// Parse "diff --git a/foo b/bar"
			rest := strings.TrimPrefix(line, "diff --git ")
			idx := strings.LastIndex(rest, ` "b/`)
			if idx < 0 {
				idx = strings.LastIndex(rest, " b/")
			}
			if idx >= 0 {
				cur.Path = strings.TrimPrefix(gitPath(rest[idx+1:]), "b/")
			}
			continue
		}
		if cur == nil {
			continue
		}
		switch {
		case strings.HasPrefix(line, "new file mode"):
			cur.Status = "added"
		case strings.HasPrefix(line, "deleted file mode"):
			cur.Status = "deleted"
		case strings.HasPrefix(line, "rename to "):
			cur.Status = "renamed"
			cur.Path = gitPath(strings.TrimPrefix(line, "rename to "))
		case strings.HasPrefix(line, "+++ b/"), strings.HasPrefix(line, `+++ "b/`):
			cur.Path = strings.TrimPrefix(gitPath(line[4:]), "b/")
		case strings.HasPrefix(line, "@@ "):
			// Example: @@ -10,4 +12,7 @@ func foo()
			if r, ok := parseHunkHeader(line); ok {
				cur.Ranges = append(cur.Ranges, r)
			}
		case strings.HasPrefix(line, "+") && !strings.HasPrefix(line, "+++"):
			cur.Additions++
		case strings.HasPrefix(line, "-") && !strings.HasPrefix(line, "---"):
			cur.Deletions++
		}
	}
	flush()
	return files
}

// gitPath undoes the C-style quoting git keeps, even with core.quotePath off,
// for names containing quotes, backslashes or control characters.
func gitPath(name string) string {
	name = strings.TrimSpace(name)
	if strings.HasPrefix(name, `"`) {
		if unquoted, err := strconv.Unquote(name); err == nil {
			return unquoted
		}
	}
	return name
}

func parseHunkHeader(line string) (LineRange, bool) {
	plusIdx := strings.Index(line, "+")
	if plusIdx < 0 {
		return LineRange{}, false
	}
	rest := line[plusIdx+1:]
	endIdx := strings.IndexAny(rest, " @")
	if endIdx >= 0 {
		rest = rest[:endIdx]
	}
	parts := strings.SplitN(rest, ",", 2)
	start, err := strconv.Atoi(parts[0])
	if err != nil {
		return LineRange{}, false
	}
	count := 1
	if len(parts) == 2 {
		c, err := strconv.Atoi(parts[1])
		if err != nil {
			return LineRange{}, false
		}
		count = c
	}
	if start <= 0 {
		start = 1
	}
	end := start
	if count > 1 {
		end = start + count - 1
	}
	return LineRange{Start: start, End: end}, true
}

func (g *GitAnalyzer) GetContributors() (map[string]int, error) {
	output, err := runGitCommand(g.repoPath, g.scoped("log", "--format=%an%x1f%ae")...)
	if err != nil {
		return nil, err
	}
	contributors := make(map[string]int)
	for _, line := range strings.Split(output, "\n") {
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		parts := strings.SplitN(line, "\x1f", 2)
		name := strings.TrimSpace(parts[0])
		if name == "" {
			continue
		}
		contributors[name]++
	}
	return contributors, nil
}

func (g *GitAnalyzer) SearchCommits(query string, limit int) ([]Commit, error) {
	query = strings.TrimSpace(query)
	if query == "" {
		return nil, fmt.Errorf("search query is required")
	}
	limit = normalizeLimit(limit)
	output, err := runGitCommand(g.repoPath, g.scoped("log", "--all", "-i", "--grep="+query, "--format="+commitFormat, "-n", strconv.Itoa(limit))...)
	if err != nil {
		return nil, err
	}
	return parseCommits(output, ""), nil
}

func (g *GitAnalyzer) GetRecentChanges(days int) ([]Commit, error) {
	if days <= 0 {
		days = 7
	}
	if days > 3650 {
		days = 3650
	}
	since := fmt.Sprintf("--since=%d.days.ago", days)
	output, err := runGitCommand(g.repoPath, g.scoped("log", "--format="+commitFormat, since)...)
	if err != nil {
		return nil, err
	}
	return parseCommits(output, ""), nil
}

func (g *GitAnalyzer) resolveCommit(revision string) (string, error) {
	revision = strings.TrimSpace(revision)
	if revision == "" {
		return "", fmt.Errorf("commit reference is required")
	}
	if !validRevision(revision) {
		return "", fmt.Errorf("invalid commit reference: %s", revision)
	}
	output, err := runGitCommand(g.repoPath, "rev-parse", "--verify", revision+"^{commit}")
	if err != nil {
		return "", fmt.Errorf("cannot resolve commit %q: %w", revision, err)
	}
	hash := strings.TrimSpace(output)
	if hash == "" {
		return "", fmt.Errorf("cannot resolve commit %q", revision)
	}
	return hash, nil
}

func parseCommits(output, filePath string) []Commit {
	commits := make([]Commit, 0)
	for _, record := range strings.Split(output, "\x1e") {
		record = strings.Trim(record, "\r\n")
		if strings.TrimSpace(record) == "" {
			continue
		}
		parts := strings.Split(record, "\x1f")
		if len(parts) < 5 {
			continue
		}
		timestamp, err := strconv.ParseInt(strings.TrimSpace(parts[3]), 10, 64)
		if err != nil {
			continue
		}
		commit := Commit{
			Hash:    strings.TrimSpace(parts[0]),
			Author:  strings.TrimSpace(parts[1]),
			Email:   strings.TrimSpace(parts[2]),
			Date:    time.Unix(timestamp, 0),
			Message: strings.Join(parts[4:], "\x1f"),
		}
		if filePath != "" {
			commit.Files = []string{filePath}
		}
		commits = append(commits, commit)
	}
	return commits
}

func parseNameStatus(output string) []FileChange {
	tokens := strings.Split(output, "\x00")
	changes := make([]FileChange, 0)
	for index := 0; index < len(tokens); {
		status := strings.TrimSpace(tokens[index])
		index++
		if status == "" {
			continue
		}
		if index >= len(tokens) {
			break
		}
		changeType := "modified"
		filePath := tokens[index]
		index++
		switch status[0] {
		case 'A':
			changeType = "added"
		case 'D':
			changeType = "deleted"
		case 'R':
			changeType = "renamed"
			if index < len(tokens) {
				filePath = tokens[index]
				index++
			}
		case 'C':
			changeType = "copied"
			if index < len(tokens) {
				filePath = tokens[index]
				index++
			}
		case 'T':
			changeType = "type_changed"
		}
		if filePath != "" {
			changes = append(changes, FileChange{File: filePath, Type: changeType})
		}
	}
	return changes
}

func validRevision(revision string) bool {
	if revision == "" || strings.HasPrefix(revision, "-") {
		return false
	}
	for _, r := range revision {
		if unicode.IsSpace(r) || unicode.IsControl(r) || r == '\\' || r == '"' || strings.ContainsRune("'`$;&|<>", r) {
			return false
		}
	}
	return true
}

func safeRepoPath(filePath string) (string, error) {
	filePath = strings.TrimSpace(filePath)
	if filePath == "" {
		return "", fmt.Errorf("file path is required")
	}
	// Reject rooted paths on every OS ("/etc" is not absolute on Windows).
	if filepath.IsAbs(filePath) || strings.HasPrefix(filePath, "/") || strings.HasPrefix(filePath, `\`) || filepath.VolumeName(filePath) != "" {
		return "", fmt.Errorf("file path must be relative to the repository")
	}
	if strings.HasPrefix(filePath, "-") {
		return "", fmt.Errorf("file path must not start with '-'")
	}
	cleaned := filepath.Clean(filePath)
	if cleaned == ".." || strings.HasPrefix(cleaned, ".."+string(filepath.Separator)) {
		return "", fmt.Errorf("file path must stay within the repository")
	}
	return filepath.ToSlash(cleaned), nil
}

// visiblePath is safeRepoPath for commands that print file contents, which
// must never include secret files.
func visiblePath(filePath string) (string, error) {
	safe, err := safeRepoPath(filePath)
	if err != nil {
		return "", err
	}
	if indexer.IsSecretFile(safe) {
		return "", fmt.Errorf("access denied for sensitive credential/secret file: %s", safe)
	}
	return safe, nil
}

func normalizeLimit(limit int) int {
	if limit <= 0 {
		return 10
	}
	if limit > 200 {
		return 200
	}
	return limit
}

func runGitCommand(dir string, args ...string) (string, error) {
	out, err := runGitCommandRaw(dir, args...)
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(out), nil
}

func runGitCommandRaw(dir string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), gitTimeout)
	defer cancel()

	// core.quotePath=false reports non-ASCII names as they are instead of as
	// octal escapes. "diff" ignores GIT_OPTIONAL_LOCKS when it refreshes the
	// index, so that is turned off separately.
	cmd := exec.CommandContext(ctx, "git", append([]string{"-c", "core.quotePath=false", "-c", "diff.autoRefreshIndex=false"}, args...)...)
	cmd.Dir = dir
	// GIT_OPTIONAL_LOCKS stops read commands such as status from rewriting the
	// index, which could make the user's own git command fail on the lock.
	cmd.Env = append(os.Environ(), "GIT_TERMINAL_PROMPT=0", "GIT_OPTIONAL_LOCKS=0")
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	stdoutPipe, err := cmd.StdoutPipe()
	if err != nil {
		return "", err
	}
	if err := cmd.Start(); err != nil {
		return "", err
	}
	output, readErr := io.ReadAll(io.LimitReader(stdoutPipe, maxGitOutputBytes+1))
	if len(output) > maxGitOutputBytes {
		_, _ = io.Copy(io.Discard, stdoutPipe)
		output = output[:maxGitOutputBytes]
	}
	waitErr := cmd.Wait()
	if ctx.Err() == context.DeadlineExceeded {
		return "", fmt.Errorf("git command timed out after %s", gitTimeout)
	}
	if readErr != nil {
		return "", readErr
	}
	if waitErr != nil {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			return "", waitErr
		}
		return "", fmt.Errorf("git command failed: %s", message)
	}
	return string(output), nil
}
