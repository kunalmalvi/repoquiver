package token

import (
	"crypto/sha256"
	"encoding/hex"
	"regexp"
	"sort"
	"strings"
	"sync"
	"unicode/utf8"
)

type TokenOptimizer struct {
	mu       sync.RWMutex
	seenHash map[string]bool
	dedup    bool
}

func NewTokenOptimizer(enableDedup bool) *TokenOptimizer {
	return &TokenOptimizer{
		seenHash: make(map[string]bool),
		dedup:    enableDedup,
	}
}

func (t *TokenOptimizer) Deduplicate(content string) (string, bool) {
	if !t.dedup {
		return content, false
	}
	hash := hashContent(content)
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.seenHash[hash] {
		return "", true
	}
	t.seenHash[hash] = true
	return content, false
}

func (t *TokenOptimizer) Reset() {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.seenHash = make(map[string]bool)
}

func hashContent(content string) string {
	h := sha256.Sum256([]byte(content))
	return hex.EncodeToString(h[:])
}

type CodeCompressor struct{}

func NewCodeCompressor() *CodeCompressor {
	return &CodeCompressor{}
}

// Compress removes low-value whitespace while preserving code structure.
// Supported levels are low, medium, and high.
func (c *CodeCompressor) Compress(content string, level string) string {
	level = strings.ToLower(strings.TrimSpace(level))
	if level == "" {
		level = "medium"
	}
	lines := strings.Split(strings.ReplaceAll(content, "\r\n", "\n"), "\n")
	result := make([]string, 0, len(lines))
	previousBlank := false
	scanner := commentScanner{hash: usesHashComments(content)}

	for _, line := range lines {
		line = strings.TrimRight(line, " \t")
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			if !previousBlank {
				result = append(result, "")
				previousBlank = true
			}
			continue
		}
		previousBlank = false

		comment, rest := scanner.scan(trimmed)
		if level == "high" && comment && !isDirective(trimmed) {
			if rest != "" {
				// A block comment closed mid-line: keep the code after it.
				result = append(result, line[:len(line)-len(strings.TrimLeft(line, " \t"))]+rest)
			}
			continue
		}
		if level != "low" && isDecorativeComment(trimmed, comment) {
			continue
		}
		result = append(result, line)
	}

	for len(result) > 0 && result[len(result)-1] == "" {
		result = result[:len(result)-1]
	}
	return strings.Join(result, "\n")
}

func (c *CodeCompressor) EstimateTokens(text string) int {
	if text == "" {
		return 0
	}
	// This is deliberately deterministic and conservative enough for budgeting.
	// Actual model tokenizers vary; the tool reports estimates, not exact counts.
	return (utf8.RuneCountInString(text) + 3) / 4
}

func (c *CodeCompressor) OptimizeContext(items []ContextItem, maxTokens int) []ContextItem {
	if maxTokens <= 0 {
		return []ContextItem{}
	}
	ordered := append([]ContextItem(nil), items...)
	sort.SliceStable(ordered, func(i, j int) bool {
		return ordered[i].Priority > ordered[j].Priority
	})

	result := make([]ContextItem, 0, len(ordered))
	currentTokens := 0
	for _, item := range ordered {
		itemTokens := c.EstimateTokens(item.Content)
		if itemTokens == 0 {
			result = append(result, item)
			continue
		}
		if itemTokens > maxTokens || currentTokens+itemTokens > maxTokens {
			continue
		}
		currentTokens += itemTokens
		result = append(result, item)
	}
	return result
}

// OptimizeText compresses text and enforces the requested token budget.
func (c *CodeCompressor) OptimizeText(content string, maxTokens int, level string) string {
	optimized := c.Compress(content, level)
	return c.TruncateToTokens(optimized, maxTokens)
}

// TruncateToTokens returns a UTF-8-safe prefix that fits within maxTokens.
func (c *CodeCompressor) TruncateToTokens(content string, maxTokens int) string {
	if maxTokens <= 0 {
		return ""
	}
	if c.EstimateTokens(content) <= maxTokens {
		return content
	}

	maxRunes := maxTokens * 4
	runes := []rune(content)
	if maxRunes >= len(runes) {
		return content
	}
	truncated := string(runes[:maxRunes])

	// Prefer a line boundary when it does not discard an excessive amount of
	// useful context.
	if newline := strings.LastIndex(truncated, "\n"); newline >= maxRunes*3/4 {
		truncated = truncated[:newline]
	}
	return truncated
}

type ContextItem struct {
	FilePath string
	Content  string
	Type     string
	Priority int
}

var (
	hashShebangRe = regexp.MustCompile(`^#!.*\b(python[0-9.]*|ruby|perl|sh|bash|zsh)\b`)
	// Lines typical of Python, Ruby, and shell.
	hashSyntaxRe = regexp.MustCompile(`(?m)^\s*(def [\w.]+[?!]?\s*(\(.*)?:?\s*$|class \w+(\(.*\))?:\s*$|from [\w.]+ import |import [\w.]+(\s+as \w+)?\s*$|elif .*:\s*$|(fi|esac|done|end)\s*$)`)
	// Lines that rule those languages out: C-like code or Markdown fences.
	otherSyntaxRe = regexp.MustCompile("(?m)^\\s*(#(include|define|ifdef|ifndef|if|endif|pragma)\\b|//|/\\*|```)|;\\s*$|^\\s*(func|fn|function|struct|impl|public|private)\\b.*\\{\\s*$")
)

// usesHashComments guesses whether "#" starts a comment in content. There is
// no file name to go by, so "#" lines are kept unless the text clearly looks
// like Python, Ruby, or shell: C directives and Markdown headings must survive.
func usesHashComments(content string) bool {
	return hashShebangRe.MatchString(content) ||
		(hashSyntaxRe.MatchString(content) && !otherSyntaxRe.MatchString(content))
}

// commentScanner tracks the block comments and Python strings that decide
// whether a line is a comment.
type commentScanner struct {
	hash    bool
	inBlock bool
	strip   bool   // the block began on its own line, so all of it can go
	triple  string // open triple-quoted string
}

// scan reports whether a trimmed, non-blank line is a removable comment. rest
// is code that follows the end of a removed block comment on the same line.
func (s *commentScanner) scan(trimmed string) (comment bool, rest string) {
	if s.hash {
		if s.triple == "" && (strings.HasPrefix(trimmed, "#") || strings.HasPrefix(trimmed, "//")) {
			return true, ""
		}
		for _, quote := range []string{`"""`, `'''`} {
			if (s.triple == "" || s.triple == quote) && strings.Count(trimmed, quote)%2 == 1 {
				if s.triple == "" {
					s.triple = quote
				} else {
					s.triple = ""
				}
			}
		}
		return false, ""
	}
	if s.inBlock {
		end := strings.Index(trimmed, "*/")
		if end < 0 {
			return s.strip, ""
		}
		s.inBlock = false
		rest = strings.TrimSpace(trimmed[end+2:])
		s.openBlock(rest)
		if !s.strip {
			return false, ""
		}
		return true, rest
	}
	if strings.HasPrefix(trimmed, "//") {
		return true, ""
	}
	if strings.HasPrefix(trimmed, "/*") {
		end := strings.Index(trimmed[2:], "*/")
		if end < 0 {
			s.inBlock, s.strip = true, true
			return true, ""
		}
		if after := strings.TrimSpace(trimmed[end+4:]); after != "" {
			s.openBlock(after)
			return false, ""
		}
		return true, ""
	}
	s.openBlock(trimmed)
	return false, ""
}

// openBlock notes a block comment left open by a line of code; its following
// lines must be kept, or the code line would start an unterminated comment.
func (s *commentScanner) openBlock(code string) {
	var quote byte
	for index := 0; index < len(code); index++ {
		switch c := code[index]; {
		case quote != 0:
			if c == '\\' {
				index++
			} else if c == quote {
				quote = 0
			}
		case c == '"' || c == '\'' || c == '`':
			quote = c
		case strings.HasPrefix(code[index:], "//"):
			return
		case strings.HasPrefix(code[index:], "/*"):
			end := strings.Index(code[index+2:], "*/")
			if end < 0 {
				s.inBlock, s.strip = true, false
				return
			}
			index += end + 3
		}
	}
}

// isDirective reports comment-like lines that change how code builds or runs.
func isDirective(trimmed string) bool {
	for _, prefix := range []string{"#!", "//go:", "//line ", "# -", "# coding:", "//export ", "#["} {
		if strings.HasPrefix(trimmed, prefix) {
			return true
		}
	}
	return false
}

func isDecorativeComment(trimmed string, comment bool) bool {
	empty := strings.TrimSpace(strings.Trim(trimmed, "/#*=-_ ")) == ""
	// A bare "#----" separator is safe to drop in any language.
	if isDirective(trimmed) || (!comment && !(empty && strings.HasPrefix(trimmed, "#"))) {
		return false
	}
	// Removing only one delimiter of a block comment would break the code.
	opens, closes := strings.HasPrefix(trimmed, "/*"), strings.Contains(trimmed, "*/")
	if opens != closes {
		return false
	}
	return empty || strings.Contains(trimmed, "=====") ||
		strings.Contains(trimmed, "-----") || strings.Contains(trimmed, "*****")
}
