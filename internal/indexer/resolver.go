package indexer

import (
	"encoding/json"
	"fmt"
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

// tsConfig is the path mapping of one tsconfig.json or jsconfig.json, with its
// extends chain applied. Directories are project-relative.
type tsConfig struct {
	baseURL string // "" when unset or the project root
	aliases []tsPathAlias
}

// importResolver maps raw import strings to indexed files in the project.
type importResolver struct {
	root       string
	goModules  []goModule
	tsConfigs  map[string]*tsConfig // by directory; nil when it has none
	byName     map[string][]string  // base name -> paths, built on first use
	pyRoots    []string             // directories holding top-level packages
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
		tsConfigs:  make(map[string]*tsConfig),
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
	resolver.findPyRoots()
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

// tsConfigFor returns the config declared in dir, or nil.
func (r *importResolver) tsConfigFor(dir string) *tsConfig {
	if cfg, ok := r.tsConfigs[dir]; ok {
		return cfg
	}
	var found *tsConfig
	for _, name := range []string{"tsconfig.json", "jsconfig.json"} {
		options, ok := r.readTSOptions(path.Join(dir, name), 0)
		if !ok {
			continue
		}
		found = &tsConfig{}
		// paths are relative to baseUrl, else to the file that declares them.
		base := options.pathsDir
		if options.baseURL != nil {
			base = *options.baseURL
			if base != "." {
				found.baseURL = base
			}
		}
		for alias, targets := range options.paths {
			cleaned := make([]string, 0, len(targets))
			for _, target := range targets {
				target = strings.TrimPrefix(strings.TrimSuffix(filepath.ToSlash(target), "*"), "./")
				// Tolerate targets that repeat baseUrl.
				if base == "." || !strings.HasPrefix(target, base+"/") {
					target = path.Join(base, target)
				}
				cleaned = append(cleaned, path.Clean(target))
			}
			if len(cleaned) > 0 {
				found.aliases = append(found.aliases, tsPathAlias{prefix: strings.TrimSuffix(alias, "*"), targets: cleaned})
			}
		}
		sort.Slice(found.aliases, func(i, j int) bool {
			return len(found.aliases[i].prefix) > len(found.aliases[j].prefix)
		})
		break
	}
	r.tsConfigs[dir] = found
	return found
}

type tsOptions struct {
	baseURL  *string
	paths    map[string][]string
	pathsDir string
}

// readTSOptions reads a config file (tolerating JSONC) and the relative files
// it extends. Package presets in node_modules are not followed.
func (r *importResolver) readTSOptions(rel string, depth int) (tsOptions, bool) {
	var options tsOptions
	if depth > 8 || rel == ".." || strings.HasPrefix(rel, "../") {
		return options, false
	}
	data, err := os.ReadFile(filepath.Join(r.root, filepath.FromSlash(rel)))
	if err != nil {
		return options, false
	}
	var cfg struct {
		Extends         json.RawMessage `json:"extends"`
		CompilerOptions struct {
			BaseURL *string             `json:"baseUrl"`
			Paths   map[string][]string `json:"paths"`
		} `json:"compilerOptions"`
	}
	if err := json.Unmarshal([]byte(stripJSONC(string(data))), &cfg); err != nil {
		return options, false
	}
	var parents []string
	var single string
	if json.Unmarshal(cfg.Extends, &single) == nil {
		parents = []string{single}
	} else {
		_ = json.Unmarshal(cfg.Extends, &parents)
	}
	for _, parent := range parents {
		if !strings.HasPrefix(parent, ".") {
			continue
		}
		target := path.Join(path.Dir(rel), parent)
		inherited, ok := r.readTSOptions(target, depth+1)
		if !ok && path.Ext(target) != ".json" {
			inherited, ok = r.readTSOptions(target+".json", depth+1)
		}
		if !ok {
			continue
		}
		if inherited.baseURL != nil {
			options.baseURL = inherited.baseURL
		}
		if inherited.paths != nil {
			options.paths, options.pathsDir = inherited.paths, inherited.pathsDir
		}
	}
	if own := cfg.CompilerOptions.BaseURL; own != nil {
		base := path.Join(path.Dir(rel), filepath.ToSlash(*own))
		options.baseURL = &base
	}
	if cfg.CompilerOptions.Paths != nil {
		options.paths, options.pathsDir = cfg.CompilerOptions.Paths, path.Dir(rel)
	}
	return options, true
}

// tsAlias resolves a bare import with the nearest config that can, walking up
// from the importing file.
func (r *importResolver) tsAlias(from, imported string) []string {
	for dir := path.Dir(from); ; dir = path.Dir(dir) {
		if cfg := r.tsConfigFor(dir); cfg != nil {
			for _, alias := range cfg.aliases {
				if !strings.HasPrefix(imported, alias.prefix) {
					continue
				}
				rest := strings.TrimPrefix(imported, alias.prefix)
				for _, target := range alias.targets {
					if found := r.jsCandidates(path.Join(target, rest)); len(found) > 0 {
						return found
					}
				}
			}
			if cfg.baseURL != "" {
				if found := r.jsCandidates(path.Join(cfg.baseURL, imported)); len(found) > 0 {
					return found
				}
			}
		}
		if dir == "." {
			return nil
		}
	}
}

// findPyRoots records the parents of top-level packages, such as "backend" for
// backend/pkg/__init__.py, which absolute imports may be relative to.
func (r *importResolver) findPyRoots() {
	roots := make(map[string]bool)
	for file := range r.files {
		if path.Base(file) != "__init__.py" || path.Dir(file) == "." {
			continue
		}
		if parent := path.Dir(path.Dir(file)); !r.isPackage(parent) {
			roots[parent] = true
		}
	}
	for root := range roots {
		r.pyRoots = append(r.pyRoots, root)
	}
	sort.Strings(r.pyRoots)
}

func (r *importResolver) isPackage(dir string) bool {
	_, ok := r.files[path.Join(dir, "__init__.py")]
	return ok
}

// pyAbsolute finds a dotted module from the project root, src/, a directory
// above the importer that is not itself a package, or any package root.
func (r *importResolver) pyAbsolute(from, rel string, find func(string) []string) []string {
	bases := []string{".", "src"}
	for dir := path.Dir(from); dir != "."; dir = path.Dir(dir) {
		if !r.isPackage(dir) {
			bases = append(bases, dir)
		}
	}
	// Single names (os, logging) are too ambiguous to search for elsewhere.
	if strings.Contains(rel, "/") {
		bases = append(bases, r.pyRoots...)
	}
	for _, base := range bases {
		if found := find(path.Join(base, rel)); len(found) > 0 {
			return found
		}
	}
	return nil
}

// pyModule matches only a module file or package, never a plain directory.
func (r *importResolver) pyModule(base string) []string {
	if found := r.exact(base + ".py"); found != nil {
		return found
	}
	return r.exact(path.Join(base, "__init__.py"))
}

// pySubImport links "package.name" when name turns out to be a module.
func (r *importResolver) pySubImport(from, imported string) []string {
	rest := strings.TrimLeft(imported, ".")
	rel := strings.ReplaceAll(rest, ".", "/")
	level := len(imported) - len(rest)
	if level == 0 {
		return r.pyAbsolute(from, rel, r.pyModule)
	}
	base := path.Dir(from)
	for ; level > 1; level-- {
		base = path.Dir(base)
	}
	return r.pyModule(path.Join(base, rel))
}

func (r *importResolver) exact(file string) []string {
	file = path.Clean(strings.TrimPrefix(file, "/"))
	if _, ok := r.files[file]; ok {
		return []string{file}
	}
	return nil
}

// jvmBySuffix finds a class under any source root (core/src/main/java/...),
// preferring the files closest to the importer.
func (r *importResolver) jvmBySuffix(from, rel string) []string {
	if !strings.Contains(rel, "/") {
		return nil
	}
	if r.byName == nil {
		r.byName = make(map[string][]string)
		for file := range r.files {
			r.byName[path.Base(file)] = append(r.byName[path.Base(file)], file)
		}
	}
	var found []string
	best := -1
	for _, ext := range []string{".java", ".kt"} {
		for _, file := range r.byName[path.Base(rel)+ext] {
			if file != rel+ext && !strings.HasSuffix(file, "/"+rel+ext) {
				continue
			}
			shared := 0
			for shared < len(file) && shared < len(from) && file[shared] == from[shared] {
				shared++
			}
			shared = strings.LastIndexByte(from[:shared], '/') + 1
			if shared > best {
				found, best = nil, shared
			}
			if shared == best {
				found = append(found, file)
			}
		}
	}
	return found
}

// rustModuleDir is where the child modules of a Rust file live: beside it for
// mod.rs and crate roots, otherwise in the directory named after it.
func rustModuleDir(file string) string {
	dir, base := path.Dir(file), path.Base(file)
	switch parent := path.Base(dir); {
	case base == "mod.rs" || base == "lib.rs" || base == "main.rs" || base == "build.rs",
		parent == "bin" || parent == "tests" || parent == "examples" || parent == "benches":
		return dir
	}
	return path.Join(dir, strings.TrimSuffix(base, ".rs"))
}

// rustModule returns the file defining the module at base, if any.
func (r *importResolver) rustModule(base string) []string {
	if found := r.exact(base + ".rs"); found != nil {
		return found
	}
	return r.exact(path.Join(base, "mod.rs"))
}

// rustPath links every module along base/a/b, since the trailing segments of a
// `use` path may name items rather than modules.
func (r *importResolver) rustPath(base, imported string) []string {
	parts := strings.Split(imported, "::")
	var found []string
	for length := len(parts); length > 0; length-- {
		found = append(found, r.rustModule(path.Join(base, strings.Join(parts[:length], "/")))...)
	}
	return found
}

func (r *importResolver) rustImport(from, imported string) []string {
	switch {
	case strings.HasPrefix(imported, "mod:"):
		name := strings.TrimPrefix(imported, "mod:")
		if found := r.rustModule(path.Join(rustModuleDir(from), name)); found != nil {
			return found
		}
		return r.rustModule(path.Join(path.Dir(from), name)) // custom crate root
	case strings.HasPrefix(imported, "crate::"):
		return r.rustPath(r.rustCrateSrc(from), strings.TrimPrefix(imported, "crate::"))
	case strings.HasPrefix(imported, "self::"):
		return r.rustPath(rustModuleDir(from), strings.TrimPrefix(imported, "self::"))
	case strings.HasPrefix(imported, "super::"):
		base := rustModuleDir(from)
		for strings.HasPrefix(imported, "super::") {
			base, imported = path.Dir(base), strings.TrimPrefix(imported, "super::")
		}
		if found := r.rustPath(base, imported); len(found) > 0 {
			return found
		}
		// The name is an item of the parent module itself.
		if base == r.rustCrateSrc(from) {
			if found := r.exact(path.Join(base, "lib.rs")); found != nil {
				return found
			}
			return r.exact(path.Join(base, "main.rs"))
		}
		return r.rustModule(base)
	}
	return nil
}

func (r *importResolver) resolve(from, language string, imports, subImports []string) []string {
	resolved := make(map[string]bool)
	add := func(candidates []string) {
		for _, candidate := range candidates {
			if candidate != from {
				resolved[candidate] = true
			}
		}
	}
	for _, imported := range imports {
		add(r.resolveOne(from, language, imported))
	}
	if language == "py" {
		for _, imported := range subImports {
			add(r.pySubImport(from, imported))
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
		if found := r.tsAlias(from, imported); len(found) > 0 {
			return found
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
		if found := r.pyCandidates(path.Join("src", rel)); len(found) > 0 {
			return found
		}
		return r.pyAbsolute(from, rel, r.pyModule)
	case "rs":
		return r.rustImport(from, imported)
	case "c", "cpp":
		// #include names a file. Guessing extensions or expanding directories
		// would link <string> to a local string/ directory.
		for _, base := range []string{path.Join(path.Dir(from), imported), imported, path.Join("include", imported)} {
			if found := r.exact(base); found != nil {
				return found
			}
		}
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
			if found := r.jvmBySuffix(from, rel); len(found) > 0 {
				return found
			}
			// A static or nested-class import names a member of a class.
			return r.jvmBySuffix(from, path.Dir(rel))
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

// resolvedLanguages are the languages whose imports resolveOne can link.
var resolvedLanguages = map[string]bool{
	"go": true, "js": true, "ts": true, "py": true, "rs": true, "c": true,
	"cpp": true, "rb": true, "java": true, "kt": true, "proto": true,
}

// DependencyNote explains why dependency results for a file are unavailable, or
// returns "" when imports of its language are resolved.
func DependencyNote(filePath string) string {
	language := detectLanguage(filepath.ToSlash(filePath))
	if language == "" || resolvedLanguages[language] {
		return ""
	}
	return fmt.Sprintf("Dependency data unavailable: %s imports are not resolved, so dependents cannot be determined.",
		LanguageName(language))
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
			for i+1 < len(src) && (src[i] != '*' || src[i+1] != '/') {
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
