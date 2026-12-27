package datadir

import (
	"fmt"
	"os"
	"time"
)

const lockTimeout = 10 * time.Second

// Lock takes an exclusive lock on the file at path, creating it if needed, so
// that separate server and CLI processes can update shared files in turn. The
// operating system drops the lock if the holder exits. Call the returned
// function to release it.
func Lock(path string) (func(), error) {
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, fmt.Errorf("open lock file: %w", err)
	}
	deadline := time.Now().Add(lockTimeout)
	for {
		locked, err := tryLock(file)
		if locked {
			return func() {
				unlock(file)
				_ = file.Close()
			}, nil
		}
		if err == nil && time.Now().After(deadline) {
			err = fmt.Errorf("another process has held it for %s", lockTimeout)
		}
		if err != nil {
			_ = file.Close()
			return nil, fmt.Errorf("lock %s: %w", path, err)
		}
		time.Sleep(10 * time.Millisecond)
	}
}
