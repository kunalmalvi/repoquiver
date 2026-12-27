package lsp

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

// launch is how to run one server for a project.
type launch struct {
	path      string
	args      []string
	env       []string
	options   any // initializationOptions
	configure func(section string) any
}

type serverSpec struct {
	name string
	// languages are the parser keys this server understands.
	languages []string
	// quiet is how long the server must report no work before it is asked.
	quiet      time.Duration
	needStatus bool // wait for experimental/serverStatus to be quiescent
	prepare    func(m *Manager) (launch, error)
}

func nothing(string) any { return nil }

var servers = []serverSpec{
	{name: "gopls", languages: []string{"go"}, quiet: 200 * time.Millisecond, prepare: func(m *Manager) (launch, error) {
		path, err := m.resolve("gopls")
		if err != nil {
			return launch{}, err
		}
		// No module downloads, toolchain switches, or go.mod edits.
		return launch{path: path, configure: nothing,
			env: goEnv()}, nil
	}},
	{name: "typescript-language-server", languages: []string{"ts", "js"}, quiet: time.Second, prepare: func(m *Manager) (launch, error) {
		path, err := m.resolve("typescript-language-server")
		if err != nil {
			return launch{}, err
		}
		// Left to itself the server runs the TypeScript found in the
		// project's node_modules, which is project code.
		tsserver, err := m.globalTSServer(path)
		if err != nil {
			return launch{}, err
		}
		return launch{path: path, args: []string{"--stdio"}, configure: nothing, options: map[string]any{
			"tsserver":                          map[string]any{"path": tsserver},
			"plugins":                           []any{},
			"disableAutomaticTypingAcquisition": true,
		}}, nil
	}},
	{name: "pyright", languages: []string{"py"}, quiet: time.Second, prepare: func(m *Manager) (launch, error) {
		path, err := m.resolve("pyright-langserver")
		if err != nil {
			return launch{}, err
		}
		// Name an interpreter so that one inside the project is never run.
		python, err := m.resolve("python3")
		if err != nil {
			if python, err = m.resolve("python"); err != nil {
				return launch{}, err
			}
		}
		return launch{path: path, args: []string{"--stdio"}, configure: func(section string) any {
			switch section {
			case "python":
				return map[string]any{"pythonPath": python}
			case "python.analysis":
				return map[string]any{"autoSearchPaths": true, "indexing": true}
			}
			return nil
		}}, nil
	}},
	{name: "rust-analyzer", languages: []string{"rs"}, quiet: time.Second, needStatus: true, prepare: func(m *Manager) (launch, error) {
		path, err := m.resolve("rust-analyzer")
		if err != nil {
			return launch{}, err
		}
		// Build scripts and procedural macros are project code.
		options := map[string]any{
			"cargo":       map[string]any{"buildScripts": map[string]any{"enable": false}},
			"procMacro":   map[string]any{"enable": false},
			"checkOnSave": false,
		}
		env, err := m.rustEnv()
		if err != nil {
			return launch{}, err
		}
		return launch{path: path, options: options, env: env,
			configure: func(section string) any {
				if section == "rust-analyzer" {
					return options
				}
				return nil
			}}, nil
	}},
}

func specFor(language string) *serverSpec {
	for i := range servers {
		for _, l := range servers[i].languages {
			if l == language {
				return &servers[i]
			}
		}
	}
	return nil
}

// languageID is the LSP identifier for a file.
func languageID(path string) string {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".go":
		return "go"
	case ".ts", ".mts", ".cts":
		return "typescript"
	case ".tsx":
		return "typescriptreact"
	case ".js", ".mjs", ".cjs":
		return "javascript"
	case ".jsx":
		return "javascriptreact"
	case ".py", ".pyi":
		return "python"
	case ".rs":
		return "rust"
	}
	return ""
}

func within(dir, path string) bool {
	rel, err := filepath.Rel(dir, path)
	return err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

// goEnv keeps gopls from downloading anything or editing go.mod, while keeping
// the user's build flags.
func goEnv() []string {
	flags := os.Getenv("GOFLAGS")
	if !strings.Contains(flags, "-mod=") {
		flags = strings.TrimSpace(flags + " -mod=readonly")
	}
	// GOPROXY alone does not stop direct fetches of GOPRIVATE modules.
	return []string{"GOFLAGS=" + flags, "GOPROXY=off", "GOVCS=*:off", "GOTOOLCHAIN=local"}
}

// rustEnv overrides what .cargo/config.toml and rust-toolchain.toml could
// otherwise use to run a program from the project.
func (m *Manager) rustEnv() ([]string, error) {
	rustc, err := m.resolve("rustc")
	if err != nil {
		return nil, err
	}
	env := []string{"RUSTC=" + rustc, "RUSTC_WRAPPER=", "RUSTC_WORKSPACE_WRAPPER=", "CARGO_NET_OFFLINE=true"}
	m.toolchainOnce.Do(func() {
		rustup, err := m.resolve("rustup")
		if err != nil {
			return // not a rustup installation: there is no toolchain file to obey
		}
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, rustup, "default")
		cmd.Dir = os.TempDir() // outside the project, so its files do not apply
		cmd.Env = m.environment(nil)
		out, err := cmd.Output()
		if fields := strings.Fields(string(out)); err == nil && len(fields) > 0 {
			m.toolchain = fields[0]
			return
		}
		m.toolchainErr = errors.New("cannot determine the default Rust toolchain (rustup default)")
	})
	if m.toolchainErr != nil {
		return nil, m.toolchainErr
	}
	if m.toolchain != "" {
		env = append(env, "RUSTUP_TOOLCHAIN="+m.toolchain)
	}
	return env, nil
}

// searchPath is PATH without relative entries and directories of the project.
func (m *Manager) searchPath() []string {
	realRoot, err := filepath.EvalSymlinks(m.root)
	if err != nil {
		realRoot = m.root
	}
	out := []string{}
	for _, dir := range filepath.SplitList(os.Getenv("PATH")) {
		if !filepath.IsAbs(dir) {
			continue
		}
		real, err := filepath.EvalSymlinks(dir)
		if err != nil || within(m.root, dir) || within(realRoot, real) {
			continue
		}
		out = append(out, dir)
	}
	return out
}

// environment is what a server and its helpers, such as node or go, run with.
func (m *Manager) environment(extra []string) []string {
	env := append(os.Environ(),
		"PATH="+strings.Join(m.searchPath(), string(os.PathListSeparator)),
		// Windows otherwise looks in the working directory, the project, first.
		"NoDefaultCurrentDirectoryInExePath=1")
	return append(env, extra...)
}

// resolve finds a program on PATH, never one that the project supplies.
func (m *Manager) resolve(name string) (string, error) {
	realRoot, err := filepath.EvalSymlinks(m.root)
	if err != nil {
		return "", err
	}
	for _, dir := range m.searchPath() {
		path, err := exec.LookPath(filepath.Join(dir, name))
		if err != nil {
			continue
		}
		if real, err := filepath.EvalSymlinks(path); err != nil || within(realRoot, real) {
			continue
		}
		return path, nil
	}
	return "", fmt.Errorf("%s is not installed outside the project", name)
}

// globalTSServer finds a tsserver.js installed outside the project: next to
// the language server, or belonging to the tsc on PATH.
func (m *Manager) globalTSServer(server string) (string, error) {
	realRoot, err := filepath.EvalSymlinks(m.root)
	if err != nil {
		return "", err
	}
	var candidates []string
	if tsc, err := m.resolve("tsc"); err == nil {
		if real, err := filepath.EvalSymlinks(tsc); err == nil {
			candidates = append(candidates, filepath.Join(filepath.Dir(filepath.Dir(real)), "lib", "tsserver.js"))
		}
		// Windows npm shims sit beside node_modules.
		candidates = append(candidates, filepath.Join(filepath.Dir(tsc), "node_modules", "typescript", "lib", "tsserver.js"))
	}
	if real, err := filepath.EvalSymlinks(server); err == nil {
		modules := filepath.Dir(filepath.Dir(filepath.Dir(real)))
		candidates = append(candidates, filepath.Join(modules, "typescript", "lib", "tsserver.js"))
	}
	for _, candidate := range candidates {
		real, err := filepath.EvalSymlinks(candidate)
		if err != nil || within(realRoot, real) {
			continue
		}
		if info, err := os.Stat(real); err == nil && info.Mode().IsRegular() {
			return real, nil
		}
	}
	return "", errors.New("TypeScript 5 is not installed outside the project (npm install -g typescript@5; version 7 has no tsserver)")
}
