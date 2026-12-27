//go:build plan9

package datadir

import "os"

// Plan 9 has no advisory locks; writers there are not serialized.
func tryLock(*os.File) (bool, error) { return true, nil }

func unlock(*os.File) {}
