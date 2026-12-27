// Package lsp asks installed language servers for type-aware references.
//
// Language servers can execute code from the project they analyze, so callers
// must only create a Manager for projects the user trusts.
package lsp

import (
	"context"
	"errors"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"time"
	"unicode/utf16"
	"unicode/utf8"
)

// idleTimeout stops servers that have not been asked anything for a while;
// they can hold gigabytes.
const idleTimeout = 10 * time.Minute

// Position is a place in a project file.
type Position struct {
	Path   string // slash-separated, relative to the project root
	Line   int    // 1-based
	Column int    // 0-based byte offset in the line
	Name   string // in a query, the identifier expected at this position
}

// Manager starts language servers on demand and keeps them running.
type Manager struct {
	root string

	mu      sync.Mutex
	clients map[string]*client
	failed  map[string]error // servers that could not start
	idle    *time.Timer
	closed  bool

	toolchainOnce sync.Once
	toolchain     string
	toolchainErr  error
}

// NewManager serves the project at root.
func NewManager(root string) *Manager {
	// Servers match files against canonical paths. On Windows this also expands
	// short names such as RUNNER~1, which gopls does not match to the module.
	if real, err := filepath.EvalSymlinks(root); err == nil {
		root = real
	}
	return &Manager{root: root, clients: map[string]*client{}, failed: map[string]error{}}
}

// Server names the usable language server for a parser language key. It returns
// "" and no error for a language without one, and an error saying why a
// supported server cannot be used.
func (m *Manager) Server(language string) (string, error) {
	spec := specFor(language)
	if spec == nil {
		return "", nil
	}
	if _, err := spec.prepare(m); err != nil {
		return "", fmt.Errorf("%s is unavailable: %w", spec.name, err)
	}
	return spec.name, nil
}

// Available lists the servers that can run, and why the others cannot.
func (m *Manager) Available() (ready []string, missing []string) {
	for _, spec := range servers {
		if _, err := spec.prepare(m); err != nil {
			missing = append(missing, fmt.Sprintf("%s: %v", spec.name, err))
			continue
		}
		ready = append(ready, spec.name)
	}
	return ready, missing
}

// References returns the usages of the identifier at a position, excluding its
// declaration. files maps the project's source paths to content hashes: only
// those files are reported, and changes to them are passed to the server.
func (m *Manager) References(ctx context.Context, language string, at Position, files map[string]string) ([]Position, error) {
	spec := specFor(language)
	if spec == nil {
		return nil, fmt.Errorf("no language server is supported for %q", language)
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.closed {
		return nil, errors.New("language servers are shut down")
	}
	if m.idle != nil {
		m.idle.Stop()
	}
	defer func() { m.idle = time.AfterFunc(idleTimeout, m.stopIdle) }()

	known := map[string]string{}
	for path, hash := range files {
		for _, l := range spec.languages {
			if strings.HasPrefix(languageID(path), familyOf(l)) {
				known[path] = hash
			}
		}
	}
	c, err := m.client(ctx, spec)
	if err != nil {
		return nil, err
	}
	m.sync(c, known)

	source, err := m.readLines(at.Path)
	if err != nil {
		return nil, err
	}
	if at.Line < 1 || at.Line > len(source) || at.Column < 0 || at.Column > len(source[at.Line-1]) {
		return nil, fmt.Errorf("position %s:%d is outside the file", at.Path, at.Line)
	}
	if !strings.HasPrefix(source[at.Line-1][at.Column:], at.Name) {
		return nil, fmt.Errorf("%s changed since it was indexed", at.Path)
	}
	uri := m.uri(at.Path)
	if err := c.notify("textDocument/didOpen", map[string]any{"textDocument": map[string]any{
		"uri": uri, "languageId": languageID(at.Path), "version": 1, "text": strings.Join(source, "\n"),
	}}); err != nil {
		return nil, err
	}
	defer func() {
		_ = c.notify("textDocument/didClose", map[string]any{"textDocument": map[string]any{"uri": uri}})
	}()

	if err := c.settle(ctx, spec.quiet, spec.needStatus); err != nil {
		return nil, err
	}
	params := map[string]any{
		"textDocument": map[string]any{"uri": uri},
		"position": map[string]any{
			"line": at.Line - 1, "character": utf16Length(source[at.Line-1][:at.Column]),
		},
		"context": map[string]any{"includeDeclaration": false},
	}
	var found []struct {
		URI   string `json:"uri"`
		Range struct {
			Start struct {
				Line      int `json:"line"`
				Character int `json:"character"`
			} `json:"start"`
		} `json:"range"`
	}
	for attempt := 0; ; attempt++ {
		err = c.call(ctx, "textDocument/references", params, &found)
		var response *responseError
		// The server asks for a retry when it was still changing.
		if attempt < 3 && errors.As(err, &response) && (response.Code == -32801 || response.Code == -32802) {
			time.Sleep(500 * time.Millisecond)
			continue
		}
		break
	}
	if err != nil {
		if ctx.Err() != nil {
			// A server that does not answer is replaced next time.
			c.close()
			delete(m.clients, spec.name)
		}
		return nil, err
	}

	lines := map[string][]string{at.Path: source}
	seen := map[Position]bool{}
	out := []Position{}
	for _, location := range found {
		path, ok := m.relative(location.URI)
		if !ok {
			continue
		}
		if _, indexed := known[path]; !indexed {
			continue
		}
		if lines[path] == nil {
			if lines[path], err = m.readLines(path); err != nil {
				continue
			}
		}
		line := location.Range.Start.Line
		if line < 0 || line >= len(lines[path]) {
			continue
		}
		p := Position{Path: path, Line: line + 1, Column: byteOffset(lines[path][line], location.Range.Start.Character)}
		if !seen[p] {
			seen[p] = true
			out = append(out, p)
		}
	}
	sort.Slice(out, func(a, b int) bool {
		if out[a].Path != out[b].Path {
			return out[a].Path < out[b].Path
		}
		if out[a].Line != out[b].Line {
			return out[a].Line < out[b].Line
		}
		return out[a].Column < out[b].Column
	})
	return out, nil
}

// familyOf maps a parser key to the prefix of its LSP language identifiers.
func familyOf(language string) string {
	switch language {
	case "ts":
		return "typescript"
	case "js":
		return "javascript"
	case "py":
		return "python"
	case "rs":
		return "rust"
	}
	return language
}

// client returns the running server for spec, starting it if needed.
func (m *Manager) client(ctx context.Context, spec *serverSpec) (*client, error) {
	if c := m.clients[spec.name]; c != nil {
		if c.alive() {
			return c, nil
		}
		c.close()
		delete(m.clients, spec.name)
	}
	if err := m.failed[spec.name]; err != nil {
		return nil, err
	}
	run, err := spec.prepare(m)
	if err != nil {
		return nil, err
	}
	cmd := exec.Command(run.path, run.args...)
	cmd.Dir = m.root
	cmd.Env = m.environment(run.env)
	rootURI := m.uri("")
	c, err := startClient(cmd, rootURI, run.configure)
	if err != nil {
		m.failed[spec.name] = fmt.Errorf("%s did not start: %w", spec.name, err)
		return nil, m.failed[spec.name]
	}
	params := map[string]any{
		"processId":             os.Getpid(),
		"rootUri":               rootURI,
		"workspaceFolders":      []any{map[string]string{"uri": rootURI, "name": "project"}},
		"initializationOptions": run.options,
		"capabilities": map[string]any{
			"window":       map[string]any{"workDoneProgress": true},
			"experimental": map[string]any{"serverStatusNotification": true},
			"workspace": map[string]any{
				"configuration": true, "workspaceFolders": true,
				"didChangeWatchedFiles": map[string]any{"dynamicRegistration": true},
			},
			"textDocument": map[string]any{"references": map[string]any{}},
		},
	}
	if err := c.call(ctx, "initialize", params, nil); err != nil {
		c.close()
		failure := fmt.Errorf("%s did not initialize: %w", spec.name, err)
		if ctx.Err() == nil {
			m.failed[spec.name] = failure // broken, not slow: do not retry
		}
		return nil, failure
	}
	if err := c.notify("initialized", map[string]any{}); err != nil {
		c.close()
		return nil, err
	}
	m.clients[spec.name] = c
	return c, nil
}

// sync reports files created, changed, or deleted since the last request.
func (m *Manager) sync(c *client, files map[string]string) {
	if c.knownContent != nil {
		const created, changed, deleted = 1, 2, 3
		events := []any{}
		add := func(path string, kind int) {
			events = append(events, map[string]any{"uri": m.uri(path), "type": kind})
		}
		for path, hash := range files {
			if old, ok := c.knownContent[path]; !ok {
				add(path, created)
			} else if old != hash {
				add(path, changed)
			}
		}
		for path := range c.knownContent {
			if _, ok := files[path]; !ok {
				add(path, deleted)
			}
		}
		if len(events) > 0 {
			_ = c.notify("workspace/didChangeWatchedFiles", map[string]any{"changes": events})
			c.mu.Lock()
			c.quietSince = time.Now()
			c.mu.Unlock()
		}
	}
	c.knownContent = files
}

func (m *Manager) readLines(path string) ([]string, error) {
	data, err := os.ReadFile(filepath.Join(m.root, filepath.FromSlash(path)))
	if err != nil {
		return nil, err
	}
	return strings.Split(strings.ReplaceAll(string(data), "\r\n", "\n"), "\n"), nil
}

func (m *Manager) uri(path string) string {
	full := filepath.ToSlash(filepath.Join(m.root, filepath.FromSlash(path)))
	if !strings.HasPrefix(full, "/") {
		full = "/" + full // Windows drive letter
	}
	return (&url.URL{Scheme: "file", Path: full}).String()
}

// relative converts a file URI to a project path.
func (m *Manager) relative(uri string) (string, bool) {
	parsed, err := url.Parse(uri)
	if err != nil || parsed.Scheme != "file" {
		return "", false
	}
	full := parsed.Path
	if runtime.GOOS == "windows" {
		full = strings.TrimPrefix(full, "/")
		if parsed.Host != "" { // a network share
			full = "//" + parsed.Host + parsed.Path
		}
	}
	full = filepath.FromSlash(full)
	roots := []string{m.root}
	// Servers may answer with the resolved form of a linked root.
	if real, err := filepath.EvalSymlinks(m.root); err == nil {
		roots = append(roots, real)
	}
	for _, root := range roots {
		if rel, err := filepath.Rel(root, full); err == nil && rel != "." && within(root, full) {
			return filepath.ToSlash(rel), true
		}
	}
	return "", false
}

func utf16Length(s string) int {
	n := 0
	for _, r := range s {
		n += utf16.RuneLen(r)
	}
	return n
}

// byteOffset converts a UTF-16 offset in a line to a byte offset.
func byteOffset(line string, units int) int {
	offset := 0
	for offset < len(line) && units > 0 {
		r, size := utf8.DecodeRuneInString(line[offset:])
		units -= utf16.RuneLen(r)
		offset += size
	}
	return offset
}

func (m *Manager) stopIdle() {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.stop()
}

func (m *Manager) stop() {
	for name, c := range m.clients {
		c.close()
		delete(m.clients, name)
	}
}

// Close stops every server.
func (m *Manager) Close() {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.closed = true
	if m.idle != nil {
		m.idle.Stop()
	}
	m.stop()
}
