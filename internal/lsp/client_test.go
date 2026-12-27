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

// Pyright is quiet while it lists files, so quiet alone is not readiness.
func TestSettleWaitsForTheFileList(t *testing.T) {
	c := &client{busy: map[string]bool{}, born: time.Now(), done: make(chan struct{})}
	announced := make(chan time.Time, 1)
	go func() {
		time.Sleep(400 * time.Millisecond)
		announced <- time.Now()
		c.notified(message{Method: "window/logMessage", Params: []byte(`{"message":"Found 3 source files"}`)})
	}()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := c.settle(ctx, 50*time.Millisecond, whenScanned); err != nil {
		t.Fatal(err)
	}
	if early := time.Now().Before(<-announced); early {
		t.Fatal("settled before the files were listed")
	}
}
