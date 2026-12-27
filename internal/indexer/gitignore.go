package indexer

import (
	"os"
	"path"
	"path/filepath"
	"regexp"
	"strings"
)

// Projects outside a git repository cannot ask git what is ignored, so the
// root and nested .gitignore files are applied here.

type ignoreRule struct {
	re      *regexp.Regexp // matches a path relative to the rule's directory
	negate  bool
	dirOnly bool
}

type ignoreTree struct {
	root  string
	rules map[string][]ignoreRule // by project-relative directory, "" for root
}

func newIgnoreTree(root string) *ignoreTree {
	return &ignoreTree{root: root, rules: make(map[string][]ignoreRule)}
}

func (t *ignoreTree) load(dir string) []ignoreRule {
	if rules, ok := t.rules[dir]; ok {
		return rules
	}
	var rules []ignoreRule
	file := filepath.Join(t.root, filepath.FromSlash(dir), ".gitignore")
	// Like git, do not follow a .gitignore that is a symbolic link.
	if info, err := os.Lstat(file); err == nil && info.Mode().IsRegular() && info.Size() <= MaxFileSize {
		if data, err := os.ReadFile(file); err == nil {
			for _, line := range strings.Split(string(data), "\n") {
				if rule, ok := parseIgnoreLine(line); ok {
					rules = append(rules, rule)
				}
			}
		}
	}
	t.rules[dir] = rules
	return rules
}

// matches reports whether rel itself is ignored, assuming no parent is. The
// last matching rule wins, and deeper files are applied after shallower ones.
func (t *ignoreTree) matches(rel string, isDir bool) bool {
	ignored := false
	parts := strings.Split(rel, "/")
	dir := ""
	for depth := range parts {
		below := strings.Join(parts[depth:], "/")
		for _, rule := range t.load(dir) {
			if (isDir || !rule.dirOnly) && rule.re.MatchString(below) {
				ignored = !rule.negate
			}
		}
		dir = path.Join(dir, parts[depth])
	}
	return ignored
}

// excludes reports whether rel or any directory above it is ignored.
func (t *ignoreTree) excludes(rel string, isDir bool) bool {
	for index := 0; index < len(rel); index++ {
		if rel[index] == '/' && t.matches(rel[:index], true) {
			return true
		}
	}
	return t.matches(rel, isDir)
}

func parseIgnoreLine(line string) (ignoreRule, bool) {
	var rule ignoreRule
	line = strings.TrimSuffix(line, "\r")
	for strings.HasSuffix(line, " ") && !strings.HasSuffix(line, `\ `) {
		line = strings.TrimSuffix(line, " ")
	}
	if strings.HasPrefix(line, "#") {
		return rule, false
	}
	if strings.HasPrefix(line, "!") {
		rule.negate, line = true, line[1:]
	}
	if strings.HasSuffix(line, "/") {
		rule.dirOnly, line = true, strings.TrimSuffix(line, "/")
	}
	// A slash anywhere anchors the pattern to the .gitignore's directory.
	anchored := strings.Contains(line, "/")
	line = strings.TrimPrefix(line, "/")
	if line == "" {
		return rule, false
	}

	var expr strings.Builder
	expr.WriteString("^")
	if !anchored {
		expr.WriteString("(?:.*/)?")
	}
	for index := 0; index < len(line); index++ {
		switch line[index] {
		case '*':
			if index+1 >= len(line) || line[index+1] != '*' {
				expr.WriteString("[^/]*")
				continue
			}
			index++
			segmentStart := index == 1 || line[index-2] == '/'
			switch {
			case segmentStart && index+1 < len(line) && line[index+1] == '/':
				expr.WriteString("(?:.*/)?") // "**/": any number of directories
				index++
			case segmentStart && index+1 == len(line):
				expr.WriteString(".*") // "/**": everything below
			default:
				expr.WriteString("[^/]*")
			}
		case '?':
			expr.WriteString("[^/]")
		case '[':
			end := strings.IndexByte(line[index+1:], ']')
			if end < 0 {
				expr.WriteString(`\[`)
				continue
			}
			class := line[index+1 : index+1+end]
			if strings.HasPrefix(class, "!") {
				class = "^" + class[1:]
			}
			expr.WriteString("[" + strings.ReplaceAll(class, `\`, `\\`) + "]")
			index += end + 1
		case '\\':
			if index+1 < len(line) {
				index++
			}
			expr.WriteString(regexp.QuoteMeta(line[index : index+1]))
		default:
			expr.WriteString(regexp.QuoteMeta(line[index : index+1]))
		}
	}
	expr.WriteString("$")
	re, err := regexp.Compile(expr.String())
	if err != nil {
		return rule, false
	}
	rule.re = re
	return rule, true
}
