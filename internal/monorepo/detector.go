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

func NewMonorepoDetector() *MonorepoDetector {
	return &MonorepoDetector{}
}

func (d *MonorepoDetector) Detect(root string) ([]Project, error) {
	var projects []Project

	indicators := []string{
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

	if rootProject := d.detectProject(root, indicators); rootProject != nil {
		projects = append(projects, *rootProject)
	}

	err := filepath.Walk(root, func(path string, info os.FileInfo, err error) error {
		if err != nil {
			return err
		}

		if info.IsDir() {
			dirName := info.Name()
			if strings.HasPrefix(dirName, ".") ||
				dirName == "node_modules" ||
				dirName == "vendor" ||
				dirName == "target" ||
				dirName == "dist" ||
				dirName == "build" ||
				dirName == "__pycache__" {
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

func (d *MonorepoDetector) detectProject(path string, indicators []string) *Project {
	var projectType, language string
	var modules []string

	for _, indicator := range indicators {
		fullPath := filepath.Join(path, indicator)
		if _, err := os.Stat(fullPath); err == nil {
			switch indicator {
			case "go.work", "go.mod":
				projectType = "go"
				language = "Go"
			case "package.json", "pnpm-workspace.yaml", "turbo.json", "lerna.json", "nx.json", "rush.json":
				projectType = "javascript"
				language = "JavaScript/TypeScript"
				if pkgs := d.findWorkspaces(path); len(pkgs) > 0 {
					modules = pkgs
				}
			case "Cargo.toml":
				projectType = "rust"
				language = "Rust"
			case "pyproject.toml", "Pipfile":
				projectType = "python"
				language = "Python"
			case "pom.xml":
				projectType = "maven"
				language = "Java"
			case "build.gradle", "build.gradle.kts":
				projectType = "gradle"
				language = "Java/Kotlin"
			}
			break
		}
	}

	if projectType == "" {
		return nil
	}

	return &Project{
		Path:     path,
		Name:     filepath.Base(path),
		Type:     projectType,
		Language: language,
		Modules:  modules,
	}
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
		globPath := filepath.Join(root, filepath.FromSlash(cleaned))
		matches, _ := filepath.Glob(globPath)
		for _, match := range matches {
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
