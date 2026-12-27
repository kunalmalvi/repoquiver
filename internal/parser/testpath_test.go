package parser

import "testing"

func TestIsTestPath(t *testing.T) {
	for _, path := range []string{
		"a_test.go", "pkg/test_api.py", "conftest.py", "tests/helpers.py", "test/util.js",
		"src/test/java/a/Fixtures.java", "a/SvcTest.java", "a/SvcTests.cs", "a/TestSvc.java",
		"web/__tests__/x.ts", "x.test.ts", "x.spec.js", "spec/a_spec.rb", "Tests/AppTests.swift",
	} {
		if !IsTestPath(path) {
			t.Errorf("%s should be a test", path)
		}
	}
	for _, path := range []string{
		"src/main/java/a/Latest.java", "Contest.java", "Testimonial.java", "latest_prices.py",
		"internal/contest/a.go", "testdata.go", "attest.py", "src/protest/x.ts",
	} {
		if IsTestPath(path) {
			t.Errorf("%s should not be a test", path)
		}
	}
}
