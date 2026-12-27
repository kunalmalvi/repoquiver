package smartsearch

import (
	"fmt"
	"strings"
	"testing"
)

func TestSummariesStateOnlyWhatTheEvidenceSupports(t *testing.T) {
	summarizer := NewSummarizer()
	summarize := func(path, content string) string {
		return summarizer.GenerateQuickSummary(summarizer.SummarizeFile(path, content, nil, nil))
	}

	prices := summarize("src/latest_prices.py", "def get(p):\n    return p[-1]\n")
	if strings.Contains(prices, "Test") || strings.Contains(prices, "testing") || !strings.Contains(prices, "1 function(s)") {
		t.Errorf("latest_prices.py:\n%s", prices)
	}

	var math strings.Builder
	math.WriteString("import x from 'y'\n// session token password\n")
	for i := 0; i < 80; i++ {
		fmt.Fprintf(&math, "export const fn%d = (a: number) => a + %d\n", i, i)
	}
	math.WriteString("export const label = 'create read update delete query database'\n")
	out := summarize("src/client/math.ts", math.String())
	for _, claim := range []string{"CRUD", "Authentication", "database", "crypto", "networking"} {
		if strings.Contains(out, claim) {
			t.Errorf("unsupported claim %q:\n%s", claim, out)
		}
	}
	if !strings.Contains(out, "80 function(s)") {
		t.Errorf("indexed arrow functions must be counted:\n%s", out)
	}

	for _, path := range []string{"Author.java", "clients/reader.go", "src/contest.py"} {
		if got := NewSemanticSearch().DetectConcepts(path, ""); len(got) != 0 {
			t.Errorf("%s: path must match whole segments, got %v", path, got)
		}
	}
	if out := summarize("internal/auth/login.go", "package auth\nfunc Login() {}\n"); !strings.Contains(out, "Authentication") {
		t.Errorf("a path match is evidence:\n%s", out)
	}
}
