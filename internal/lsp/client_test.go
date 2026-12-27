//go:build !windows

package lsp

import (
	"context"
	"os/exec"
	"strings"
	"testing"
	"time"
)

// A server that stops reading must not block a request or shutdown.
func TestServerThatStopsReadingCannotHang(t *testing.T) {
	previous := writeTimeout
	writeTimeout = time.Second
	defer func() { writeTimeout = previous }()

	c, err := startClient(exec.Command("sleep", "60"), "file:///", nothing)
	if err != nil {
		t.Fatal(err)
	}
	start := time.Now()
	err = c.notify("textDocument/didOpen", strings.Repeat("x", 4<<20))
	if err == nil {
		t.Fatal("expected the write to fail")
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	if c.call(ctx, "textDocument/references", nil, nil) == nil {
		t.Fatal("expected the call to fail")
	}
	c.close()
	if took := time.Since(start); took > 15*time.Second {
		t.Fatalf("took %s", took)
	}
}
