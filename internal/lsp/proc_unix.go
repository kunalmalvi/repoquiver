//go:build !windows

package lsp

import (
	"os/exec"
	"syscall"
)

// isolate puts the server in its own process group so its children die with it.
func isolate(cmd *exec.Cmd) { cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true} }

func kill(cmd *exec.Cmd) { _ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
