package indexer

import (
	"encoding/json"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"

	"github.com/kunalmalvi/repoquiver/internal/graph"
)

type goModule struct {
	modulePath string
	relDir     string // "" for root, or "services/api"
}

type tsPathAlias struct {
	prefix  string
	targets []string
}

// importResolver maps raw import strings to indexed files in the project.
type importResolver struct {
	root       string
	goModules  []goModule
	tsBaseURL  string
	tsAliases  []tsPathAlias
	files      map[string]struct{}
	dirs       map[string][]string
	rustCrates map[string]string // dir prefix -> crate src dir
}

func newImportResolver(root string, files []graph.FileSnapshot) *importResolver {
	resolver := &importResolver{
		root:       root,
		files:      make(map[string]struct{}, len(files)),
		dirs:       make(map[string][]string),
		rustCrates: make(map[string]string),
	}
	for _, file := range files {
		resolver.files[file.Path] = struct{}{}
		dir := path.Dir(file.Path)
		resolver.dirs[dir] = append(resolver.dirs[dir], file.Path)
		if file.Language == "rs" {
			// Detect crate src root for each Rust file (e.g. "crates/foo/src" or "src").
			if idx := strings.Index(file.Path, "/src/"); idx >= 0 {
				resolver.rustCrates[file.Path[:idx]] = file.Path[:idx+4]
			} else if strings.HasPrefix(file.Path, "src/") {
				resolver.rustCrates[""] = "src"
			}
		}
	}
	for dir := range resolver.dirs {
		sort.Strings(resolver.dirs[dir])
	}
	resolver.loadGoModules()
	resolver.loadTSConfig()
	return resolver
}

// loadGoModules finds root and sub-module go.mod files so Go monorepos resolve
// internal imports accurately without reading ignored/dependency directories.
func (r *importResolver) loadGoModules() {
	seen := make(map[string]bool)
	tryFile := func(fullPath string) {
		relDir, err := filepath.Rel(r.root, filepath.Dir(fullPath))
		if err != nil {
			return
		}
		relDir = filepath.ToSlash(relDir)
		if relDir == "." {
			relDir = ""
		}
		if seen[relDir] {
			return
		}
		data, err := os.ReadFile(fullPath)
		if err != nil {
			return
		}
		for _, line := range strings.Split(string(data), "\n") {
			fields := strings.Fields(line)
			if len(fields) >= 2 && fields[0] == "module" {
				mod := strings.Trim(fields[1], "\"`")
				seen[relDir] = true
				r.goModules = append(r.goModules, goModule{modulePath: mod, relDir: relDir})
				break
			}
		}
	}
	tryFile(filepath.Join(r.root, "go.mod"))
	// Also scan up to 3 levels deep for monorepo go.mod files.
	_ = filepath.WalkDir(r.root, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return nil
		}
		if d.IsDir() {
			name := d.Name()
			if p != r.root && (isHidden(name) || alwaysSkipped[name] || fallbackSkipped[name]) {
				return filepath.SkipDir
			}
			rel, _ := filepath.Rel(r.root, p)
			if strings.Count(filepath.ToSlash(rel), "/") >= 3 {
				return filepath.SkipDir
			}
			return nil
		}
		if d.Name() == "go.mod" {
			tryFile(p)
		}
		return nil
	})
	// Longest module path first so nested modules win over root modules.
	sort.Slice(r.goModules, func(i, j int) bool {
		return len(r.goModules[i].modulePath) > len(r.goModules[j].modulePath)
	})
}

// loadTSConfig parses compilerOptions.baseUrl and compilerOptions.paths from
// tsconfig.json or jsconfig.json (tolerating JSONC comments and trailing commas).
func (r *importResolver) loadTSConfig() {
	for _, name := range []string{"tsconfig.json", "jsconfig.json"} {
		data, err := os.ReadFile(filepath.Join(r.root, name))
		if err != nil {
			continue
		}
		var cfg struct {
			CompilerOptions struct {
				BaseURL string              `json:"baseUrl"`
				Paths   map[string][]string `json:"paths"`
			} `json:"compilerOptions"`
		}
		if err := json.Unmarshal([]byte(stripJSONC(string(data))), &cfg); err != nil {
			continue
		}
		base := strings.TrimPrefix(path.Clean(filepath.ToSlash(cfg.CompilerOptions.BaseURL)), "./")
		if base == "." {
			base = ""
		}
		r.tsBaseURL = base
		for alias, targets := range cfg.CompilerOptions.Paths {
			prefix := strings.TrimSuffix(alias, "*")
			cleaned := make([]string, 0, len(targets))
			for _, t := range targets {
				t = strings.TrimSuffix(filepath.ToSlash(t), "*")
				t = strings.TrimPrefix(t, "./")
				if base != "" && !strings.HasPrefix(t, base+"/") && t != base {
					t = path.Join(base, t)
				}
				cleaned = append(cleaned, t)
			}
			if len(cleaned) > 0 {
				r.tsAliases = append(r.tsAliases, tsPathAlias{prefix: prefix, targets: cleaned})
			}
		}
		sort.Slice(r.tsAliases, func(i, j int) bool {
			return len(r.tsAliases[i].prefix) > len(r.tsAliases[j].prefix)
		})
		return
	}
}

func (r *importResolver) resolve(from, language string, imports []string) []string {
	resolved := make(map[string]bool)
	for _, imported := range imports {
		for _, candidate := range r.resolveOne(from, language, imported) {
			if candidate != from {
				resolved[candidate] = true
			}
		}
	}
	result := make([]string, 0, len(resolved))
	for candidate := range resolved {
		result = append(result, candidate)
	}
	sort.Strings(result)
	return result
}

func (r *importResolver) resolveOne(from, language, imported string) []string {
	imported = strings.TrimSpace(imported)
	if imported == "" {
		return nil
	}
	switch language {
	case "go":
		for _, mod := range r.goModules {
			if imported == mod.modulePath || strings.HasPrefix(imported, mod.modulePath+"/") {
				sub := strings.TrimPrefix(strings.TrimPrefix(imported, mod.modulePath), "/")
				dir := sub
				if mod.relDir != "" {
					dir = path.Join(mod.relDir, sub)
				}
				if dir == "" {
					dir = "."
				}
				// Importers never see another package's _test.go files.
				files := make([]string, 0)
				for _, file := range r.filesInDir(dir, ".go") {
					if !strings.HasSuffix(file, "_test.go") {
						files = append(files, file)
					}
				}
				return files
			}
		}
	case "js", "ts":
		if strings.HasPrefix(imported, ".") {
			return r.jsCandidates(path.Join(path.Dir(from), imported))
		}
		// Match tsconfig.json / jsconfig.json path aliases first.
		for _, alias := range r.tsAliases {
			if strings.HasPrefix(imported, alias.prefix) {
				rest := strings.TrimPrefix(imported, alias.prefix)
				for _, target := range alias.targets {
					if found := r.jsCandidates(path.Join(target, rest)); len(found) > 0 {
						return found
					}
				}
			}
		}
		// Fallback common aliases (@/ -> src/, ~/ -> src/).
		if strings.HasPrefix(imported, "@/") {
			if found := r.jsCandidates(path.Join("src", strings.TrimPrefix(imported, "@/"))); len(found) > 0 {
				return found
			}
			return r.jsCandidates(strings.TrimPrefix(imported, "@/"))
		}
		if strings.HasPrefix(imported, "~/") {
			return r.jsCandidates(path.Join("src", strings.TrimPrefix(imported, "~/")))
		}
		if r.tsBaseURL != "" {
			if found := r.jsCandidates(path.Join(r.tsBaseURL, imported)); len(found) > 0 {
				return found
			}
		}
	case "py":
		if strings.HasPrefix(imported, ".") {
			level := len(imported) - len(strings.TrimLeft(imported, "."))
			baseDir := path.Dir(from)
			for level > 1 {
				baseDir = path.Dir(baseDir)
				level--
			}
			remainder := strings.TrimLeft(imported, ".")
			remainder = strings.ReplaceAll(remainder, ".", "/")
			if remainder == "" {
				return r.pyCandidates(baseDir)
			}
			return r.pyCandidates(path.Join(baseDir, remainder))
		}
		rel := strings.ReplaceAll(imported, ".", "/")
		if found := r.pyCandidates(rel); len(found) > 0 {
			return found
		}
		return r.pyCandidates(path.Join("src", rel))
	case "rs":
		crateSrc := r.rustCrateSrc(from)
		switch {
		case strings.HasPrefix(imported, "crate::"):
			remainder := strings.ReplaceAll(strings.TrimPrefix(imported, "crate::"), "::", "/")
			parts := strings.Split(remainder, "/")
			candidates := make([]string, 0)
			for length := len(parts); length > 0; length-- {
				base := path.Join(crateSrc, strings.Join(parts[:length], "/"))
				candidates = append(candidates, r.candidates(base)...)
				candidates = append(candidates, r.candidates(path.Join(base, "mod"))...)
			}
			return candidates
		case strings.HasPrefix(imported, "self::"):
			remainder := strings.ReplaceAll(strings.TrimPrefix(imported, "self::"), "::", "/")
			return r.candidates(path.Join(path.Dir(from), remainder))
		case strings.HasPrefix(imported, "super::"):
			remainder := strings.ReplaceAll(strings.TrimPrefix(imported, "super::"), "::", "/")
			return r.candidates(path.Join(path.Dir(path.Dir(from)), remainder))
		case strings.HasPrefix(imported, "mod:"):
			name := strings.TrimPrefix(imported, "mod:")
			base := path.Join(path.Dir(from), name)
			return append(r.candidates(base), r.candidates(path.Join(base, "mod"))...)
		}
	case "c", "cpp":
		if found := r.candidates(path.Join(path.Dir(from), imported)); len(found) > 0 {
			return found
		}
		if found := r.candidates(imported); len(found) > 0 {
			return found
		}
		return r.candidates(path.Join("include", imported))
	case "rb":
		if found := r.candidates(path.Join(path.Dir(from), imported)); len(found) > 0 {
			return found
		}
		return r.candidates(path.Join("lib", imported))
	case "java", "kt":
		if !strings.HasSuffix(imported, ".*") {
			rel := strings.ReplaceAll(imported, ".", "/")
			for _, prefix := range []string{"", "src/main/java", "src/main/kotlin", "src"} {
				if found := r.candidates(path.Join(prefix, rel)); len(found) > 0 {
					return found
				}
			}
		}
	case "proto":
		if found := r.candidates(imported); len(found) > 0 {
			return found
		}
		return r.candidates(path.Join(path.Dir(from), imported))
	}
	return nil
}

func (r *importResolver) rustCrateSrc(from string) string {
	if idx := strings.Index(from, "/src/"); idx >= 0 {
		return from[:idx+4]
	}
	if src, ok := r.rustCrates[""]; ok {
		return src
	}
	return "src"
}

// jsCandidates handles exact files, extensionless imports, index.* files, AND
// TypeScript ESM extension remapping (`./foo.js` -> `./foo.ts` / `./foo.tsx`).
func (r *importResolver) jsCandidates(base string) []string {
	if found := r.candidates(base); len(found) > 0 {
		return found
	}
	ext := strings.ToLower(path.Ext(base))
	if ext == ".js" || ext == ".mjs" || ext == ".cjs" || ext == ".jsx" {
		stem := strings.TrimSuffix(base, path.Ext(base))
		var remap []string
		switch ext {
		case ".js":
			remap = []string{".ts", ".tsx", ".mts", ".jsx"}
		case ".mjs":
			remap = []string{".mts", ".ts"}
		case ".cjs":
			remap = []string{".cts", ".ts"}
		case ".jsx":
			remap = []string{".tsx"}
		}
		for _, candidateExt := range remap {
			candidate := path.Clean(strings.TrimPrefix(stem+candidateExt, "/"))
			if _, ok := r.files[candidate]; ok {
				return []string{candidate}
			}
		}
	}
	return nil
}

func (r *importResolver) pyCandidates(base string) []string {
	base = path.Clean(strings.TrimPrefix(base, "/"))
	if base == "." || strings.HasPrefix(base, "../") {
		return nil
	}
	if _, ok := r.files[base+".py"]; ok {
		return []string{base + ".py"}
	}
	initFile := path.Join(base, "__init__.py")
	if _, ok := r.files[initFile]; ok {
		return []string{initFile}
	}
	return r.filesInDir(base, ".py")
}

func (r *importResolver) candidates(base string) []string {
	base = path.Clean(strings.TrimPrefix(base, "/"))
	if base == "." || strings.HasPrefix(base, "../") {
		return nil
	}
	if _, ok := r.files[base]; ok {
		return []string{base}
	}
	extensions := []string{
		".ts", ".tsx", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs",
		".go", ".py", ".rs", ".java", ".kt", ".swift", ".c", ".h", ".cpp", ".hpp", ".cc", ".cs", ".rb", ".php", ".proto",
	}
	for _, ext := range extensions {
		candidate := base + ext
		if _, ok := r.files[candidate]; ok {
			return []string{candidate}
		}
	}
	for _, ext := range []string{".ts", ".tsx", ".js", ".jsx", ".mts", ".mjs", ".cjs"} {
		candidate := path.Join(base, "index"+ext)
		if _, ok := r.files[candidate]; ok {
			return []string{candidate}
		}
	}
	return r.filesInDir(base, "")
}

func (r *importResolver) filesInDir(dir, extension string) []string {
	files := r.dirs[path.Clean(dir)]
	if extension == "" {
		return append([]string(nil), files...)
	}
	result := make([]string, 0)
	for _, file := range files {
		if strings.HasSuffix(file, extension) {
			result = append(result, file)
		}
	}
	return result
}

// stripJSONC strips // and /* */ comments and trailing commas so tsconfig.json
// parses cleanly with encoding/json.
func stripJSONC(src string) string {
	var out strings.Builder
	inString := false
	escaped := false
	for i := 0; i < len(src); i++ {
		c := src[i]
		if inString {
			out.WriteByte(c)
			if escaped {
				escaped = false
			} else if c == '\\' {
				escaped = true
			} else if c == '"' {
				inString = false
			}
			continue
		}
		if c == '"' {
			inString = true
			out.WriteByte(c)
			continue
		}
		if c == '/' && i+1 < len(src) && src[i+1] == '/' {
			for i < len(src) && src[i] != '\n' {
				i++
			}
			if i < len(src) {
				out.WriteByte('\n')
			}
			continue
		}
		if c == '/' && i+1 < len(src) && src[i+1] == '*' {
			i += 2
			for i+1 < len(src) && !(src[i] == '*' && src[i+1] == '/') {
				i++
			}
			i++
			continue
		}
		out.WriteByte(c)
	}
	// Strip trailing commas before } or ].
	cleaned := out.String()
	var final strings.Builder
	inString = false
	escaped = false
	for i := 0; i < len(cleaned); i++ {
		c := cleaned[i]
		if inString {
			final.WriteByte(c)
			if escaped {
				escaped = false
			} else if c == '\\' {
				escaped = true
			} else if c == '"' {
				inString = false
			}
			continue
		}
		if c == '"' {
			inString = true
			final.WriteByte(c)
			continue
		}
		if c == ',' {
			j := i + 1
			for j < len(cleaned) && (cleaned[j] == ' ' || cleaned[j] == '\t' || cleaned[j] == '\n' || cleaned[j] == '\r') {
				j++
			}
			if j < len(cleaned) && (cleaned[j] == '}' || cleaned[j] == ']') {
				continue
			}
		}
		final.WriteByte(c)
	}
	return final.String()
}
