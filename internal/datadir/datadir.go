// Package datadir owns the per-project data directory (.repoquiver).
package datadir

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"

	"github.com/kunalmalvi/repoquiver/internal/logger"
)

// Name is the directory created inside each indexed project.
const Name = ".repoquiver"

// LegacyNames are directory names used by earlier versions. An existing
// legacy directory is renamed to Name the first time the server starts.
var LegacyNames = []string{".ai-codebase-brain", ".ai-coder-context"}

const gitignoreContent = "# Created by repoquiver. Holds the local index and session\n" +
	"# history, which include copies of source code and conversation text.\n*\n"

// migrateMu serializes migration within one process. Across processes,
// rename is atomic: one process wins and the others see the new directory.
var migrateMu sync.Mutex

// Path returns the data directory for a project without creating it. When
// only a legacy directory exists, Path moves it to the current name. If
// another server is using the legacy directory, or the move fails, Path
// returns the legacy directory so nothing breaks and no data is lost; the
// move happens on a later start.
func Path(projectPath string) string {
	migrateMu.Lock()
	defer migrateMu.Unlock()
	current := filepath.Join(projectPath, Name)
	if isDir(current) {
		return current
	}
	for _, legacyName := range LegacyNames {
		legacy := filepath.Join(projectPath, legacyName)
		if !isDir(legacy) {
			continue
		}
		// Moving the folder while an older server is running would break
		// that server's writes, so wait until it has stopped.
		if indexInUse(filepath.Join(legacy, "index")) {
			logger.Info("%s is in use by another server; using it in place until that server stops", legacy)
			return legacy
		}
		err := os.Rename(legacy, current)
		if err == nil {
			logger.Info("moved %s to %s", legacy, current)
			return current
		}
		// Another process may have moved it first.
		if isDir(current) {
			return current
		}
		logger.Warn("could not move %s to %s (%v); using the old location", legacy, current, err)
		return legacy
	}
	return current
}

// Ensure creates the data directory (and an optional subdirectory) with
// owner-only permissions. It also writes a .gitignore that ignores the whole
// directory so index data and conversations are never committed by accident.
// It fails if a symlink would take any of this outside the project.
func Ensure(projectPath string, sub ...string) (string, error) {
	root := Path(projectPath)
	dir := filepath.Join(append([]string{root}, sub...)...)
	if err := refuseEscape(projectPath, dir); err != nil {
		return "", err
	}
	if err := os.MkdirAll(root, 0o700); err != nil {
		return "", err
	}
	// Best effort: a read-only checkout must not prevent the server from
	// starting. O_EXCL never follows an existing link.
	ignoreFile := filepath.Join(root, ".gitignore")
	if f, err := os.OpenFile(ignoreFile, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600); err == nil {
		_, _ = f.WriteString(gitignoreContent)
		_ = f.Close()
	}
	if len(sub) == 0 {
		return root, nil
	}
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return "", err
	}
	return dir, nil
}

// refuseEscape checks every link on the way from the project to dir, and every
// link directly inside dir. A repository can commit such a link, and writing
// through it would change files that do not belong to the project.
func refuseEscape(projectPath, dir string) error {
	realProject, err := filepath.EvalSymlinks(projectPath)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	rel, err := filepath.Rel(projectPath, dir)
	if err != nil {
		return err
	}
	current := projectPath
	for _, part := range strings.Split(rel, string(filepath.Separator)) {
		current = filepath.Join(current, part)
		if err := checkLink(realProject, current); err != nil {
			return err
		}
	}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if entry.Type()&os.ModeSymlink != 0 {
			if err := checkLink(realProject, filepath.Join(dir, entry.Name())); err != nil {
				return err
			}
		}
	}
	return nil
}

func checkLink(realProject, path string) error {
	info, err := os.Lstat(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil || info.Mode()&os.ModeSymlink == 0 {
		return err
	}
	target, err := filepath.EvalSymlinks(path)
	if err != nil {
		return fmt.Errorf("refusing to use %s: broken symlink: %w", path, err)
	}
	rel, err := filepath.Rel(realProject, target)
	if err != nil || rel == "." || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return fmt.Errorf("refusing to use %s: it is a symlink to %s, outside the project", path, target)
	}
	return nil
}

func isDir(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.IsDir()
}
