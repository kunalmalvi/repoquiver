use super::*;

fn count(matches: &[PatternMatch], pattern: &str) -> usize {
    matches.iter().filter(|m| m.pattern == pattern).count()
}

fn findings(source: &str, pattern: &str) -> Vec<PatternMatch> {
    PatternDetector::new()
        .analyze_file(source)
        .into_iter()
        .filter(|m| m.pattern == pattern)
        .collect()
}

#[test]
fn pattern_detector_finds_real_issues() {
    let source = "package main\n\nvar apiKey = \"sk-1234567890abcdefghijklmnop\"\n\nfunc load() {\n\tf, err := os.Open(\"x\")\n\tdata := read(f)\n\t_ = data\n}\n";
    let matches = PatternDetector::new().analyze_file(source);
    for want in ["HardcodedSecret", "ErrorNotReturned", "UnclosedResource"] {
        assert!(
            count(&matches, want) > 0,
            "expected {want}, got {matches:?}"
        );
    }
    for m in matches.iter().filter(|m| m.pattern == "HardcodedSecret") {
        assert!(
            !m.content.contains("sk-1234567890abcdefghijklmnop"),
            "{}",
            m.content
        );
        assert!(m.content.contains("[REDACTED]"), "{}", m.content);
    }
}

#[test]
fn pattern_detector_avoids_common_false_positives() {
    let source = "package main\n\nfunc load() error {\n\tif err := run(); err != nil {\n\t\treturn err\n\t}\n\tf, err := os.Open(\"x\")\n\tif err != nil {\n\t\treturn err\n\t}\n\tdefer func() { _ = f.Close() }()\n\treturn nil\n}\n";
    let matches = PatternDetector::new().analyze_file(source);
    assert_eq!(count(&matches, "ErrorNotReturned"), 0, "{matches:?}");
    assert_eq!(count(&matches, "UnclosedResource"), 0, "{matches:?}");
}

#[test]
fn long_function_detection() {
    let body = "\tx++\n".repeat(120);
    let source =
        format!("package main\n\nfunc long() {{\n{body}}}\n\nfunc short() {{\n\tx++\n}}\n");
    let long = findings(&source, "LongFunction");
    assert_eq!(long.len(), 1);
    assert_eq!(long[0].line, 3);
    assert_eq!(
        long[0].content,
        "Function has 122 lines (>100), consider splitting"
    );
}

#[test]
fn concept_search() {
    let search = SemanticSearch::new();
    for (query, want) in [
        ("auth", "authentication"),
        ("database queries", "database"),
        ("how does login work", "authentication"),
        ("error handling", "error_handling"),
    ] {
        let got = search.search_by_concept(query);
        assert_eq!(got.first(), Some(&want), "{query}: {got:?}");
    }
    assert!(search.search_by_concept("  ").is_empty());
}

#[test]
fn query_terms_expand_concepts_or_keep_meaningful_words() {
    let search = SemanticSearch::new();
    assert_eq!(
        search.query_terms("where are the Widgets built", &[] as &[&str]),
        ["built", "widget"]
    );
    assert_eq!(
        search.query_terms("x", &["cache", "cache"]),
        ["cache", "caching", "redis", "memcached", "store"]
    );
    assert_eq!(search.get_category("cache"), "performance");
    assert_eq!(search.get_related_concepts("api"), ["middleware"]);
    assert!(search.get_keywords("nothing").is_empty());
}

#[test]
fn detect_concepts_ranks_by_strength() {
    let search = SemanticSearch::new();
    assert!(search
        .detect_concepts("util/with.go", "package util\nfunc with() {}\n")
        .is_empty());
    let content = "package store\n// query the database table\nfunc Query() {}\nfunc migrate(schema string) {}\n// one session mention\n";
    let got = search.detect_concepts("internal/store/repository.go", content);
    assert_eq!(got.first(), Some(&"database"), "{got:?}");
    assert!(!got.contains(&"authentication"), "{got:?}");
}

#[test]
fn refactoring_detector_ignores_idiomatic_nil_checks() {
    let detector = RefactoringDetector::new();
    let flagged = |source: &str| {
        detector
            .analyze_file(source)
            .iter()
            .any(|r| r.title == "Explicit Null Check")
    };
    assert!(!flagged(&"if err != nil {\n\treturn err\n}\n".repeat(10)));
    assert!(flagged("if (user === null) {\n  return;\n}\n"));
}

#[test]
fn security_and_complexity_detectors() {
    let source = r#"package vuln

import (
	"crypto/md5"
	"crypto/tls"
	"fmt"
	"os/exec"
)

// apiKey = "sk-1234567890abcdefghijklmnop" comment should be ignored
const StatusOK = 200
const Port = 8080

func run(user string) {
	_ = fmt.Sprintf("SELECT * FROM users WHERE name = '%s'", user)
	_ = exec.Command("sh", "-c", "ls "+user)
	_ = tls.Config{InsecureSkipVerify: true}
	_ = md5.New()
	if a {
		if b {
			if c {
				if d {
					if e {
						_ = 98765
					}
				}
			}
		}
	}
}
"#;
    let matches = PatternDetector::new().analyze_file(source);
    for want in [
        "SQLInjection",
        "CommandInjection",
        "InsecureTLS",
        "WeakCrypto",
        "NestedCallbacks",
        "MagicNumber",
    ] {
        assert!(
            count(&matches, want) > 0,
            "expected {want}, got {matches:?}"
        );
    }
    assert_eq!(count(&matches, "HardcodedSecret"), 0, "{matches:?}");
    assert_eq!(count(&matches, "MagicNumber"), 1, "only 98765: {matches:?}");
    let detector = PatternDetector::new();
    assert_eq!(detector.get_security_issues(&matches).len(), 4);
    assert!(detector.get_quality_issues(&matches).is_empty());

    let branches = "\tif x == 1 {\n\t\treturn 1\n\t}\n".repeat(18);
    let complex =
        format!("package complex\n\nfunc branchy(x int) int {{\n{branches}\treturn 0\n}}\n");
    let refactorings = RefactoringDetector::new().analyze_file(&complex);
    for title in ["High Cyclomatic Complexity", "Potential Duplicate Code"] {
        assert!(
            refactorings.iter().any(|r| r.title == title),
            "{refactorings:?}"
        );
    }
    assert_eq!(
        compute_cyclomatic_complexity(&complex),
        [FunctionComplexity {
            start_line: 3,
            end_line: 59,
            complexity: 19
        }]
    );
}

#[test]
fn refactoring_report_groups_by_severity() {
    let detector = RefactoringDetector::new();
    assert_eq!(
        detector.generate_report(&[]),
        "No refactoring opportunities detected."
    );
    let found = detector
        .analyze_file("def f(x):\n    if x == null:\n        return\n    g()\n  return\n  h()\n");
    assert_eq!(
        detector.generate_report(&found),
        "Refactoring suggestions:\n\n[WARNING] (1)\n  - Unreachable Code (line 6): Code after return statement may be unreachable\n\n[SUGGESTION] (1)\n  - Explicit Null Check (line 2): Consider using optional chaining or Option/Result types for safer null handling\n\n"
    );
    assert_eq!(
        detector.get_suggestions(&found)[1],
        "[warning] Unreachable Code: Code after return statement may be unreachable (line 6)"
    );
}

#[test]
fn large_types_and_crowded_files_are_god_objects() {
    let detector = RefactoringDetector::new();
    let titles = |source: &str| -> Vec<(usize, String)> {
        detector
            .analyze_file(source)
            .into_iter()
            .filter(|r| r.title == "Potential God Object")
            .map(|r| (r.line, r.description))
            .collect()
    };
    let long = format!("x\npub struct Big {{\n{}}}\n", "  a: u8,\n".repeat(200));
    assert_eq!(
        titles(&long),
        [(
            2,
            "Type/class spans 202 lines (>200); consider splitting responsibilities".to_string()
        )]
    );
    assert_eq!(
        titles(&"fn a() {}\n".repeat(26)),
        [(
            1,
            "File defines 26 functions/methods (>25); consider splitting into focused modules"
                .to_string()
        )]
    );
}

#[test]
fn sql_injection_requires_sql_structure() {
    for line in [
        r#"db.query("SELECT * FROM users WHERE name = '" + req.query.name + "'")"#,
        r#"sql += " AND name = '" + name + "'""#,
        "const q = `SELECT id, name FROM ${table}`",
        r#"q = f"DELETE FROM users WHERE id = {uid}""#,
        r#"q := fmt.Sprintf("UPDATE users SET name = '%s'", name)"#,
        r#"q = "INSERT INTO " + table + " VALUES (1)""#,
        r#"cursor.execute("SELECT a FROM t WHERE id = %s" % uid)"#,
    ] {
        assert_eq!(findings(line, "SQLInjection").len(), 1, "{line}");
    }
    for line in [
        "const msg = `Delete ${name}?`",
        r#"return fmt.Errorf("failed to delete user %s", id)"#,
        r#"s := fmt.Sprintf("failed to delete user %s", id)"#,
        r#"msg = f"Could not update {name}""#,
        r#"label = "Select a value from " + name"#,
        r#"db.query("SELECT * FROM users WHERE id = $1", id)"#,
        r#"exec("ls " + dir)"#,
    ] {
        assert!(findings(line, "SQLInjection").is_empty(), "{line}");
    }
}

#[test]
fn secrets_are_redacted_from_every_finding() {
    let source = "package x\n\nfunc f() {\n\tc := NewClient(\"ghp_abcdefghijklmnopqrstuvwxyz0123456789\", 7777)\n\tpassword := \"hunter2hunter2\" + pad(7777) // TODO remove\n}\n";
    assert!(!findings(source, "MagicNumber").is_empty());
    for m in PatternDetector::new().analyze_file(source) {
        assert!(
            !m.content.contains("ghp_abc") && !m.content.contains("hunter2"),
            "{} leaked a secret: {}",
            m.pattern,
            m.content
        );
    }
}

#[test]
fn every_redaction_path_hides_the_value() {
    let line = "key = 'AKIAABCDEFGHIJKLMNOP' // TODO";
    assert_eq!(
        findings(line, "TODO")[0].content,
        "key = '[REDACTED]' // TODO"
    );
    // A secret with no quoted or token form hides the whole line.
    let line = "-----BEGIN PRIVATE KEY----- # TODO";
    assert_eq!(findings(line, "TODO")[0].content, "[REDACTED] # TODO");
    let line = "password_hint = x # token: 'aaaa bbbb cccc dddd' TODO";
    assert!(!findings(line, "TODO").is_empty());
}

#[test]
fn error_handled_by_return_or_after_closure() {
    let source = "package x\n\nfunc load(id string) ([]byte, error) {\n\tdata, err := read(id)\n\treturn data, err\n}\n\nfunc run() {\n\terr := func() error {\n\t\ta()\n\t\tb()\n\t\tc()\n\t\td()\n\t\te()\n\t\tf()\n\t\treturn nil\n\t}()\n\tif err != nil {\n\t\tpanic(err)\n\t}\n}\n";
    assert_eq!(findings(source, "ErrorNotReturned"), []);
    let ignored = "data, err := read(id)\nuse(data)\nreturn data, nil\n";
    let got = findings(ignored, "ErrorNotReturned");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].line, 1);
    // Interpolating the error counts as handling it.
    assert_eq!(
        findings("err = run()\nlog(f\"{err!r}\")\n", "ErrorNotReturned"),
        []
    );
}

#[test]
fn todo_only_in_comments_and_two_line_except_pass() {
    let source = "export function addTodo(todos, todo) {\n  return [...todos, \"todo\", todo] // FIXME order\n}\n";
    let got = findings(source, "TODO");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].line, 2);
    let python = "try:\n    run()\nexcept Exception:\n    pass\ntry:\n    run()\nexcept ValueError:\n    pass\n    log()\n";
    let got = findings(python, "EmptyCatch");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].line, 3);
    // A lifetime does not open a string that would hide the comment.
    assert_eq!(findings("fn f<'a>(x: &'a str) {} // todo", "TODO").len(), 1);
}

#[test]
fn field_initializer_is_not_a_long_function() {
    let source = format!(
        "public class Repo {{\n  private final List<String> names = new ArrayList<>();\n  public abstract void f();\n{}  public int a() {{ return 1; }}\n}}\n",
        "  int f;\n".repeat(120)
    );
    assert_eq!(findings(&source, "LongFunction"), []);
}

#[test]
fn character_classes_are_ascii_as_in_re2() {
    // A letter outside ASCII is a boundary, and a no-break space is not a space.
    assert_eq!(findings("// éTODO", "TODO").len(), 1);
    assert!(findings("verify\u{a0}=\u{a0}False", "InsecureTLS").is_empty());
    assert!(findings("verify\u{b}=\u{b}False", "InsecureTLS").is_empty());
    assert_eq!(findings("verify = False", "InsecureTLS").len(), 1);
}

#[test]
fn no_input_panics() {
    let pieces = [
        "é",
        "\u{130}",
        "\"",
        "'",
        "`",
        "\\",
        "#",
        "//",
        "/*",
        "*/",
        "{",
        "}",
        "(",
        "<",
        "&",
        "-",
        " ",
        "\n",
        "\r\n",
        "def ",
        "func ",
        "err",
        " := ",
        "os.Open(",
        "password=",
        "except:",
    ];
    let mut source = String::new();
    for a in pieces {
        for b in pieces {
            for c in pieces {
                source.extend([a, b, c, "\n"]);
            }
            let short = format!("{a}{b}");
            PatternDetector::new().analyze_file(&short);
            RefactoringDetector::new().analyze_file(&short);
            Summarizer::new().summarize_file(&short, &short, &[], &[]);
        }
    }
    PatternDetector::new().analyze_file(&source);
    RefactoringDetector::new().analyze_file(&source);
    SemanticSearch::new().detect_concepts("x.py", &source);
}

#[test]
fn summaries_state_only_what_the_evidence_supports() {
    let summarizer = Summarizer::new();
    let summarize = |path: &str, content: &str| {
        summarizer.generate_quick_summary(&summarizer.summarize_file(path, content, &[], &[]))
    };

    let prices = summarize("src/latest_prices.py", "def get(p):\n    return p[-1]\n");
    assert!(
        !prices.contains("Test") && !prices.contains("testing"),
        "{prices}"
    );
    assert!(prices.contains("1 function(s)"), "{prices}");

    let mut math = String::from("import x from 'y'\n// session token password\n");
    for i in 0..80 {
        math.push_str(&format!("export const fn{i} = (a: number) => a + {i}\n"));
    }
    math.push_str("export const label = 'create read update delete query database'\n");
    let out = summarize("src/client/math.ts", &math);
    for claim in ["CRUD", "Authentication", "database", "crypto", "networking"] {
        assert!(!out.contains(claim), "unsupported claim {claim:?}:\n{out}");
    }
    assert!(out.contains("80 function(s)"), "{out}");

    for path in ["Author.java", "clients/reader.go", "src/contest.py"] {
        let got = SemanticSearch::new().detect_concepts(path, "");
        assert!(got.is_empty(), "{path}: {got:?}");
    }
    let out = summarize("internal/auth/login.go", "package auth\nfunc Login() {}\n");
    assert_eq!(
        out,
        "File: internal/auth/login.go\nLanguage: Go | Lines: 3 | Complexity: simple\n\nPurpose: Authentication/authorization module (suggested by its path)\n\nFeatures:\n  - 1 function(s)\n\nDetected concepts: authentication\n"
    );
}

#[test]
fn advisor_suggests_and_ranks_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let auth = dir.path().join("auth.go");
    std::fs::write(&auth, "package auth\n").expect("write");
    let other = dir.path().join("zzz.txt");
    std::fs::write(&other, "nothing\n").expect("write");
    let files = [auth.display().to_string(), other.display().to_string()];
    let advisor = ContextAdvisor::new();

    let suggestions = advisor.get_suggestions_for_task("", "", "fix the login tests");
    let targets: Vec<&str> = suggestions.iter().map(|s| s.file_path.as_str()).collect();
    assert_eq!(
        targets,
        ["concept:authentication", "concept:security", "type:test"]
    );
    assert_eq!(
        advisor.generate_task_summary(&suggestions),
        "💡 Context Suggestions for this task:\n\n📌 context:\n   • concept:authentication\n      Reason: Task involves authentication\n   • concept:security\n      Reason: May need security-related context\n\n📌 test:\n   • type:test\n      Reason: Task involves testing\n\n"
    );
    assert_eq!(
        advisor.generate_task_summary(&[]),
        "No specific context suggestions for this task."
    );
    let recommended = advisor.recommend_context_files("missing", "login", &files);
    assert_eq!(recommended.len(), 1);
    assert_eq!(recommended[0].file_path, files[0]);
    assert_eq!(
        advisor.get_optimal_context_window("login", &files),
        [files[0].clone()]
    );
}
