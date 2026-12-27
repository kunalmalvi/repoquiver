package session

import (
	"sync"
	"testing"
)

// Two managers on one directory stand in for two processes, such as a running
// server and the `sync` hook.
func TestManagersSharingADirectoryKeepEveryMessage(t *testing.T) {
	root := t.TempDir()
	server, err := NewSessionManager(root)
	if err != nil {
		t.Fatal(err)
	}
	created, err := server.CreateSession("p")
	if err != nil {
		t.Fatal(err)
	}
	hook, err := NewSessionManager(root)
	if err != nil {
		t.Fatal(err)
	}
	if err := hook.AddMessage(created.ID, "assistant", "hook note"); err != nil {
		t.Fatal(err)
	}
	if got := server.GetMessages(created.ID); len(got) != 1 {
		t.Fatalf("a read must see the other process's message, got %+v", got)
	}
	if err := hook.AddMessage(created.ID, "assistant", "second note"); err != nil {
		t.Fatal(err)
	}
	if err := server.AddMessage(created.ID, "user", "reply"); err != nil {
		t.Fatal(err)
	}
	if got := hook.GetMessages(created.ID); len(got) != 3 || got[1].Content != "second note" {
		t.Fatalf("a write must not drop the other process's messages: %+v", got)
	}

	var wg sync.WaitGroup
	for _, manager := range []*SessionManager{server, hook} {
		wg.Add(1)
		go func(manager *SessionManager) {
			defer wg.Done()
			for i := 0; i < 40; i++ {
				if err := manager.AddMessage(created.ID, "user", "concurrent"); err != nil {
					t.Error(err)
				}
			}
		}(manager)
	}
	wg.Wait()
	if got := len(server.GetMessages(created.ID)); got != 83 {
		t.Fatalf("expected 83 messages, got %d", got)
	}

	other, err := hook.CreateSession("p")
	if err != nil {
		t.Fatal(err)
	}
	if got := server.ListSessions(); len(got) != 2 {
		t.Fatalf("list must include sessions created elsewhere, got %d", len(got))
	}
	if err := hook.DeleteSession(other.ID); err != nil {
		t.Fatal(err)
	}
	if _, ok := server.GetSession(other.ID); ok || len(server.ListSessionsByProject("p")) != 1 {
		t.Fatal("a session deleted elsewhere must disappear")
	}
}
