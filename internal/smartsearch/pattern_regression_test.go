package smartsearch

import (
	"strings"
	"testing"
)

func findings(source, pattern string) []PatternMatch {
	out := []PatternMatch{}
	for _, match := range NewPatternDetector().AnalyzeFile(source) {
		if match.Pattern == pattern {
			out = append(out, match)
		}
	}
	return out
}

func TestSQLInjectionRequiresSQLStructure(t *testing.T) {
	for _, line := range []string{
		`db.query("SELECT * FROM users WHERE name = '" + req.query.name + "'")`,
		`sql += " AND name = '" + name + "'"`,
		"const q = `SELECT id, name FROM ${table}`",
		`q = f"DELETE FROM users WHERE id = {uid}"`,
		`q := fmt.Sprintf("UPDATE users SET name = '%s'", name)`,
		`q = "INSERT INTO " + table + " VALUES (1)"`,
		`cursor.execute("SELECT a FROM t WHERE id = %s" % uid)`,
	} {
		if len(findings(line, "SQLInjection")) != 1 {
			t.Errorf("not flagged: %s", line)
		}
	}
	for _, line := range []string{
		"const msg = `Delete ${name}?`",
		`return fmt.Errorf("failed to delete user %s", id)`,
		`s := fmt.Sprintf("failed to delete user %s", id)`,
		`msg = f"Could not update {name}"`,
		`label = "Select a value from " + name`,
		`db.query("SELECT * FROM users WHERE id = $1", id)`,
		`exec("ls " + dir)`,
	} {
		if len(findings(line, "SQLInjection")) != 0 {
			t.Errorf("false positive: %s", line)
		}
	}
}

func TestSecretsAreRedactedFromEveryFinding(t *testing.T) {
	source := "package x\n\nfunc f() {\n\tc := NewClient(\"ghp_abcdefghijklmnopqrstuvwxyz0123456789\", 7777)\n" +
		"\tpassword := \"hunter2hunter2\" + pad(7777) // TODO remove\n}\n"
	matches := NewPatternDetector().AnalyzeFile(source)
	if len(findings(source, "MagicNumber")) == 0 {
		t.Fatal("expected the magic numbers to still be reported")
	}
	for _, match := range matches {
		if strings.Contains(match.Content, "ghp_abc") || strings.Contains(match.Content, "hunter2") {
			t.Errorf("%s leaked a secret: %s", match.Pattern, match.Content)
		}
	}
}

func TestErrorHandledByReturnOrAfterClosure(t *testing.T) {
	source := `package x

func load(id string) ([]byte, error) {
	data, err := read(id)
	return data, err
}

func run() {
	err := func() error {
		a()
		b()
		c()
		d()
		e()
		f()
		return nil
	}()
	if err != nil {
		panic(err)
	}
}
`
	if got := findings(source, "ErrorNotReturned"); len(got) != 0 {
		t.Fatalf("handled errors were flagged: %+v", got)
	}
	ignored := "data, err := read(id)\nuse(data)\nreturn data, nil\n"
	if got := findings(ignored, "ErrorNotReturned"); len(got) != 1 || got[0].Line != 1 {
		t.Fatalf("an ignored error must be flagged: %+v", got)
	}
}

func TestTODOOnlyInCommentsAndTwoLineExceptPass(t *testing.T) {
	source := "export function addTodo(todos, todo) {\n  return [...todos, \"todo\", todo] // FIXME order\n}\n"
	if got := findings(source, "TODO"); len(got) != 1 || got[0].Line != 2 {
		t.Fatalf("TODO must only match comments: %+v", got)
	}
	python := "try:\n    run()\nexcept Exception:\n    pass\ntry:\n    run()\nexcept ValueError:\n    pass\n    log()\n"
	if got := findings(python, "EmptyCatch"); len(got) != 1 || got[0].Line != 3 {
		t.Fatalf("expected the except/pass at line 3: %+v", got)
	}
}

func TestFieldInitializerIsNotALongFunction(t *testing.T) {
	source := "public class Repo {\n  private final List<String> names = new ArrayList<>();\n  public abstract void f();\n" +
		strings.Repeat("  int f;\n", 120) + "  public int a() { return 1; }\n}\n"
	if got := findings(source, "LongFunction"); len(got) != 0 {
		t.Fatalf("no function here is long: %+v", got)
	}
}
