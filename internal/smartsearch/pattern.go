package smartsearch

import (
	"fmt"
	"regexp"
	"sort"
	"strconv"
	"strings"
)

type Pattern struct {
	Name        string
	Description string
	Regex       *regexp.Regexp
	Severity    string // "info", "warning", "suggestion"
	Category    string
	// MatchComments allows the pattern to fire on comment-only lines (e.g. TODO).
	MatchComments bool
	// MatchStripped runs the regex against code with comments & string literals removed.
	MatchStripped bool
}

var (
	errorAssignmentRegex = regexp.MustCompile(`(?i)\b((?:err|error)\w*)\s*:?=(?:[^=>]|$)`)
	resourceOpenRegex    = regexp.MustCompile(`(?i)\b(os\.(Open|OpenFile|Create)|sql\.Open|net\.Dial|http\.Get)\s*\(`)
	assignmentVarRegex   = regexp.MustCompile(`(?i)([a-z_][a-z0-9_]*)\s*,\s*[a-z_][a-z0-9_]*\s*:?=\s*`)
	secretPlaceholderRe  = regexp.MustCompile(`(?i)(example|placeholder|changeme|dummy|sample|test[_-]?key|your[_-]|xxxx|0000000|1111111|<[^>]+>|\$\{)`)
	magicNumberRe        = regexp.MustCompile(`\b([0-9]{3,}|0x[0-9A-Fa-f]{3,})\b`)
	constDeclRe          = regexp.MustCompile(`(?i)^\s*(const|final|static\s+final|readonly|let\s+[A-Z0-9_]+\s*=|[A-Z][A-Z0-9_]{2,}\s*[:=])`)
	exceptHeaderRe       = regexp.MustCompile(`^except\b[^:]*:\s*(#.*)?$`)

	// sqlStructureRe requires the shape of a statement or condition, so that
	// prose such as "failed to delete user" does not count as SQL.
	sqlStructureRe = regexp.MustCompile("(?i)(" +
		`\bSELECT\s+(DISTINCT\s+)?` + sqlColumn + `(\s*,\s*` + sqlColumn + `)*\s+FROM\b` +
		`|\bSELECT\s*["']\s*\+[^\n]*\bFROM\b` +
		`|\bINSERT\s+(OR\s+\w+\s+|IGNORE\s+)?INTO\s*[\w.\[\]]*\s*(\(|VALUES\b|SELECT\b|["'\x60]\s*\+|\$\{|\{|%[sv])` +
		`|\bUPDATE\b[^\n]{0,80}?\bSET\s+[\w.\[\]"\x60]+\s*=` +
		`|\bDELETE\s+FROM\s*([\w.\[\]"\x60]+\s+WHERE\b|["'\x60]\s*\+|\$\{|\{|%[sv])` +
		`|(?-i:\bDELETE\s+FROM)\s+[\w.]+\s*["'\x60]\s*\+` +
		`|\b(WHERE|AND|OR)\s+[\w.\[\]"\x60]+\s*(=|!=|<>|<=|>=|\s+LIKE\s)\s*['?$%{:]` +
		`|\bWHERE\s+[\w.\[\]"\x60]+\s*(=|!=|<>|<=|>=|<|>|\s+LIKE\b|\s+IN\s*\()` +
		`)`)
	// sqlDynamicRe finds a value spliced into a string.
	sqlDynamicRe = regexp.MustCompile("(?i)(" +
		`["'\x60]\s*\+\s*[A-Za-z_$(]|[\w)\]]\s*\+\s*["'\x60]` +
		`|\$\{|\bf["'][^\n]*\{|Sprintf\s*\([^\n]*%[+#]?[svdqx]|\.format\s*\(|["']\s*%\s*[\w(]|["']\s*\.\s*\$` +
		`)`)

	hardcodedSecretRe = regexp.MustCompile(
		`(?i)(` +
			`(api[_-]?key|secret|password|passwd|token|auth[_-]?token|private[_-]?key)[^\n]{0,30}['"]?\s*[=:]\s*['"][^'"\s]{16,}['"]` +
			`|AKIA[0-9A-Z]{16}` +
			`|gh[pousr]_[A-Za-z0-9]{20,}` +
			`|xox[baprs]-[0-9A-Za-z-]{10,}` +
			`|-----BEGIN (?:RSA |EC |DSA |OPENSSH )?PRIVATE KEY-----` +
			`)`,
	)
	credentialNameRe = regexp.MustCompile(`(?i)(api[_-]?key|secret|passw(or)?d|token|private[_-]?key)\w*['"]?\s*(:=|=>|[=:])\s*['"]`)
)

// sqlColumn is one selected column, possibly a function call or a placeholder.
const sqlColumn = `(\*|\$\{[^}]*\}|\{[^}]*\}|%[sv]|[\w.\[\]"\x60]+(\([^)]*\))?(\s+AS\s+\w+)?)`

var Patterns = []*Pattern{
	{
		Name:        "HardcodedSecret",
		Description: "Potential hardcoded secret, token, or private key detected",
		Regex:       hardcodedSecretRe,
		Severity:    "warning",
		Category:    "security",
	},
	{
		Name:          "TODO",
		Description:   "TODO comment found - work in progress",
		Regex:         regexp.MustCompile(`(?i)\b(todo|fixme|hack|xxx)\b`),
		Severity:      "info",
		Category:      "quality",
		MatchComments: true,
	},
	{
		Name:          "ConsoleLog",
		Description:   "Debug print/console log statement found",
		Regex:         regexp.MustCompile(`(?i)\b(console\.(log|debug|info|warn|error)|println|fmt\.Print[a-z]*)\b`),
		Severity:      "suggestion",
		Category:      "quality",
		MatchStripped: true,
	},
	{
		Name:        "EmptyCatch",
		Description: "Empty catch/except block - errors are being swallowed",
		Regex:       regexp.MustCompile(`(?i)(catch\s*\([^)]*\)\s*\{\s*\}|except(\s+[A-Za-z0-9_.,\s]+)?\s*:\s*pass\b)`),
		Severity:    "warning",
		Category:    "quality",
	},
	{
		Name:        "LongFunction",
		Description: "Function is very long (>100 lines) - consider splitting",
		Regex:       nil,
		Severity:    "suggestion",
		Category:    "maintainability",
	},
	{
		Name:        "NestedCallbacks",
		Description: "Deeply nested control flow or callbacks (depth >= 5) - consider extracting helpers",
		Regex:       nil,
		Severity:    "suggestion",
		Category:    "maintainability",
	},
	{
		Name:        "SQLInjection",
		Description: "Potential SQL injection via string concatenation or formatting",
		Regex:       sqlStructureRe, // and sqlDynamicRe
		Severity:    "warning",
		Category:    "security",
	},
	{
		Name:        "CommandInjection",
		Description: "Potential OS command injection via shell execution with dynamic input",
		Regex: regexp.MustCompile(
			`(?i)(` +
				`exec\.Command\s*\(\s*"(?:sh|bash|cmd)"\s*,\s*"(?:-c|/c)"` +
				`|os\.system\s*\([^)]*(\+|\{|%)` +
				`|subprocess\.(?:run|Popen|call)\s*\([^)]*shell\s*=\s*True` +
				`|child_process\.exec\s*\([^)]*(\+|\$\{)` +
				`)`,
		),
		Severity: "warning",
		Category: "security",
	},
	{
		Name:        "InsecureTLS",
		Description: "TLS certificate verification is disabled",
		Regex:       regexp.MustCompile(`(?i)(InsecureSkipVerify\s*:\s*true|rejectUnauthorized\s*:\s*false|verify\s*=\s*False)`),
		Severity:    "warning",
		Category:    "security",
	},
	{
		Name:        "WeakCrypto",
		Description: "Weak cryptographic hash algorithm (MD5/SHA1) detected",
		Regex:       regexp.MustCompile(`(?i)(\b(?:md5|sha1)\.(?:New|Sum)\b|hashlib\.(?:md5|sha1)\b|createHash\s*\(\s*['"](?:md5|sha1)['"]\s*\))`),
		Severity:    "warning",
		Category:    "security",
	},
	{
		Name:        "ErrorNotReturned",
		Description: "Error is assigned but not checked or returned nearby",
		Regex:       nil,
		Severity:    "warning",
		Category:    "quality",
	},
	{
		Name:        "UnclosedResource",
		Description: "Resource is opened without a nearby Close call",
		Regex:       nil,
		Severity:    "suggestion",
		Category:    "quality",
	},
	{
		Name:        "MagicNumber",
		Description: "Magic number found - consider a named constant",
		Regex:       nil, // Evaluated with false-positive filtering
		Severity:    "suggestion",
		Category:    "style",
	},
}

type PatternDetector struct {
	patterns []*Pattern
}

func NewPatternDetector() *PatternDetector {
	return &PatternDetector{patterns: Patterns}
}

type PatternMatch struct {
	Pattern  string
	Line     int
	Content  string
	Severity string
	Category string
}

func (d *PatternDetector) AnalyzeFile(content string) []PatternMatch {
	lines := strings.Split(strings.ReplaceAll(content, "\r\n", "\n"), "\n")
	matches := make([]PatternMatch, 0)
	inBlockComment := false

	for i, line := range lines {
		lineNumber := i + 1
		trimmed := strings.TrimSpace(line)
		isCommentOnly, nextBlock := classifyCommentLine(trimmed, inBlockComment)
		inBlockComment = nextBlock

		stripped := stripStringsAndComment(line)

		for _, pattern := range d.patterns {
			if pattern.Regex == nil {
				continue
			}
			if isCommentOnly && !pattern.MatchComments {
				continue
			}
			target := line
			if pattern.MatchStripped {
				target = stripped
			}
			if pattern.MatchComments && !isCommentOnly {
				target = trailingComment(line)
			}
			if !pattern.Regex.MatchString(target) {
				continue
			}
			if pattern.Name == "HardcodedSecret" && secretPlaceholderRe.MatchString(line) {
				continue
			}
			if pattern.Name == "SQLInjection" && !sqlDynamicRe.MatchString(line) {
				continue
			}
			matches = append(matches, PatternMatch{
				Pattern:  pattern.Name,
				Line:     lineNumber,
				Content:  safeSnippet(trimmed),
				Severity: pattern.Severity,
				Category: pattern.Category,
			})
		}

		if isCommentOnly {
			continue
		}

		if exceptHeaderRe.MatchString(trimmed) && onlyPassBody(lines, i) {
			matches = append(matches, PatternMatch{
				Pattern:  "EmptyCatch",
				Line:     lineNumber,
				Content:  safeSnippet(trimmed),
				Severity: "warning",
				Category: "quality",
			})
		}
		if isErrorNotHandledNearby(lines, i) {
			matches = append(matches, PatternMatch{
				Pattern:  "ErrorNotReturned",
				Line:     lineNumber,
				Content:  safeSnippet(trimmed),
				Severity: "warning",
				Category: "quality",
			})
		}
		if isUnclosedResource(lines, i) {
			matches = append(matches, PatternMatch{
				Pattern:  "UnclosedResource",
				Line:     lineNumber,
				Content:  safeSnippet(trimmed),
				Severity: "suggestion",
				Category: "quality",
			})
		}
		if hasSuspiciousMagicNumber(trimmed, stripped) {
			matches = append(matches, PatternMatch{
				Pattern:  "MagicNumber",
				Line:     lineNumber,
				Content:  safeSnippet(trimmed),
				Severity: "suggestion",
				Category: "style",
			})
		}
		if len(line) > 200 {
			matches = append(matches, PatternMatch{
				Pattern:  "LongLine",
				Line:     lineNumber,
				Content:  "Line exceeds 200 characters",
				Severity: "suggestion",
				Category: "style",
			})
		}
	}

	for line, length := range d.countFunctionLengths(content) {
		if length > 100 {
			matches = append(matches, PatternMatch{
				Pattern:  "LongFunction",
				Line:     line,
				Content:  fmt.Sprintf("Function has %d lines (>100), consider splitting", length),
				Severity: "suggestion",
				Category: "maintainability",
			})
		}
	}

	for _, deep := range detectDeepNesting(lines, 5) {
		matches = append(matches, PatternMatch{
			Pattern:  "NestedCallbacks",
			Line:     deep.line,
			Content:  fmt.Sprintf("Nesting depth reaches %d levels; consider extracting helper functions", deep.depth),
			Severity: "suggestion",
			Category: "maintainability",
		})
	}

	sort.SliceStable(matches, func(i, j int) bool {
		if matches[i].Line != matches[j].Line {
			return matches[i].Line < matches[j].Line
		}
		return matches[i].Pattern < matches[j].Pattern
	})
	return matches
}

type nestingHit struct {
	line  int
	depth int
}

// detectDeepNesting tracks brace depth across a file and reports the first line
// of each deeply nested block (depth >= threshold).
func detectDeepNesting(lines []string, threshold int) []nestingHit {
	hits := make([]nestingHit, 0)
	depth := 0
	reported := false
	inBlock := false
	for i, line := range lines {
		trimmed := strings.TrimSpace(line)
		isComment, nextBlock := classifyCommentLine(trimmed, inBlock)
		inBlock = nextBlock
		if isComment {
			continue
		}
		open, closeB := braceDelta(line)
		depth += open - closeB
		if depth < 0 {
			depth = 0
		}
		if depth >= threshold && !reported && open > 0 {
			hits = append(hits, nestingHit{line: i + 1, depth: depth})
			reported = true
		}
		if depth < threshold-1 {
			reported = false
		}
	}
	return hits
}

func hasSuspiciousMagicNumber(trimmed, stripped string) bool {
	if constDeclRe.MatchString(trimmed) {
		return false
	}
	// Ignore package/import/case/struct tag lines.
	if strings.HasPrefix(trimmed, "import ") || strings.HasPrefix(trimmed, "case ") {
		return false
	}
	found := magicNumberRe.FindAllString(stripped, -1)
	for _, token := range found {
		if strings.HasPrefix(token, "0x") || strings.HasPrefix(token, "0X") {
			continue
		}
		val, err := strconv.Atoi(token)
		if err != nil {
			continue
		}
		if isBenignNumber(val) {
			continue
		}
		return true
	}
	return false
}

func isBenignNumber(val int) bool {
	// HTTP status codes
	if val >= 200 && val <= 599 {
		return true
	}
	// Calendar years
	if val >= 1990 && val <= 2099 {
		return true
	}
	switch val {
	case 100, 128, 256, 512, 1000, 1024, 2048, 3000, 3600, 4096, 5432, 6379, 8000, 8080, 8192, 8443, 9000, 16384, 32768, 65535, 65536, 86400:
		return true
	}
	return false
}

func classifyCommentLine(trimmed string, inBlock bool) (bool, bool) {
	if trimmed == "" {
		return false, inBlock
	}
	if inBlock {
		if idx := strings.Index(trimmed, "*/"); idx >= 0 {
			rest := strings.TrimSpace(trimmed[idx+2:])
			return rest == "", false
		}
		return true, true
	}
	if strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "#") || strings.HasPrefix(trimmed, "--") {
		return true, false
	}
	if strings.HasPrefix(trimmed, "/*") {
		if idx := strings.Index(trimmed[2:], "*/"); idx >= 0 {
			rest := strings.TrimSpace(trimmed[idx+4:])
			return rest == "", false
		}
		return true, true
	}
	if strings.HasPrefix(trimmed, "*") {
		return true, false
	}
	return false, false
}

func (d *PatternDetector) countFunctionLengths(content string) map[int]int {
	lengths := make(map[int]int)
	lines := strings.Split(strings.ReplaceAll(content, "\r\n", "\n"), "\n")

	for index := 0; index < len(lines); {
		trimmed := strings.TrimSpace(lines[index])
		if isPythonFunction(trimmed) {
			baseIndent := indentation(lines[index])
			end := index + 1
			for end < len(lines) {
				candidate := strings.TrimSpace(lines[end])
				if candidate != "" && !strings.HasPrefix(candidate, "#") && indentation(lines[end]) <= baseIndent {
					break
				}
				end++
			}
			lengths[index+1] = end - index
			index = end
			continue
		}
		if !isBraceFunction(trimmed) {
			index++
			continue
		}

		depth := 0
		seenBrace := false
		end := index
		for end < len(lines) {
			open, closeB := braceDelta(lines[end])
			if open > 0 {
				seenBrace = true
			}
			depth += open - closeB
			if seenBrace && depth <= 0 {
				break
			}
			// A declaration ending before any brace has no body to measure.
			if !seenBrace && strings.HasSuffix(strings.TrimSpace(stripStringsAndComment(lines[end])), ";") {
				break
			}
			end++
		}
		if !seenBrace {
			index++
			continue
		}
		if end >= len(lines) {
			end = len(lines) - 1
		}
		lengths[index+1] = end - index + 1
		index = end + 1
	}
	return lengths
}

func (d *PatternDetector) GetSecurityIssues(matches []PatternMatch) []PatternMatch {
	security := make([]PatternMatch, 0)
	for _, match := range matches {
		if match.Category == "security" {
			security = append(security, match)
		}
	}
	return security
}

func (d *PatternDetector) GetQualityIssues(matches []PatternMatch) []PatternMatch {
	quality := make([]PatternMatch, 0)
	for _, match := range matches {
		if match.Category == "quality" {
			quality = append(quality, match)
		}
	}
	return quality
}

func isErrorNotHandledNearby(lines []string, index int) bool {
	line := strings.TrimSpace(lines[index])
	match := errorAssignmentRegex.FindStringSubmatch(stripStringsAndComment(line))
	if match == nil || strings.HasPrefix(line, "//") || strings.HasPrefix(line, "#") ||
		strings.HasPrefix(line, "if ") || strings.HasPrefix(line, "return ") ||
		strings.Contains(line, "; err != nil") || strings.Contains(line, "; err == nil") {
		return false
	}
	name := match[1]
	// The value may span lines (a closure, or a call taking one), so look for
	// the handling after the whole statement.
	last := statementEnd(lines, index)
	if last > index && usesName(lines[last], name) {
		return false
	}
	end := last + 6
	if end > len(lines) {
		end = len(lines)
	}
	for _, following := range lines[last+1 : end] {
		if strings.TrimSpace(following) == "return" || usesName(following, name) {
			return false
		}
	}
	return true
}

// statementEnd returns the line on which the brackets opened at index close.
func statementEnd(lines []string, index int) int {
	depth := 0
	for i := index; i < len(lines) && i < index+200; i++ {
		for _, c := range stripStringsAndComment(lines[i]) {
			switch c {
			case '(', '{', '[':
				depth++
			case ')', '}', ']':
				depth--
			}
		}
		if depth <= 0 {
			return i
		}
	}
	return index
}

// usesName reports whether line reads the variable name, as opposed to only
// assigning to it.
func usesName(line, name string) bool {
	code := stripStringsAndComment(line)
	// f-string or template interpolation: {err}, ${err.message}, {err!r}.
	if _, after, found := strings.Cut(line, "{"+name); found && after != "" && strings.IndexByte("}.!:", after[0]) >= 0 {
		return true
	}
	isWord := func(c byte) bool {
		return c == '_' || c >= '0' && c <= '9' || c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z'
	}
	for offset := 0; ; {
		at := strings.Index(code[offset:], name)
		if at < 0 {
			return false
		}
		start := offset + at
		end := start + len(name)
		offset = end
		if (start > 0 && isWord(code[start-1])) || (end < len(code) && isWord(code[end])) {
			continue
		}
		after := strings.TrimSpace(code[end:])
		if strings.HasPrefix(after, ":=") || (strings.HasPrefix(after, "=") && !strings.HasPrefix(after, "==")) {
			continue
		}
		return true
	}
}

// onlyPassBody reports whether the block opened at index holds just "pass".
func onlyPassBody(lines []string, index int) bool {
	nextCode := func(from int) int {
		for ; from < len(lines); from++ {
			if t := strings.TrimSpace(lines[from]); t != "" && !strings.HasPrefix(t, "#") {
				break
			}
		}
		return from
	}
	body := nextCode(index + 1)
	if body >= len(lines) {
		return false
	}
	statement := strings.TrimSpace(strings.SplitN(lines[body], "#", 2)[0])
	if statement != "pass" && statement != "..." {
		return false
	}
	after := nextCode(body + 1)
	return after >= len(lines) || indentation(lines[after]) <= indentation(lines[index])
}

// trailingComment returns the comment at the end of a line of code, or "".
func trailingComment(line string) string {
	var quote byte
	for index := 0; index < len(line); index++ {
		c := line[index]
		if quote != 0 {
			if c == '\\' {
				index++
			} else if c == quote {
				quote = 0
			}
			continue
		}
		spaced := index == 0 || line[index-1] == ' ' || line[index-1] == '\t'
		switch {
		case c == '\'' && index > 0 && (line[index-1] == '<' || line[index-1] == '&'):
			// Rust lifetime, not a string.
		case c == '"' || c == '\'' || c == '`':
			quote = c
		case strings.HasPrefix(line[index:], "//") || strings.HasPrefix(line[index:], "/*"),
			spaced && (c == '#' || strings.HasPrefix(line[index:], "-- ")):
			return line[index:]
		}
	}
	return ""
}

func isUnclosedResource(lines []string, index int) bool {
	line := strings.TrimSpace(lines[index])
	if !resourceOpenRegex.MatchString(line) || strings.Contains(line, "defer ") {
		return false
	}
	variable := ""
	if match := assignmentVarRegex.FindStringSubmatch(line); len(match) > 1 {
		variable = match[1]
	}
	end := index + 12
	if end > len(lines) {
		end = len(lines)
	}
	for _, following := range lines[index+1 : end] {
		trimmed := strings.TrimSpace(following)
		if variable != "" && strings.Contains(trimmed, variable+".Close(") {
			return false
		}
		if strings.Contains(trimmed, "defer ") && strings.Contains(trimmed, ".Close(") {
			return false
		}
	}
	return true
}

func isPythonFunction(trimmed string) bool {
	return strings.HasPrefix(trimmed, "def ") || strings.HasPrefix(trimmed, "async def ")
}

func isBraceFunction(trimmed string) bool {
	if strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "#") || strings.HasPrefix(trimmed, "*") {
		return false
	}
	if strings.HasPrefix(trimmed, "func ") || strings.HasPrefix(trimmed, "function ") ||
		strings.HasPrefix(trimmed, "fn ") || strings.HasPrefix(trimmed, "async function ") ||
		strings.HasPrefix(trimmed, "export function ") || strings.HasPrefix(trimmed, "export async function ") ||
		strings.HasPrefix(trimmed, "pub fn ") || strings.HasPrefix(trimmed, "pub async fn ") {
		return true
	}
	// "=" before "(" is a field initializer, not a method.
	paren := strings.Index(trimmed, "(")
	return (strings.HasPrefix(trimmed, "public ") || strings.HasPrefix(trimmed, "private ") ||
		strings.HasPrefix(trimmed, "protected ")) && paren >= 0 && !strings.Contains(trimmed[:paren], "=")
}

func indentation(line string) int {
	return len(line) - len(strings.TrimLeft(line, " \t"))
}

func braceDelta(line string) (int, int) {
	line = stripStringsAndComment(line)
	return strings.Count(line, "{"), strings.Count(line, "}")
}

func stripStringsAndComment(line string) string {
	var result strings.Builder
	var quote byte
	escaped := false
	for index := 0; index < len(line); index++ {
		char := line[index]
		if quote != 0 {
			if escaped {
				escaped = false
				continue
			}
			if char == '\\' {
				escaped = true
				continue
			}
			if char == quote {
				quote = 0
			}
			continue
		}
		if char == '/' && index+1 < len(line) && line[index+1] == '/' {
			break
		}
		if char == '#' {
			break
		}
		if char == '"' || char == '\'' || char == '`' {
			quote = char
			continue
		}
		result.WriteByte(char)
	}
	return result.String()
}

var (
	secretTokenRedactionRe  = regexp.MustCompile(`(AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|\bsk-[A-Za-z0-9_-]{20,}|xox[baprs]-[0-9A-Za-z-]{10,}|-----BEGIN (?:RSA |EC |DSA |OPENSSH )?PRIVATE KEY-----)`)
	secretQuotedRedactionRe = regexp.MustCompile(`([=:]>?\s*)(['"])([^'"\s]{8,})(['"])`)
)

// safeSnippet is a source line as it may be echoed in a result: every match
// quotes its line, whatever it was found for.
func safeSnippet(line string) string {
	if hardcodedSecretRe.MatchString(line) {
		return redactSecretLine(line)
	}
	redacted := secretTokenRedactionRe.ReplaceAllString(line, "[REDACTED]")
	if credentialNameRe.MatchString(line) {
		redacted = secretQuotedRedactionRe.ReplaceAllString(redacted, "${1}${2}[REDACTED]${4}")
	}
	return redacted
}

// redactSecretLine masks literal credential values before returning static
// analysis matches so raw secrets are never echoed through MCP responses.
func redactSecretLine(line string) string {
	redacted := secretTokenRedactionRe.ReplaceAllString(line, "[REDACTED]")
	redacted = secretQuotedRedactionRe.ReplaceAllString(redacted, "${1}${2}[REDACTED]${4}")
	if redacted == line {
		return "[REDACTED secret value]"
	}
	return redacted
}
