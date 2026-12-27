package harness

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"time"
)

// pendingFile is one harness file as it will be after Install or Uninstall.
type pendingFile struct {
	rel     string // first project-relative name that reached this file
	path    string // location on disk, with links resolved
	content string
	present bool
	changed bool
	linked  bool  // reached through a link: empty it instead of deleting it
	unsafe  error // why this file must not be written
}

func (f *pendingFile) set(content string) error {
	if f.present && content == f.content {
		return nil
	}
	if f.unsafe != nil {
		return f.unsafe
	}
	f.content, f.present, f.changed = content, true, true
	return nil
}

func (f *pendingFile) remove() error {
	if !f.present {
		return nil
	}
	if f.unsafe != nil {
		return f.unsafe
	}
	f.content, f.present, f.changed = "", false, true
	return nil
}

// changeSet collects every edit before any is made, so that one unreadable or
// malformed file leaves all of them untouched.
type changeSet struct {
	root  string // project root with links resolved
	files []*pendingFile
}

func newChangeSet(root string) (*changeSet, error) {
	resolved, err := filepath.EvalSymlinks(root)
	if err != nil {
		return nil, fmt.Errorf("resolve project root: %w", err)
	}
	return &changeSet{root: resolved}, nil
}

// open reads a harness file. Two names for the same file, such as AGENTS.md
// linked to CLAUDE.md, share one pending edit.
func (c *changeSet) open(rel string) (*pendingFile, error) {
	path, linked, unsafe := resolveTarget(c.root, rel)
	for _, file := range c.files {
		if file.path == path {
			file.linked = file.linked || linked
			return file, nil
		}
	}
	file := &pendingFile{rel: rel, path: path, linked: linked, unsafe: unsafe}
	data, err := os.ReadFile(path)
	switch {
	case err == nil:
		file.content, file.present = string(data), true
	// ENOTDIR: a parent is a regular file. There is nothing to read, and
	// resolveTarget has already marked the path as not writable.
	case !errors.Is(err, os.ErrNotExist) && !errors.Is(err, syscall.ENOTDIR):
		return nil, fmt.Errorf("read %s: %w", rel, err)
	}
	c.files = append(c.files, file)
	return file, nil
}

func (c *changeSet) commit() error {
	for _, file := range c.files {
		if !file.changed {
			continue
		}
		content := file.content
		if !file.present {
			if !file.linked {
				if err := os.Remove(file.path); err != nil && !errors.Is(err, os.ErrNotExist) {
					return fmt.Errorf("remove %s: %w", file.rel, err)
				}
				continue
			}
			if filepath.Ext(file.rel) == ".json" {
				content = "{}\n"
			}
		}
		if err := os.MkdirAll(filepath.Dir(file.path), 0o755); err != nil {
			return fmt.Errorf("mkdir %s: %w", filepath.Dir(file.path), err)
		}
		if err := writeFileAtomic(file.path, []byte(content)); err != nil {
			return fmt.Errorf("write %s: %w", file.rel, err)
		}
	}
	return nil
}

// resolveTarget follows the links between root and rel. It returns an error,
// along with the unresolved path for reading, when a write through them would
// land outside the project: a repository can commit such a link.
func resolveTarget(root, rel string) (path string, linked bool, err error) {
	unresolved := filepath.Join(root, filepath.FromSlash(rel))
	parts := strings.Split(rel, "/")
	current := root
	for i, part := range parts {
		next := filepath.Join(current, part)
		info, statErr := os.Lstat(next)
		if errors.Is(statErr, os.ErrNotExist) {
			return filepath.Join(append([]string{next}, parts[i+1:]...)...), linked, nil
		}
		if statErr != nil {
			return unresolved, linked, fmt.Errorf("check %s: %w", rel, statErr)
		}
		if info.Mode()&os.ModeSymlink != 0 {
			target, err := filepath.EvalSymlinks(next)
			if err != nil {
				return unresolved, linked, fmt.Errorf("refusing to write %s: broken symlink: %w", rel, err)
			}
			inside, err := filepath.Rel(root, target)
			if err != nil || inside == ".." || strings.HasPrefix(inside, ".."+string(filepath.Separator)) {
				return unresolved, linked, fmt.Errorf("refusing to write %s: it links to %s, outside the project (remove the link or choose another --harness)", rel, target)
			}
			linked = linked || i == len(parts)-1
			next = target
			if info, statErr = os.Stat(next); statErr != nil {
				return unresolved, linked, fmt.Errorf("check %s: %w", rel, statErr)
			}
		}
		// Windows reports a child of a regular file as merely missing, so check here.
		if i < len(parts)-1 && !info.IsDir() {
			return unresolved, linked, fmt.Errorf("refusing to write %s: %s is not a directory", rel, part)
		}
		current = next
	}
	return current, linked, nil
}

// writeFileAtomic replaces path through a temporary file in the same
// directory, keeping the permissions of the file it replaces.
func writeFileAtomic(path string, data []byte) error {
	mode := os.FileMode(0o644)
	existing, statErr := os.Stat(path)
	if statErr == nil {
		mode = existing.Mode().Perm()
	} else if !errors.Is(statErr, os.ErrNotExist) {
		return statErr
	}
	temp := fmt.Sprintf("%s.%d-%d.tmp", path, os.Getpid(), time.Now().UnixNano())
	file, err := os.OpenFile(temp, os.O_WRONLY|os.O_CREATE|os.O_EXCL, mode)
	if err != nil {
		return err
	}
	defer func() { _ = os.Remove(temp) }()
	_, err = file.Write(data)
	if err == nil {
		err = file.Sync()
	}
	if closeErr := file.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	// A new file follows the umask; a replaced one keeps its exact mode.
	if statErr == nil {
		if err := os.Chmod(temp, mode); err != nil {
			return err
		}
	}
	// Windows refuses to replace a file that is open elsewhere; retry briefly.
	for attempt := 0; ; attempt++ {
		err = os.Rename(temp, path)
		if err == nil || attempt >= 40 {
			return err
		}
		time.Sleep(25 * time.Millisecond)
	}
}

// parseJSONObject decodes a harness config file. Numbers are kept as written,
// and anything but a single object is an error so that a file we cannot
// understand is never rewritten. An empty file is an empty object.
func parseJSONObject(raw string) (map[string]any, error) {
	data := bytes.TrimPrefix([]byte(raw), []byte("\ufeff"))
	if len(bytes.TrimSpace(data)) == 0 {
		return map[string]any{}, nil
	}
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.UseNumber()
	var value any
	if err := decoder.Decode(&value); err != nil {
		return nil, fmt.Errorf("not valid JSON (comments and trailing commas are not supported): %w", err)
	}
	if _, err := decoder.Token(); err != io.EOF {
		return nil, errors.New("not valid JSON: unexpected content after the first value")
	}
	object, ok := value.(map[string]any)
	if !ok {
		return nil, errors.New("the top-level value is not a JSON object")
	}
	return object, nil
}
