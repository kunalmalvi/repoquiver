package indexer

import (
	"strings"
	"testing"
)

func indexProject(t *testing.T, files map[string]string) *Indexer {
	t.Helper()
	root := t.TempDir()
	for rel, content := range files {
		writeFile(t, root, rel, content)
	}
	idx := newTestIndexer(t, root)
	if _, err := idx.Index(""); err != nil {
		t.Fatal(err)
	}
	return idx
}

func expectDependencies(t *testing.T, idx *Indexer, want map[string]string) {
	t.Helper()
	for file, deps := range want {
		entry, ok := idx.GetFileInfo(file)
		if !ok {
			t.Errorf("%s is not indexed", file)
			continue
		}
		if got := strings.Join(entry.Resolved, " "); got != deps {
			t.Errorf("%s depends on %q, want %q", file, got, deps)
		}
	}
}

func TestResolvePythonSubmodulesAndSubdirectoryRoots(t *testing.T) {
	idx := indexProject(t, map[string]string{
		"app/__init__.py":         "",
		"app/models.py":           "class User:\n    pass\n",
		"app/svc.py":              "from app import (\n    models,  # ORM\n)\n",
		"app/api.py":              "from app import models as m, missing\nfrom . import models\n",
		"backend/pkg/__init__.py": "",
		"backend/pkg/core.py":     "X = 1\n",
		"backend/pkg/use.py":      "from pkg.core import X\nimport pkg.core\n",
		"tests/test_core.py":      "from pkg import core\n",
		"other/logging/a.py":      "",
		"other/run.py":            "import logging\n",
	})
	expectDependencies(t, idx, map[string]string{
		"app/svc.py":         "app/__init__.py app/models.py",
		"app/api.py":         "app/__init__.py app/models.py",
		"backend/pkg/use.py": "backend/pkg/core.py",
		"tests/test_core.py": "backend/pkg/core.py",
		"other/run.py":       "",
	})
}

func TestResolveJavaAcrossSourceRoots(t *testing.T) {
	idx := indexProject(t, map[string]string{
		"core/src/main/java/com/x/User.java":      "package com.x;\npublic class User {}\n",
		"web/src/main/java/com/x/web/C.java":      "package com.x.web;\nimport com.x.User;\nimport java.util.List;\npublic class C {}\n",
		"web/src/test/java/com/x/web/CTest.java":  "package com.x.web;\nimport static com.x.web.C.run;\npublic class CTest {}\n",
		"other/src/main/java/com/x/web/C2.java":   "package com.x.web;\npublic class C2 {}\n",
		"other/src/main/java/com/y/Missing2.java": "package com.y;\nimport com.y.Nope;\npublic class Missing2 {}\n",
	})
	expectDependencies(t, idx, map[string]string{
		"web/src/main/java/com/x/web/C.java":      "core/src/main/java/com/x/User.java",
		"web/src/test/java/com/x/web/CTest.java":  "web/src/main/java/com/x/web/C.java",
		"other/src/main/java/com/y/Missing2.java": "",
	})
}

func TestResolveTSConfigExtendsAndNearest(t *testing.T) {
	idx := indexProject(t, map[string]string{
		"tsconfig.json":              `{"extends":"./tsconfig.base"}`,
		"tsconfig.base.json":         `{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["libs/*"]}}}`,
		"libs/util.ts":               "export const u=1\n",
		"src/main.ts":                "import {u} from '@lib/util'\n",
		"packages/web/tsconfig.json": `{"compilerOptions":{"paths":{"#/*":["./src/*"]}}}`,
		"packages/web/src/h.ts":      "export const h=1\n",
		"packages/web/src/i.ts":      "import {h} from '#/h'\nimport {u} from '@lib/util'\n",
	})
	expectDependencies(t, idx, map[string]string{
		"src/main.ts":           "libs/util.ts",
		"packages/web/src/i.ts": "libs/util.ts packages/web/src/h.ts",
	})
}

func TestResolveCIncludesNameFilesOnly(t *testing.T) {
	idx := indexProject(t, map[string]string{
		"main.cpp":            "#include <string>\n#include <memory>\n#include \"string/pool.hpp\"\n#include <lib/a.h>\n",
		"string/pool.hpp":     "int a;\n",
		"memory/arena.cpp":    "int b;\n",
		"include/lib/a.h":     "int c;\n",
		"string/unrelated.cc": "int d;\n",
	})
	expectDependencies(t, idx, map[string]string{"main.cpp": "include/lib/a.h string/pool.hpp"})
}

func TestResolveRustModules(t *testing.T) {
	idx := indexProject(t, map[string]string{
		"Cargo.toml": "[package]\nname='x'\n",
		"src/lib.rs": "mod net;\npub mod types;\n",
		"src/net.rs": "mod tcp;\nuse crate::{\n    types::Config, // one\n    types::Other,\n};\n" +
			"#[cfg(test)]\nmod tests {\n    use super::*;\n}\n",
		"src/net/tcp.rs": "use super::helper;\nuse crate::{types::{Config, Other}, more::{self, Thing}};\n",
		"src/types.rs":   "pub struct Config;\npub struct Other;\n",
		"src/more.rs":    "pub struct Thing;\n",
	})
	expectDependencies(t, idx, map[string]string{
		"src/net.rs":     "src/net/tcp.rs src/types.rs",
		"src/net/tcp.rs": "src/more.rs src/net.rs src/types.rs",
	})
}

func TestImpactWithoutResolverIsUnknown(t *testing.T) {
	idx := indexProject(t, map[string]string{
		"A.cs": "namespace N { public class A {} }\n",
		"a.go": "package a\n",
	})
	report, ok := idx.AnalyzeImpact(ImpactOptions{FilePath: "A.cs"})
	if !ok || report.RiskLevel != "unknown" {
		t.Fatalf("expected unknown risk, got %+v", report)
	}
	if note := DependencyNote("A.cs"); !strings.Contains(note, "C#") {
		t.Fatalf("expected a note naming C#, got %q", note)
	}
	if report, _ := idx.AnalyzeImpact(ImpactOptions{FilePath: "a.go"}); report.RiskLevel != "low" || DependencyNote("a.go") != "" {
		t.Fatalf("Go has a resolver: %+v", report)
	}
}
