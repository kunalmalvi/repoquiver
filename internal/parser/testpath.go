package parser

import (
	"path"
	"regexp"
	"strings"
)

// jvmTestName matches the JUnit, NUnit, XCTest, and PHPUnit naming
// conventions. It is case-sensitive so that Latest.java is not a test.
var jvmTestName = regexp.MustCompile(`(^Test[A-Z0-9]\w*|[\w$]*(Test|Tests|TestCase))\.(java|kt|kts|cs|swift|php)$`)

// IsTestPath reports whether a project-relative path holds test code.
func IsTestPath(filePath string) bool {
	base := path.Base(filePath)
	if jvmTestName.MatchString(base) {
		return true
	}
	segments := strings.Split(strings.ToLower(filePath), "/")
	for _, dir := range segments[:len(segments)-1] {
		if dir == "test" || dir == "tests" || dir == "__tests__" {
			return true
		}
	}
	lower := strings.ToLower(base)
	stem := strings.TrimSuffix(lower, path.Ext(lower))
	return lower == "conftest.py" ||
		strings.HasSuffix(stem, "_test") ||
		strings.HasSuffix(lower, "_spec.rb") ||
		strings.HasPrefix(lower, "test_") ||
		strings.Contains(lower, ".test.") ||
		strings.Contains(lower, ".spec.")
}
