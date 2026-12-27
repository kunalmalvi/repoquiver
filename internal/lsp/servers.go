package lsp

import (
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
			env: []string{"GOFLAGS=-mod=readonly", "GOPROXY=off", "GOTOOLCHAIN=local"}}, nil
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
		return launch{path: path, options: options, env: []string{"CARGO_NET_OFFLINE=true"},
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

// resolve finds a program on PATH, refusing one that the project supplies.
func (m *Manager) resolve(name string) (string, error) {
	path, err := exec.LookPath(name)
	if err != nil {
		return "", fmt.Errorf("%s is not installed", name)
	}
	if path, err = filepath.Abs(path); err != nil {
		return "", err
	}
	real, err := filepath.EvalSymlinks(path)
	if err != nil {
		return "", err
	}
	realRoot, err := filepath.EvalSymlinks(m.root)
	if err != nil {
		return "", err
	}
	if within(m.root, path) || within(realRoot, real) {
		return "", fmt.Errorf("refusing to run %s from inside the project", name)
	}
	return path, nil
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
	return "", errors.New("TypeScript is not installed outside the project (npm install -g typescript)")
}
