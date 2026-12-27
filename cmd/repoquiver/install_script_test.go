package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

// Runs install.sh against a fake Go toolchain whose GOBIN holds a fake binary
// that records its arguments.
func TestInstallScript(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("install.sh is for macOS and Linux")
	}
	if _, err := exec.LookPath("bash"); err != nil {
		t.Skip("bash not installed")
	}
	script, err := filepath.Abs("../../install.sh")
	if err != nil {
		t.Fatal(err)
	}
	source, err := os.ReadFile(script)
	if err != nil {
		t.Fatal(err)
	}
	// bash 3.2 (macOS) rejects a bare empty array under "set -u"; newer bash
	// does not, so running the script cannot show it.
	if strings.Count(string(source), `"${EXTRA_FLAGS[@]}"`) != strings.Count(string(source), `${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}`) {
		t.Fatal("EXTRA_FLAGS must be expanded as ${EXTRA_FLAGS[@]+\"${EXTRA_FLAGS[@]}\"}")
	}

	tools, gobin, project := t.TempDir(), t.TempDir(), t.TempDir()
	log := filepath.Join(tools, "args")
	fakes := map[string]string{
		filepath.Join(tools, "go"): "#!/bin/sh\ncase \"$1 $2\" in\n'env GOBIN') echo '" + gobin + "';;\n" +
			"'env GOPATH') echo /nonexistent;;\nversion*) echo 'go version go1.26.0 linux/amd64';;\nesac\n",
		filepath.Join(gobin, "repoquiver"): "#!/bin/sh\necho \"$*\" >> '" + log + "'\n",
	}
	for path, body := range fakes {
		if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	for _, args := range [][]string{{}, {"--dry-run"}, {"--uninstall"}} {
		cmd := exec.Command("bash", append([]string{script, "--project", project}, args...)...)
		cmd.Env = append(os.Environ(), "PATH="+tools+string(os.PathListSeparator)+os.Getenv("PATH"))
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("install.sh %v: %v\n%s", args, err, out)
		}
	}
	calls, err := os.ReadFile(log)
	if err != nil {
		t.Fatalf("the binary in GOBIN was not run: %v", err)
	}
	for _, want := range []string{"init --project " + project, "--transport stdio-go --dry-run", "doctor --project", "uninstall --project " + project} {
		if !strings.Contains(string(calls), want) {
			t.Fatalf("missing %q in calls:\n%s", want, calls)
		}
	}
}
