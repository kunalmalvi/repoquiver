package smartsearch

import (
	"strings"
	"testing"
)

func patternsFound(matches []PatternMatch) map[string]int {
	found := make(map[string]int)
	for _, match := range matches {
		found[match.Pattern]++
	}
	return found
}

func TestPatternDetectorFindsRealIssues(t *testing.T) {
	source := `package main

var apiKey = "sk-1234567890abcdefghijklmnop"

func load() {
	f, err := os.Open("x")
	data := read(f)
	_ = data
}
`
	matches := NewPatternDetector().AnalyzeFile(source)
	found := patternsFound(matches)
	for _, want := range []string{"HardcodedSecret", "ErrorNotReturned", "UnclosedResource"} {
		if found[want] == 0 {
			t.Fatalf("expected %s, got %v", want, found)
		}
	}
	for _, m := range matches {
		if m.Pattern == "HardcodedSecret" {
			if strings.Contains(m.Content, "sk-1234567890abcdefghijklmnop") {
				t.Fatalf("HardcodedSecret leaked raw secret value: %s", m.Content)
			}
			if !strings.Contains(m.Content, "[REDACTED]") {
				t.Fatalf("HardcodedSecret must redact secret value: %s", m.Content)
			}
		}
	}
}

func TestPatternDetectorAvoidsCommonFalsePositives(t *testing.T) {
	source := `package main

func load() error {
	if err := run(); err != nil {
		return err
	}
	f, err := os.Open("x")
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	return nil
}
`
	found := patternsFound(NewPatternDetector().AnalyzeFile(source))
	if found["ErrorNotReturned"] > 0 || found["UnclosedResource"] > 0 {
		t.Fatalf("handled errors and closed files must not be flagged: %v", found)
	}
}

func TestLongFunctionDetection(t *testing.T) {
	body := strings.Repeat("\tx++\n", 120)
	source := "package main\n\nfunc long() {\n" + body + "}\n\nfunc short() {\n\tx++\n}\n"
	matches := NewPatternDetector().AnalyzeFile(source)
	long := 0
	for _, match := range matches {
		if match.Pattern == "LongFunction" {
			long++
			if match.Line != 3 {
				t.Fatalf("long function reported at line %d, want 3", match.Line)
			}
		}
	}
	if long != 1 {
		t.Fatalf("expected exactly one long function, got %d", long)
	}
}

func TestConceptSearch(t *testing.T) {
	search := NewSemanticSearch()
	cases := map[string]string{
		"auth":                "authentication",
		"database queries":    "database",
		"how does login work": "authentication",
		"error handling":      "error_handling",
	}
	for query, want := range cases {
		if got := search.SearchByConcept(query); len(got) == 0 || got[0] != want {
			t.Fatalf("SearchByConcept(%q) = %v, want %s first", query, got, want)
		}
	}
}

func TestDetectConceptsRanksByStrength(t *testing.T) {
	search := NewSemanticSearch()
	if got := search.DetectConcepts("util/with.go", "package util\nfunc with() {}\n"); len(got) != 0 {
		t.Fatalf("short substrings must not produce concepts: %v", got)
	}
	content := "package store\n// query the database table\nfunc Query() {}\nfunc migrate(schema string) {}\n// one session mention\n"
	got := search.DetectConcepts("internal/store/repository.go", content)
	if len(got) == 0 || got[0] != "database" {
		t.Fatalf("expected database first, got %v", got)
	}
	for _, concept := range got {
		if concept == "authentication" {
			t.Fatalf("a single passing mention must not label the file: %v", got)
		}
	}
}

func TestRefactoringDetectorIgnoresIdiomaticNilChecks(t *testing.T) {
	source := strings.Repeat("if err != nil {\n\treturn err\n}\n", 10)
	for _, refactoring := range NewRefactoringDetector().AnalyzeFile(source) {
		if refactoring.Title == "Explicit Null Check" {
			t.Fatal("Go nil checks must not be flagged")
		}
	}
	js := "if (user === null) {\n  return;\n}\n"
	flagged := false
	for _, refactoring := range NewRefactoringDetector().AnalyzeFile(js) {
		if refactoring.Title == "Explicit Null Check" {
			flagged = true
		}
	}
	if !flagged {
		t.Fatal("JavaScript null checks should still be reported")
	}
}

func TestSecurityAndComplexityDetectors(t *testing.T) {
	source := `package vuln

import (
	"crypto/md5"
	"crypto/tls"
	"fmt"
	"os/exec"
)

// apiKey = "sk-1234567890abcdefghijklmnop" comment should be ignored
const StatusOK = 200
const Port = 8080

func run(user string) {
	_ = fmt.Sprintf("SELECT * FROM users WHERE name = '%s'", user)
	_ = exec.Command("sh", "-c", "ls "+user)
	_ = tls.Config{InsecureSkipVerify: true}
	_ = md5.New()
	if a {
		if b {
			if c {
				if d {
					if e {
						_ = 98765
					}
				}
			}
		}
	}
}
`
	found := patternsFound(NewPatternDetector().AnalyzeFile(source))
	for _, want := range []string{"SQLInjection", "CommandInjection", "InsecureTLS", "WeakCrypto", "NestedCallbacks", "MagicNumber"} {
		if found[want] == 0 {
			t.Fatalf("expected %s, got %v", want, found)
		}
	}
	if found["HardcodedSecret"] != 0 {
		t.Fatalf("commented secret must not be flagged: %v", found)
	}
	// Only 98765 should trigger MagicNumber, not 200 or 8080.
	if found["MagicNumber"] != 1 {
		t.Fatalf("expected exactly 1 magic number (98765), got %d", found["MagicNumber"])
	}

	// Cyclomatic complexity + duplicate code detection.
	var complexFn strings.Builder
	complexFn.WriteString("package complex\n\nfunc branchy(x int) int {\n")
	for i := 0; i < 18; i++ {
		complexFn.WriteString("\tif x == 1 {\n\t\treturn 1\n\t}\n")
	}
	complexFn.WriteString("\treturn 0\n}\n")
	refs := NewRefactoringDetector().AnalyzeFile(complexFn.String())
	hasComplexity := false
	hasDup := false
	for _, r := range refs {
		if r.Title == "High Cyclomatic Complexity" {
			hasComplexity = true
		}
		if r.Title == "Potential Duplicate Code" {
			hasDup = true
		}
	}
	if !hasComplexity || !hasDup {
		t.Fatalf("expected complexity & duplicate findings, got %+v", refs)
	}
}
