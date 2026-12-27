package contextpack

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/kunalmalvi/repoquiver/internal/indexer"
	"github.com/kunalmalvi/repoquiver/internal/storage"
)

func indexed(t *testing.T, files map[string]string) *indexer.Indexer {
	t.Helper()
	root := t.TempDir()
	for rel, content := range files {
		full := filepath.Join(root, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	idx := indexer.New(root, 2, storage.NewMemoryStorage())
	t.Cleanup(func() { _ = idx.Close() })
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	return idx
}

func TestRenderedContextStaysWithinBudget(t *testing.T) {
	files := map[string]string{}
	for i := 0; i < 40; i++ {
		var content strings.Builder
		for j := 0; j < 40; j++ {
			if j != i {
				fmt.Fprintf(&content, "import {v%d} from \"../module_number_%d/service_implementation\"\n", j, j)
			}
		}
		fmt.Fprintf(&content, "export const v%d = 1 // billing\n", i)
		files[fmt.Sprintf("src/features/module_number_%d/service_implementation.ts", i)] = content.String()
	}
	idx := indexed(t, files)
	for _, budget := range []int{500, 2000, 8000} {
		result, err := Build(idx, Request{Task: "billing " + strings.Repeat("long task ", 100), Budget: budget, MaxFiles: 50})
		if err != nil {
			t.Fatal(err)
		}
		actual := indexer.EstimateTokens(Render(result))
		if actual > budget || result.Used != actual || len(result.Entries) == 0 {
			t.Fatalf("budget %d: rendered %d tokens, reported %d, %d entries", budget, actual, result.Used, len(result.Entries))
		}
	}
}

func TestExcerptShowsTheMatchNotJustTheHeader(t *testing.T) {
	var content strings.Builder
	content.WriteString("package x\n\nimport (\n")
	for i := 0; i < 8; i++ {
		fmt.Fprintf(&content, "\t\"example.com/dependency/package%d\"\n", i)
	}
	content.WriteString(")\n\n")
	for i := 0; i < 30; i++ {
		fmt.Fprintf(&content, "func pad%d() {}\n", i)
	}
	content.WriteString("func ProcessRefund() {\n")
	for i := 0; i < 70; i++ {
		fmt.Fprintf(&content, "\tlog(\"step number %d of the refund pipeline processing\")\n", i)
	}
	content.WriteString("}\n")
	for i := 0; i < 400; i++ {
		fmt.Fprintf(&content, "func tail%d() { println(%d) }\n", i, i)
	}
	idx := indexed(t, map[string]string{"refund.go": content.String()})
	result, err := Build(idx, Request{Task: "ProcessRefund", Budget: 1000})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Entries) != 1 || !strings.Contains(result.Entries[0].Body, "func ProcessRefund() {") {
		t.Fatalf("expected a window around the match, got %+v", result.Entries)
	}
}

func TestDependentReasonSaysItImportsTheHit(t *testing.T) {
	idx := indexed(t, map[string]string{
		"guard.ts":  "export function checkRequest() { return true }\n",
		"server.ts": "import {checkRequest} from './guard'\nexport const app = 1\n",
	})
	result, err := Build(idx, Request{Task: "checkRequest"})
	if err != nil {
		t.Fatal(err)
	}
	out := Render(result)
	if strings.Contains(out, "used by guard.ts") || !strings.Contains(out, "imports guard.ts") {
		t.Fatalf("server.ts imports guard.ts:\n%s", out)
	}
}
