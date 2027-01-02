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
    assert!(!flagged("if (user === null) {\n  return;\n}\n"));
    assert!(flagged(
        "if (user !== null && user.name) {\n  greet();\n}\n"
    ));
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
    let found = detector.analyze_file(
        "def f(x):\n    if x != null && x.y:\n        return\n    g()\n  return\n  h()\n",
    );
    assert_eq!(
        detector.generate_report(&found),
        "Refactoring suggestions:\n\n[WARNING] (1)\n  - Unreachable Code (line 6): Code after return statement may be unreachable\n\n[SUGGESTION] (1)\n  - Explicit Null Check (line 2): The check and the access can be one optional chain (?.)\n\n"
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
        "File: internal/auth/login.go\nLanguage: Go | Lines: 3\nStructure: simple (from size, imports, exports and topics, not code complexity)\n\nPurpose: Authentication/authorization module (suggested by its path)\n\nFeatures:\n  - 1 function(s)\n\nDetected concepts: authentication\n"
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

fn found_lines(path: &str, source: &str, pattern: &str) -> Vec<usize> {
    PatternDetector::new()
        .analyze_source(path, source)
        .into_iter()
        .filter(|m| m.pattern == pattern)
        .map(|m| m.line)
        .collect()
}

#[test]
fn short_hardcoded_passwords_are_found_and_redacted() {
    for (line, secret) in [
        ("password = 'SuperSecret123!'", "SuperSecret123!"),
        ("DB_PASSWORD = 'hunter2hunter2'", "hunter2hunter2"),
        (r#"const password = "P@ssw0rd";"#, "P@ssw0rd"),
        (r#"  "password": "s3cr3t!","#, "s3cr3t!"),
        (r#"config["password"] = "admin123""#, "admin123"),
        (r#"var dbPwd string = "qwe123""#, "qwe123"),
        (r#"adminPwd := "letmein!""#, "letmein!"),
        ("secret: str = 'abc123def'", "abc123def"),
        ("'passwd' => 'Tr0ub4dor',", "Tr0ub4dor"),
        (r#"if password == "zx81spectrum" {"#, "zx81spectrum"),
        (r#"String apiKey = "a1b2c3d4";"#, "a1b2c3d4"),
        (r#"client_secret=b"k3yk3yk3y""#, "k3yk3yk3y"),
        ("token = 'deadbeef42'", "deadbeef42"),
        ("const password = `Passw0rd1`", "Passw0rd1"),
        ("stripe = 'sk_live_4eC39HqLyjWZ'", "sk_live_4eC39HqLyjWZ"),
    ] {
        let got = findings(line, "HardcodedSecret");
        assert_eq!(got.len(), 1, "{line}");
        assert!(!got[0].content.contains(secret), "{}", got[0].content);
        assert!(got[0].content.contains("[REDACTED"), "{}", got[0].content);
    }
}

#[test]
fn placeholders_references_and_labels_are_not_secrets() {
    for line in [
        r#"password = "changeme""#,
        r#"password = "<password>""#,
        r#"password = "your_password1""#,
        r#"password = "xxxxxxxx""#,
        r#"password = "********""#,
        r#"password = "test1234""#,
        r#"password = os.environ["DB_PASSWORD"]"#,
        r#"const password = process.env.PASSWORD_2;"#,
        r#"password = "${DB_PASSWORD}""#,
        r#"password = "$DB_PASSWORD1""#,
        r#"password = "%(password)s""#,
        r#"password = "DB_PASSWORD_2""#,
        r#"password = "env:DB_PASS_1""#,
        "password: str",
        "password: string;",
        r#"password: "string","#,
        r#"password = "password""#,
        r#"<input autocomplete="current-password" type="password">"#,
        r#"const password = "new-password";"#,
        r#"const password = "confirmPassword";"#,
        r#""password": "Passwort","#,
        r##"const password = "#password";"##,
        r#"const password = ".password-field";"#,
        r#"reset_password = "/users/reset/2""#,
        r#"forgot_password = "ws://h/r?v=2""#,
        r#"'password' => 'required|string|min:8',"#,
        r#"password = "auth.pwd.v2""#,
        r#"password_field = "user_passwd_1""#,
        r#"token_type = "oauth2""#,
        r#"secret = "sha256""#,
        r#"const token = "ident";"#,
        r#"eos_token = "</s>""#,
        r#"pad_token = "[PAD]""#,
        r#"token = "v1beta""#,
        r#"[aux_sym_string_token1] = "string_token1","#,
        r#"const secret = "client_secret_2";"#,
        r#"password = """#,
        r#"label := "Enter your password:""#,
    ] {
        assert_eq!(findings(line, "HardcodedSecret"), [], "{line}");
    }
}

#[test]
fn shell_commands_built_from_parts_are_found() {
    let js = "const { exec, execSync: run } = require('child_process');\nfunction f(h) {\n  exec('ping ' + h);\n  run(`ls ${h}`, { cwd: h });\n  exec('echo a+b');\n  exec('ls ' + '-l', done);\n  /x/.exec(h + 'y');\n  regex.exec(`${h}`);\n  exec(\n    `ping ${h}`,\n  );\n}\n";
    assert_eq!(found_lines("a.js", js, "CommandInjection"), [3, 4, 9]);
    let module = "import * as cp from 'node:child_process';\ncp.exec('rm ' + dir);\ncp.execFile('rm', [dir + 'x']);\nrequire('child_process').exec(`rm ${dir}`);\n";
    assert_eq!(found_lines("a.ts", module, "CommandInjection"), [2, 4]);
    let python = "import subprocess\nsubprocess.check_output(c, shell=True)\nsubprocess.run(cmd.format(x), shell=True)\nsubprocess.check_call(\n    c,\n    shell=True,\n)\ncheck_output(c, shell = True)\nsubprocess.getoutput('ls ' + d)\nsubprocess.check_output(['ls', d])\nsubprocess.run(c, shell=False)\n";
    assert_eq!(
        found_lines("b.py", python, "CommandInjection"),
        [2, 3, 4, 8, 9]
    );
}

#[test]
fn empty_catch_blocks_over_several_lines_are_found() {
    let source = "try { g(); } catch (e) {\n  }\ntry {\n} catch {\n\n}\ncatch (Exception e)\n{\n}\ntry {\n} catch (e) {\n  // missing files are fine\n}\ntry {\n} catch (e) { // ignored\n}\ntry {\n} catch (e) {\n  log(e);\n}\np.catch((e) => {\n});\ntry { a() } catch {}\n";
    assert_eq!(found_lines("a.js", source, "EmptyCatch"), [1, 4, 7, 23]);
}

#[test]
fn unsafe_c_functions_are_found_in_c_only() {
    let c = "#include <stdio.h>\n#include <string.h>\nvoid f(char *s) {\n  char b[8];\n  gets(b);\n  strcpy(b, s);\n  printf(s);\n  fprintf(stderr, s);\n  std::strcat(b, s);\n}\n";
    for path in ["c.c", "c.hpp", ""] {
        assert_eq!(found_lines(path, c, "BufferOverflow"), [5, 6, 9], "{path}");
        assert_eq!(found_lines(path, c, "FormatString"), [7, 8], "{path}");
    }
    let safe = "#include <stdio.h>\nchar *gets(char *s);\n__NTH (strcpy (char *__restrict d, const char *s))\nvoid f(void) {\n  fgets(b, 8, stdin);\n  strcpy(b, \"ok\");\n  obj->strcpy(b, s);\n  printf(\"%s\", s);\n  printf(USAGE);\n  snprintf(b, 8, fmt, s);\n  // gets(b)\n  puts(\"printf(s)\");\n}\n";
    assert_eq!(found_lines("c.c", safe, "BufferOverflow"), [0; 0]);
    assert_eq!(found_lines("c.c", safe, "FormatString"), [0; 0]);
    assert_eq!(
        found_lines("a.rb", "name = gets()\n", "BufferOverflow"),
        [0; 0]
    );
    assert_eq!(
        found_lines("a.go", "printf(message)\n", "FormatString"),
        [0; 0]
    );
}

#[test]
fn returned_resources_and_non_security_hashes_are_not_flagged() {
    let go = "func open(p string) (*os.File, error) {\n\treturn os.Open(p)\n}\n\nfunc create(p string) (*os.File, error) {\n\tf, err := os.Create(p)\n\tif err != nil {\n\t\treturn nil, err\n\t}\n\treturn f, nil\n}\n\nfunc store(p string) (*Store, error) {\n\tdb, err := sql.Open(\"x\", p)\n\treturn &Store{db: db}, err\n}\n\nfunc size(p string) int64 {\n\tf, _ := os.Open(p)\n\treturn sizeOf(f)\n}\n";
    assert_eq!(found_lines("d.go", go, "UnclosedResource"), [19]);
    let python = "a = hashlib.md5(b, usedforsecurity=False)\nb = hashlib.sha1(\n    data,\n    usedforsecurity=False,\n)\nc = hashlib.md5(b)\nd = hashlib.md5(b, usedforsecurity=True)\ne = hashlib.md5(x, usedforsecurity=False) + hashlib.md5(y)\n";
    assert_eq!(found_lines("h.py", python, "WeakCrypto"), [6, 7, 8]);
}

#[test]
fn nested_types_close_where_searching_from_each_would_find() {
    let choices = [
        "class A {",
        "struct B {",
        "class C {",
        "{",
        "}",
        "}}",
        "  x = 1;",
        "class D {}",
        "  y { }",
    ];
    let mut state = 1u64;
    for round in 0..60 {
        // More closing braces in some rounds than in others.
        let lines: Vec<&str> = (0..700)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let pick = (state >> 33) as usize % (choices.len() + round % 12);
                choices.get(pick).copied().unwrap_or("  z();")
            })
            .collect();
        let mut expected = Vec::new();
        for (start, line) in lines.iter().enumerate() {
            let types = ["class ", "struct "];
            if !types.iter().any(|t| line.starts_with(t)) || super::lines::brace_delta(line).0 == 0
            {
                continue;
            }
            let mut depth = 0i64;
            let end = lines[start..].iter().position(|line| {
                let (open, close) = super::lines::brace_delta(line);
                depth += open as i64 - close as i64;
                depth <= 0
            });
            let span = end.map_or(lines.len() - start, |at| at + 1);
            if span > 200 {
                expected.push((start + 1, format!("spans {span} lines")));
            }
        }
        let found: Vec<(usize, String)> = RefactoringDetector::new()
            .analyze_file(&lines.join("\n"))
            .into_iter()
            .filter(|r| r.title == "Potential God Object" && r.description.contains("spans"))
            .map(|r| {
                let span = r.description.split(" (").next().unwrap_or_default();
                (r.line, span.trim_start_matches("Type/class ").to_string())
            })
            .collect();
        assert_eq!(found, expected, "round {round}");
    }
}

#[test]
fn deeply_nested_types_are_analyzed_quickly() {
    let source = "class A {\n".repeat(25_000) + &"}\n".repeat(25_000);
    let started = std::time::Instant::now();
    let found = RefactoringDetector::new().analyze_file(&source);
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "took {took:?}");
    let god = found.iter().filter(|r| r.title == "Potential God Object");
    assert_eq!(god.count(), 24_900);
}

#[test]
fn ternaries_and_when_branches_are_decisions() {
    let cases: &[(&str, &str, usize)] = &[
        (
            "a.c",
            "int f(int a, int b)\n{\n    int m = a > b ? a : b;\n    char c = '?';\n    return m>0?m:-m; /* why ? */\n}\n",
            3,
        ),
        (
            "B.java",
            "class B {\n  int f(List<?> x, Map<String, ?> y, Class<? extends T> z) {\n    return x.isEmpty()\n        ? 1\n        : y.isEmpty() ?\n            2 : 3;\n  }\n}\n",
            3,
        ),
        (
            "c.ts",
            "export function f(a?: number, o?: { b?(): void }) {\n  const x = o?.b?.() ?? a ?? 0;\n  x ??= 1;\n  return `${x > 0 ? \"yes?\" : [\"no ?\"]}` + /a ?b/.source;\n}\n",
            2,
        ),
        (
            "d.cs",
            "class D {\n  int F(int? a, string? s) {\n    var t = s as string ?? s?[0].ToString();\n    return a.HasValue ? a.Value : 0;\n  }\n}\n",
            2,
        ),
        (
            "e.php",
            "<?php\nfunction f(?int $a, $b): ?string {\n    $c = $b ?: 'x';\n    return $a?->y ?? ($a ? 'a' : null);\n}\n",
            3,
        ),
        (
            "f.rb",
            "def f(a)\n  a.nil? ? 1 : 2\nend\n",
            2,
        ),
        (
            "g.swift",
            "func f(a: Int?, b: [Int]?) -> Int {\n    let c = b?.first ?? 0\n    return a! > 0 ? c : (try? g()) ?? 1\n}\n",
            2,
        ),
        // `?` is not a ternary in Rust.
        ("h.rs", "fn f() -> Option<u8> {\n    let a = g()?;\n    Some(a)\n}\n", 1),
        (
            "i.kt",
            "fun f(a: Any?, l: List<Int>): Int {\n    val d = l.map { x -> x + 1 }\n    val e = when (val v = a.let { it }) {\n        is String -> v.length\n        1, 2 -> { l.sumOf { y -> y } }\n        in listOf(3, 4) -> when { v == 3 -> 1; else -> 2 }\n        else -> a?.hashCode() ?: 0\n    }\n    val g: (Int) -> Int = { it }\n    `when`(e).thenReturn { z -> z }\n    return e\n}\n",
            5,
        ),
    ];
    for &(path, source, expected) in cases {
        let file = crate::indexer::parse_version(path, source.as_bytes()).expect(path);
        let found: Vec<usize> = function_complexity(&file)
            .iter()
            .map(|f| f.complexity)
            .collect();
        assert_eq!(found, [expected], "{path}");
    }
}

/// Forms that slip past naive patterns. Each must be masked both in what is
/// echoed from a line and in a signature or doc comment.
#[test]
fn adversarial_credential_forms_are_masked() {
    for (text, secret) in [
        // Formats of particular services, under any name. Each made-up token is
        // written in halves, so that no scanner takes it for a real one.
        (
            concat!(
                r#"google = "AIza"#,
                r#"SyD-9tSrke72PouQMnMXa7eZSW0jkFMBWY""#
            ),
            "9tSrke72PouQMnMX",
        ),
        (
            concat!(r#"gl = "glp"#, r#"at-xYz123abcDEF456ghiJK""#),
            "xYz123abcDEF456",
        ),
        (
            concat!(r#"hub = "hf"#, r#"_AbCdEfGhIjKlMnOpQrStUvWxYz012345""#),
            "AbCdEfGhIjKlMnOp",
        ),
        (
            concat!(r#"pay = "sk_te"#, r#"st_4eC39HqLyjWZp7aBcD""#),
            "4eC39HqLyjWZ",
        ),
        (
            concat!(r#"aws = "ASIA"#, r#"IOSFODNN7EXAMPLQ""#),
            "IOSFODNN7",
        ),
        (
            concat!(
                "Call with eyJhbGciOiJIUzI1NiJ9.",
                "eyJzdWIiOiIxMjM0In0.dozjgNryP4J3jVmNHl0w5N"
            ),
            "dozjgNryP4J3",
        ),
        // A format of one's own, under a name that only ends in "key".
        (r#"MYCO_KEY = "mc9f8a7b6c5d4e3f2a1b0c""#, "9f8a7b6c5d4e"),
        (
            r#"signing_key = "Zm9vYmFyYmF6cXV4MTIzNDU2""#,
            "Zm9vYmFyYmF6",
        ),
        // Not quoted.
        ("# DB_PASSWORD=hunter2abc", "hunter2abc"),
        ("export API_KEY=abcd1234efgh5678", "abcd1234efgh"),
        ("password: S3cretPass!", "S3cretPass!"),
        ("// token = 9f8a7b6c5d4e3f2a", "9f8a7b6c"),
        // Connection strings.
        (
            r#"url = "postgres://admin:s3cretpw9@db:5432/app""#,
            "s3cretpw9",
        ),
        (
            r#"MONGO = "mongodb+srv://u:Passw0rd@cluster0.net""#,
            "Passw0rd",
        ),
        (
            r#"REDIS = "redis://:p4ssw0rdz@localhost:6379""#,
            "p4ssw0rdz",
        ),
        (
            r#"cs = "Server=db;User Id=sa;Password=Str0ngPass9;""#,
            "Str0ngPass9",
        ),
        (
            r#"az = "AccountName=x;AccountKey=abc123DEF456ghi789==;""#,
            "abc123DEF456",
        ),
        // Split into parts.
        (r#"password = "hunt" + "er2!""#, "er2!"),
        (r#"const apiKey = "a1b2" + "c3d4e5";"#, "c3d4e5"),
        (r#"$token = 'qq11' . 'zz22';"#, "zz22"),
    ] {
        let signature = super::redact_secrets(text).unwrap_or_else(|| text.to_string());
        assert!(
            !signature.contains(secret),
            "signature of {text}: {signature}"
        );
        let line = format!("{text} # TODO");
        for found in findings(&line, "TODO") {
            assert!(!found.content.contains(secret), "{}", found.content);
        }
    }
}

#[test]
fn a_private_key_spread_over_a_comment_is_masked_whole() {
    let doc = "Example:\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA0Z3VS5JJcds3\nAoGBAPkfVQzKtQ0yAb\n-----END RSA PRIVATE KEY-----\nThen load it.";
    let shown = super::redact_secrets(doc).unwrap();
    assert!(
        !shown.contains("MIIEow") && !shown.contains("AoGBAP"),
        "{shown}"
    );
    assert!(shown.contains("Then load it."), "{shown}");
    // Cut off before its end, as long comments are.
    let cut = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQ";
    assert!(!super::redact_secrets(cut).unwrap().contains("MIIEv"));
}

/// Masking must not eat the code that signatures are made of.
#[test]
fn ordinary_declarations_are_not_masked() {
    for text in [
        "def login(username: str, password: str) -> bool:",
        "def refresh(token: Oauth2Token, secret: Base64Encoder) -> None:",
        "func (s *Server) SetKey(key string, token TokenV2) error",
        "token = lexer.next()",
        "password = userInput2",
        "secret = client_secret_v2",
        "public static final String PASSWORD_FIELD = \"user_password\";",
        "cache_key = \"user:profile:settings:v2\"",
        "primary_key = \"id\"",
        "const KEY_ENTER = \"Enter\";",
        "idempotency_key: Optional[str] = None",
        "url = \"https://example.com:8080/path/to/page\"",
        "remote = \"git@github.com:org/repo.git\"",
        "dsn = \"postgres://${USER}:${PASSWORD}@db/app\"",
        "name = \"first\" + \"last\"",
        "fn token_count(tokens: &[Token], max_tokens: usize) -> usize",
    ] {
        assert_eq!(super::redact_secrets(text), None, "{text}");
    }
}

#[test]
fn a_password_in_a_connection_string_is_reported() {
    let line = r#"db = connect("postgres://admin:s3cretpw9@db/app")"#;
    let found = findings(line, "HardcodedSecret");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(!found[0].content.contains("s3cretpw9"), "{found:?}");
    for harmless in [
        r#"db = connect("postgres://user:password@localhost/app")"#,
        r#"db = connect(f"postgres://admin:{password}@db/app")"#,
    ] {
        assert!(
            findings(harmless, "HardcodedSecret").is_empty(),
            "{harmless}"
        );
    }
}

#[test]
fn checks_keep_to_what_they_can_be_right_about() {
    let found = |path: &str, source: &str, pattern: &str| found_lines(path, source, pattern);
    // Go's way with errors and resources says nothing of other languages.
    let python = "def f():\n    echo(\n        err=True,\n    )\n";
    assert!(found("a.py", python, "ErrorNotReturned").is_empty());
    let node = "function f() {\n  http.get(url, (res) => {\n    res.resume()\n  })\n}\n";
    assert!(found("a.js", node, "UnclosedResource").is_empty());
    assert!(found("a.js", "const error = read();\n", "ErrorNotReturned").is_empty());
    let go = "package a\n\nvar errBad = errors.New(\"bad\")\n";
    assert!(found("a.go", go, "ErrorNotReturned").is_empty());
    // Tests spell out values and print.
    let test = "run(98765);\nconsole.log(x);\n";
    for pattern in ["MagicNumber", "ConsoleLog"] {
        assert!(found("a.test.js", test, pattern).is_empty(), "{pattern}");
        assert_eq!(found("a.js", test, pattern).len(), 1, "{pattern}");
    }
    // A number with a name is not magic.
    for line in [
        "retryDelayMs: 1500,",
        "this.keepAlive = 72000;",
        "[-32603]: 'INTERNAL',",
    ] {
        assert!(found("a.js", line, "MagicNumber").is_empty(), "{line}");
    }
    assert_eq!(
        found("a.js", "setTimeout(tick, 72000);", "MagicNumber").len(),
        1
    );
}

#[test]
fn repeated_type_lists_and_tables_are_not_duplicate_code() {
    let list = "type A = {\n  firstValue,\n  secondValue,\n  thirdValue,\n  fourthValue,\n  fifthValue,\n  sixthValue,\n};\n";
    let found = RefactoringDetector::new().analyze_file(&list.repeat(3));
    assert!(
        found.iter().all(|r| r.title != "Potential Duplicate Code"),
        "{found:?}"
    );
}

#[test]
fn secret_placeholder_does_not_bypass_generics_or_comments() {
    // Generic angle brackets `<string, string>` or trailing "example" comment
    // must NOT suppress a real secret literal on the same line.
    let generic_line =
        r#"const secrets: Record<string, string> = { api_key: "live_secret_value_9a8b7c6d5e" };"#;
    let found = findings(generic_line, "HardcodedSecret");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(!found[0].content.contains("9a8b7c6d5e"));

    let comment_line = concat!(
        r#"token = "sk-"#,
        r#"1234567890abcdefghijklmnop" // example config"#
    );
    let found = findings(comment_line, "HardcodedSecret");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(!found[0].content.contains("1234567890"));
    assert!(super::redact_secrets(comment_line).is_some_and(|r| !r.contains("1234567890")));

    // Bearer and PyPI tokens are detected and redacted.
    let bearer = concat!(r#"hdr = "Bearer "#, r#"AbCdEf1234567890GhIjKlMnOpQr""#);
    assert_eq!(findings(bearer, "HardcodedSecret").len(), 1);
    let pypi = concat!(
        r#"tok = "pypi-"#,
        r#"AgEIcHlwaS5vcmcCJDEyMzQ1Njc4OTBhYmNkZWY""#
    );
    assert_eq!(findings(pypi, "HardcodedSecret").len(), 1);
}

#[test]
fn hardened_security_rules_and_language_aware_stripping() {
    assert_eq!(
        found_lines(
            "app.tsx",
            "const el = <div dangerouslySetInnerHTML={{ __html: html }} />;",
            "XSS"
        ),
        [1]
    );
    assert_eq!(
        found_lines(
            "view.js",
            "el.innerHTML = userInput;\nel.innerHTML = '';\n",
            "XSS"
        ),
        [1]
    );
    assert_eq!(
        found_lines(
            "load.py",
            "a = pickle.loads(data)\nb = yaml.load(raw)\nc = yaml.load(raw, Loader=yaml.SafeLoader)\n",
            "UnsafeDeserialization"
        ),
        [1, 2]
    );
    assert_eq!(
        found_lines(
            "run.js",
            "eval(userCode)\nmodel.eval()\nnew Function(body)\n",
            "CodeInjection"
        ),
        [1, 3]
    );
    // Trailing comment must not trigger SQLi on a parameterized query.
    assert!(found_lines(
        "q.go",
        r#"db.Query("SELECT id FROM users WHERE id = $1", id) // TODO: + extra"#,
        "SQLInjection"
    )
    .is_empty());
    // Rust attributes (#[...]) and lifetimes (&'a str) are not treated as comments/strings.
    let rust = "#[allow(dead_code)]\nfn f<'a>(x: &'a str) { println!(\"{}\", x); }\n";
    assert_eq!(found_lines("a.rs", rust, "ConsoleLog"), [2]);
    // LHS assignment with null guard cannot be rewritten to optional chaining.
    let refactor = RefactoringDetector::new();
    let assign_hits = refactor.analyze_file("if (user !== null && user.name = 'x') {}\n");
    assert!(assign_hits.iter().all(|r| r.title != "Explicit Null Check"));
}

#[test]
fn semantic_stem_patterns_and_snapshot_summary_work() {
    let semantic = SemanticSearch::new();
    assert!(semantic
        .detect_concepts("src/UserHandler.ts", "")
        .contains(&"api"));
    assert!(semantic
        .detect_concepts("src/OrderRepository.java", "")
        .contains(&"database"));
    assert!(!semantic
        .detect_concepts("src/AuthService.ts", "")
        .contains(&"database"));

    let src = "//! Token bucket rate limiter for outbound RPCs.\npub fn allow() -> bool { true }\n";
    let snapshot = crate::indexer::parse_version("src/limiter.rs", src.as_bytes()).unwrap();
    let summary = Summarizer::new().summarize_snapshot(&snapshot);
    assert_eq!(summary.language, "Rust");
    assert!(
        summary.purpose.contains("Token bucket rate limiter"),
        "{:?}",
        summary.purpose
    );
}
