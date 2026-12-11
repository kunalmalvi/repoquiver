package main

import "testing"

func TestInformationalFlagsExitCleanly(t *testing.T) {
	for _, args := range [][]string{{"--version"}, {"--list-tools"}, {"--help"}} {
		if code := run(args); code != 0 {
			t.Fatalf("run(%v) = %d, want 0", args, code)
		}
	}
	if code := run([]string{"--no-such-flag"}); code != 2 {
		t.Fatalf("an unknown flag must exit with 2, got %d", code)
	}
}

func TestInvalidProjectFailsFast(t *testing.T) {
	t.Setenv("HISTORY_DIR", t.TempDir())
	if code := run([]string{"--project", "/definitely/not/a/real/path"}); code != 1 {
		t.Fatalf("a missing project must exit with 1, got %d", code)
	}
}

func TestInitSyncAndDoctorSubcommands(t *testing.T) {
	t.Setenv("HISTORY_DIR", t.TempDir())
	root := t.TempDir()
	if code := run([]string{"init", "--project", root, "--harness", "universal", "--dry-run", "--json"}); code != 0 {
		t.Fatalf("init --dry-run returned %d, want 0", code)
	}
	if code := run([]string{"init", "--project", root, "--harness", "universal", "--json"}); code != 0 {
		t.Fatalf("init returned %d, want 0", code)
	}
	if code := run([]string{"doctor", "--project", root, "--json"}); code != 0 {
		t.Fatalf("doctor returned %d, want 0", code)
	}
	if code := run([]string{"sync", "--project", root, "--summary", "cli test"}); code != 0 {
		t.Fatalf("sync returned %d, want 0", code)
	}
	if code := run([]string{"uninstall", "--project", root, "--json"}); code != 0 {
		t.Fatalf("uninstall returned %d, want 0", code)
	}
}
