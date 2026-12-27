package lsp

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"strconv"
	"strings"
	"sync"
	"time"
)

// maxMessageBytes bounds one message from a language server.
const maxMessageBytes = 64 << 20

type message struct {
	JSONRPC string           `json:"jsonrpc"`
	ID      *json.RawMessage `json:"id,omitempty"`
	Method  string           `json:"method,omitempty"`
	Params  json.RawMessage  `json:"params,omitempty"`
	Result  json.RawMessage  `json:"result,omitempty"`
	Error   *responseError   `json:"error,omitempty"`
}

type responseError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}

func (e *responseError) Error() string { return fmt.Sprintf("%s (%d)", e.Message, e.Code) }

// client speaks JSON-RPC with one language server process.
type client struct {
	cmd     *exec.Cmd
	stdin   io.WriteCloser
	writeMu sync.Mutex
	done    chan struct{} // closed when the server's output ends

	mu           sync.Mutex
	nextID       int
	pending      map[int]chan message
	busy         map[string]bool // active work-done progress tokens
	quietSince   time.Time
	quiescent    bool // last experimental/serverStatus
	statusSeen   bool
	scanned      bool // the server said it has listed the project's files
	born         time.Time
	configure    func(section string) any
	rootURI      string
	knownContent map[string]string // project-relative path to content hash
}

func startClient(cmd *exec.Cmd, rootURI string, configure func(string) any) (*client, error) {
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	isolate(cmd)
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	c := &client{
		cmd: cmd, stdin: stdin, done: make(chan struct{}), rootURI: rootURI, configure: configure,
		pending: map[int]chan message{}, busy: map[string]bool{}, quietSince: time.Now(), born: time.Now(),
	}
	go c.read(bufio.NewReader(stdout))
	return c, nil
}

func (c *client) alive() bool {
	select {
	case <-c.done:
		return false
	default:
		return true
	}
}

func readMessage(r *bufio.Reader) (message, error) {
	length := -1
	for {
		line, err := r.ReadString('\n')
		if err != nil {
			return message{}, err
		}
		line = strings.TrimRight(line, "\r\n")
		if line == "" {
			break
		}
		if name, value, ok := strings.Cut(line, ":"); ok && strings.EqualFold(name, "Content-Length") {
			if length, err = strconv.Atoi(strings.TrimSpace(value)); err != nil {
				return message{}, fmt.Errorf("bad Content-Length: %w", err)
			}
		}
	}
	if length < 0 || length > maxMessageBytes {
		return message{}, fmt.Errorf("invalid message length %d", length)
	}
	body := make([]byte, length)
	if _, err := io.ReadFull(r, body); err != nil {
		return message{}, err
	}
	var m message
	return m, json.Unmarshal(body, &m)
}

func (c *client) read(r *bufio.Reader) {
	defer close(c.done)
	for {
		m, err := readMessage(r)
		if err != nil {
			return
		}
		switch {
		case m.Method != "" && m.ID != nil:
			// Answer off the read loop so a full pipe cannot deadlock it.
			go c.answer(m)
		case m.Method != "":
			c.notified(m)
		case m.ID != nil:
			var id int
			if json.Unmarshal(*m.ID, &id) != nil {
				continue
			}
			c.mu.Lock()
			reply := c.pending[id]
			delete(c.pending, id)
			c.mu.Unlock()
			if reply != nil {
				reply <- m
			}
		}
	}
}

// answer replies to the requests servers make of their client.
func (c *client) answer(m message) {
	var result any
	switch m.Method {
	case "workspace/configuration":
		var params struct {
			Items []struct {
				Section string `json:"section"`
			} `json:"items"`
		}
		_ = json.Unmarshal(m.Params, &params)
		values := make([]any, len(params.Items))
		for i, item := range params.Items {
			values[i] = c.configure(item.Section)
		}
		result = values
	case "workspace/workspaceFolders":
		result = []any{map[string]string{"uri": c.rootURI, "name": "project"}}
	case "workspace/applyEdit":
		result = map[string]bool{"applied": false} // never let a server edit files
	}
	raw, err := json.Marshal(result)
	if err != nil {
		return
	}
	_ = c.send(message{ID: m.ID, Result: raw})
}

func (c *client) notified(m message) {
	c.mu.Lock()
	defer c.mu.Unlock()
	switch m.Method {
	case "window/logMessage":
		var params struct {
			Message string `json:"message"`
		}
		// Pyright: "Found 3 source files" or "No source files found."
		if json.Unmarshal(m.Params, &params) == nil && strings.Contains(params.Message, "source file") &&
			(strings.HasPrefix(params.Message, "Found ") || strings.HasPrefix(params.Message, "No ")) {
			c.scanned, c.quietSince = true, time.Now()
		}
	case "$/progress":
		var params struct {
			Token json.RawMessage `json:"token"`
			Value struct {
				Kind string `json:"kind"`
			} `json:"value"`
		}
		if json.Unmarshal(m.Params, &params) != nil {
			return
		}
		switch params.Value.Kind {
		case "begin":
			c.busy[string(params.Token)] = true
		case "end":
			delete(c.busy, string(params.Token))
		}
		c.quietSince = time.Now()
	case "experimental/serverStatus":
		var params struct {
			Quiescent bool `json:"quiescent"`
		}
		if json.Unmarshal(m.Params, &params) == nil {
			c.statusSeen, c.quiescent = true, params.Quiescent
			c.quietSince = time.Now()
		}
	}
}

// readiness is what a server must report, besides being quiet, before it can
// answer for the whole project.
type readiness int

const (
	whenQuiet   readiness = iota
	whenStatus            // experimental/serverStatus says quiescent
	whenScanned           // the file list has been announced
)

// scanWait is how long to wait for that announcement before going ahead.
var scanWait = 30 * time.Second

// settle waits until the server has reported no work for quiet and whatever
// else need asks for.
func (c *client) settle(ctx context.Context, quiet time.Duration, need readiness) error {
	start := time.Now()
	for {
		c.mu.Lock()
		idle := len(c.busy) == 0 && time.Since(c.quietSince) >= quiet && time.Since(start) >= quiet
		switch need {
		case whenStatus:
			idle = idle && c.statusSeen && c.quiescent
		case whenScanned:
			idle = idle && (c.scanned || time.Since(c.born) >= scanWait)
		}
		c.mu.Unlock()
		if idle {
			return nil
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("the server is still loading the project: %w", ctx.Err())
		case <-c.done:
			return errors.New("the server exited")
		case <-time.After(50 * time.Millisecond):
		}
	}
}

// writeTimeout bounds how long a server may refuse to read.
var writeTimeout = 10 * time.Second

// send writes m, killing a server that stops reading so that no caller, and no
// shutdown, can block on it.
func (c *client) send(m message) error {
	sent := make(chan error, 1)
	go func() { sent <- c.write(m) }()
	select {
	case err := <-sent:
		return err
	case <-time.After(writeTimeout):
		kill(c.cmd) // unblocks the writer
		return errors.New("the server stopped reading")
	}
}

func (c *client) write(m message) error {
	m.JSONRPC = "2.0"
	body, err := json.Marshal(m)
	if err != nil {
		return err
	}
	c.writeMu.Lock()
	defer c.writeMu.Unlock()
	_, err = fmt.Fprintf(c.stdin, "Content-Length: %d\r\n\r\n%s", len(body), body)
	return err
}

func (c *client) notify(method string, params any) error {
	raw, err := json.Marshal(params)
	if err != nil {
		return err
	}
	return c.send(message{Method: method, Params: raw})
}

// call sends a request and decodes the response into result, which may be nil.
func (c *client) call(ctx context.Context, method string, params, result any) error {
	raw, err := json.Marshal(params)
	if err != nil {
		return err
	}
	c.mu.Lock()
	c.nextID++
	id := c.nextID
	reply := make(chan message, 1)
	c.pending[id] = reply
	c.mu.Unlock()
	defer func() {
		c.mu.Lock()
		delete(c.pending, id)
		c.mu.Unlock()
	}()

	rawID := json.RawMessage(strconv.Itoa(id))
	if err := c.send(message{ID: &rawID, Method: method, Params: raw}); err != nil {
		return fmt.Errorf("%s: %w", method, err)
	}
	select {
	case m := <-reply:
		if m.Error != nil {
			return m.Error
		}
		if result == nil || len(m.Result) == 0 {
			return nil
		}
		return json.Unmarshal(m.Result, result)
	case <-c.done:
		return fmt.Errorf("%s: the server exited", method)
	case <-ctx.Done():
		return fmt.Errorf("%s: %w", method, ctx.Err())
	}
}

// close asks the server to exit and kills its process group if it does not.
func (c *client) close() {
	if c.alive() {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		if c.call(ctx, "shutdown", nil, nil) == nil {
			_ = c.notify("exit", nil)
		}
		cancel()
	}
	_ = c.stdin.Close()
	select {
	case <-c.done:
	case <-time.After(2 * time.Second):
	}
	kill(c.cmd)
	_ = c.cmd.Wait()
}
