//go:build windows

package lsp

import (
	"os/exec"
	"strconv"
)

func isolate(*exec.Cmd) {}

// kill ends the whole tree: npm servers run behind a cmd.exe shim.
func kill(cmd *exec.Cmd) {
	_ = exec.Command("taskkill", "/T", "/F", "/PID", strconv.Itoa(cmd.Process.Pid)).Run()
	_ = cmd.Process.Kill()
}
