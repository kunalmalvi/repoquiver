package monorepo

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
)

type Project struct {
	Path     string   `json:"path"`
	Name     string   `json:"name"`
	Type     string   `json:"type"`
	Language string   `json:"language"`
	Modules  []string `json:"modules"`
}

type MonorepoDetector struct{}

// Indicators are the files that mark a project directory. Every caller should
// use this list so that they agree about what a directory is.
var Indicators = []string{
	"go.work",
	"go.mod",
	"pnpm-workspace.yaml",
	"turbo.json",
	"nx.json",
	"lerna.json",
	"rush.json",
	"package.json",
	"Cargo.toml",
	"pyproject.toml",
	"Pipfile",
	"pom.xml",
	"build.gradle",
	"build.gradle.kts",
}

func NewMonorepoDetector() *MonorepoDetector {
	return &MonorepoDetector{}
}

func (d *MonorepoDetector) Detect(root string) ([]Project, error) {
	var projects []Project

	indicators := Indicators

	if rootProject := d.detectProject(root, indicators); rootProject != nil {
		projects = append(projects, *rootProject)
	}

	err := filepath.Walk(root, func(path string, info os.FileInfo, err error) error {
		if err != nil {
			return err
		}

		if info.IsDir() {
			if skipDir(info.Name()) {
				if path != root {
					return filepath.SkipDir
				}
			}
			return nil
		}

		for _, indicator := range indicators {
			if info.Name() == indicator {
				projectDir := filepath.Dir(path)
				if projectDir != root && projectDir != filepath.Dir(root) {
					if proj := d.detectProject(projectDir, indicators); proj != nil {
						exists := false
						for _, p := range projects {
							if p.Path == proj.Path {
								exists = true
								break
							}
						}
						if !exists {
							projects = append(projects, *proj)
						}
					}
				}
			}
		}

		return nil
	})

	return projects, err
}

// kindPriority settles ties between languages, so the answer never depends on
// the order of a caller's indicator list.
var kindPriority = []string{"go", "javascript", "rust", "python", "maven", "gradle"}

var kindLanguage = map[string]string{
	"go":         "Go",
	"javascript": "JavaScript/TypeScript",
	"rust":       "Rust",
	"python":     "Python",
	"maven":      "Java",
	"gradle":     "Java/Kotlin",
}

var kindExtensions = map[string][]string{
	"go":         {".go"},
	"javascript": {".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts", ".vue", ".svelte"},
	"rust":       {".rs"},
	"python":     {".py"},
	"maven":      {".java", ".kt"},
	"gradle":     {".java", ".kt"},
}

// maxEvidenceEntries bounds the walk that counts source files.
const maxEvidenceEntries = 20000

func (d *MonorepoDetector) detectProject(path string, indicators []string) *Project {
	found := map[string]bool{}
	for _, indicator := range indicators {
		if _, err := os.Stat(filepath.Join(path, indicator)); err != nil {
			continue
		}
		switch indicator {
		case "go.work", "go.mod":
			found["go"] = true
		case "package.json", "pnpm-workspace.yaml", "turbo.json", "lerna.json", "nx.json", "rush.json":
			found["javascript"] = true
		case "Cargo.toml":
			found["rust"] = true
		case "pyproject.toml", "Pipfile":
			found["python"] = true
		case "pom.xml":
			found["maven"] = true
		case "build.gradle", "build.gradle.kts":
			found["gradle"] = true
		}
	}

	if len(found) == 0 {
		return nil
	}

	projectType := primaryKind(path, found)
	var modules []string
	if found["javascript"] {
		modules = d.findWorkspaces(path)
	}

	return &Project{
		Path:     path,
		Name:     filepath.Base(path),
		Type:     projectType,
		Language: kindLanguage[projectType],
		Modules:  modules,
	}
}

// primaryKind picks, among the kinds that have a marker file, the one with the
// most source files. A Go service with a package.json for tooling is Go.
func primaryKind(path string, found map[string]bool) string {
	extensions := map[string]int{}
	if len(found) > 1 {
		entries := 0
		_ = filepath.WalkDir(path, func(filePath string, entry os.DirEntry, err error) error {
			if entries++; entries > maxEvidenceEntries {
				return filepath.SkipAll
			}
			if err != nil {
				return nil
			}
			if entry.IsDir() {
				if filePath != path && skipDir(entry.Name()) {
					return filepath.SkipDir
				}
				return nil
			}
			extensions[strings.ToLower(filepath.Ext(entry.Name()))]++
			return nil
		})
	}
	best, bestCount := "", -1
	for _, kind := range kindPriority {
		if !found[kind] {
			continue
		}
		count := 0
		for _, extension := range kindExtensions[kind] {
			count += extensions[extension]
		}
		if count > bestCount {
			best, bestCount = kind, count
		}
	}
	return best
}

func skipDir(name string) bool {
	return strings.HasPrefix(name, ".") ||
		name == "node_modules" ||
		name == "vendor" ||
		name == "target" ||
		name == "dist" ||
		name == "build" ||
		name == "__pycache__"
}

func (d *MonorepoDetector) findWorkspaces(root string) []string {
	patterns := readPackageJSONWorkspaces(root)
	if len(patterns) == 0 {
		return nil
	}

	seen := make(map[string]struct{})
	var workspaces []string
	for _, pattern := range patterns {
		cleaned := strings.TrimSpace(pattern)
		if cleaned == "" || strings.HasPrefix(cleaned, "!") {
			continue
		}
		// A pattern such as "../*" must not list directories outside the
		// project, whether by name or through a link.
		globPath := filepath.Join(root, filepath.FromSlash(cleaned))
		if !within(root, globPath) {
			continue
		}
		matches, _ := filepath.Glob(globPath)
		for _, match := range matches {
			if !resolvesWithin(root, match) {
				continue
			}
			if info, err := os.Stat(match); err == nil && info.IsDir() {
				if _, ok := seen[match]; !ok {
					seen[match] = struct{}{}
					workspaces = append(workspaces, match)
				}
			}
		}
	}
	return workspaces
}

func within(root, path string) bool {
	rel, err := filepath.Rel(root, path)
	return err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

func resolvesWithin(root, path string) bool {
	realRoot, rootErr := filepath.EvalSymlinks(root)
	realPath, pathErr := filepath.EvalSymlinks(path)
	return rootErr == nil && pathErr == nil && within(realRoot, realPath)
}

func readPackageJSONWorkspaces(root string) []string {
	raw, err := os.ReadFile(filepath.Join(root, "package.json"))
	if err != nil {
		return nil
	}
	var pkg struct {
		Workspaces json.RawMessage `json:"workspaces"`
	}
	if err := json.Unmarshal(raw, &pkg); err != nil || len(pkg.Workspaces) == 0 {
		return nil
	}
	var list []string
	if err := json.Unmarshal(pkg.Workspaces, &list); err == nil {
		return list
	}
	var obj struct {
		Packages []string `json:"packages"`
	}
	if err := json.Unmarshal(pkg.Workspaces, &obj); err == nil {
		return obj.Packages
	}
	return nil
}

func hasCargoWorkspace(root string) bool {
	raw, err := os.ReadFile(filepath.Join(root, "Cargo.toml"))
	if err != nil {
		return false
	}
	return strings.Contains(string(raw), "[workspace]")
}

func DetectMonorepoType(root string) string {
	checks := []struct {
		file         string
		monorepoType string
	}{
		{"go.work", "Go workspace"},
		{"pnpm-workspace.yaml", "pnpm workspaces"},
		{"turbo.json", "Turborepo"},
		{"nx.json", "Nx"},
		{"lerna.json", "Lerna"},
		{"rush.json", "Rush"},
		{"WORKSPACE", "Bazel"},
		{"MODULE.bazel", "Bazel"},
		{"pom.xml", "Maven"},
		{"settings.gradle", "Gradle"},
		{"settings.gradle.kts", "Gradle"},
	}
	for _, check := range checks {
		if _, err := os.Stat(filepath.Join(root, check.file)); err == nil {
			return check.monorepoType
		}
	}
	if len(readPackageJSONWorkspaces(root)) > 0 {
		return "npm/yarn workspaces"
	}
	if hasCargoWorkspace(root) {
		return "Cargo workspace"
	}
	return ""
}

func (d *MonorepoDetector) DetectProject(path string, indicators []string) *Project {
	return d.detectProject(path, indicators)
}
