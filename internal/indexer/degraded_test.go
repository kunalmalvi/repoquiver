package indexer

import (
	"testing"

	"github.com/kunalmalvi/repoquiver/internal/graph"
)

// The fields that reference search and reparsing rely on must survive storage.
func TestParseStateSurvivesTheGraph(t *testing.T) {
	g := graph.NewGraph()
	g.UpsertFile(graph.FileSnapshot{Path: "a.ts", Lexed: true, NonCode: []uint32{1, 4}, Degraded: true})
	files := g.Snapshot().Files
	if len(files) != 1 || !files[0].Lexed || !files[0].Degraded || len(files[0].NonCode) != 2 {
		t.Fatalf("lost parse state: %+v", files)
	}
}
