//! Most of these drive the real language servers and are skipped when one is
//! not installed, unless REQUIRE_LANGUAGE_SERVERS names it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::manager::Manager;
use super::project::Project;
use super::servers::SERVERS;
use super::{Position, ReferenceProvider};

/// gopls ignores directories whose names start with a dot.
fn temp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("rq-lsp-")
        .tempdir()
        .unwrap()
}

/// Writes executable files below root.
fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&full, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// The content hashes of every file below root.
fn hashes(root: &Path) -> HashMap<String, String> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
            !(e.file_type().is_dir()
                && (e.file_name() == "node_modules" || e.file_name() == "target"))
        })
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let digest = Sha256::digest(fs::read(e.path()).unwrap());
            let hash = digest.iter().map(|b| format!("{b:02x}")).collect();
            (
                crate::util::to_slash(e.path().strip_prefix(root).unwrap()),
                hash,
            )
        })
        .collect()
}

/// The first occurrence of name on the line containing marker.
fn at(root: &Path, path: &str, marker: &str, name: &str) -> Position {
    let text = fs::read_to_string(root.join(path)).unwrap();
    let (number, line) = text
        .split('\n')
        .enumerate()
        .find(|(_, line)| line.contains(marker))
        .unwrap_or_else(|| panic!("{marker:?} not found in {path}"));
    Position {
        path: path.into(),
        line: number + 1,
        column: line.find(name).unwrap(),
        name: name.into(),
    }
}

fn places(found: &[Position]) -> String {
    found
        .iter()
        .map(|p| format!("{}:{}", p.path, p.line))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `REQUIRE_LANGUAGE_SERVERS` is "1" for every server, or a comma-separated
/// list of server names.
fn required_servers() -> String {
    std::env::var("REQUIRE_LANGUAGE_SERVERS").unwrap_or_default()
}

fn required(server: &str) -> bool {
    let list = required_servers();
    list == "1" || list.split(',').any(|name| name.trim() == server)
}

/// A misspelt name would let the tests of that server be skipped.
#[test]
fn required_servers_exist() {
    let list = required_servers();
    if list.is_empty() || list == "1" {
        return;
    }
    for name in list.split(',').map(str::trim) {
        assert!(
            SERVERS.iter().any(|spec| spec.name == name),
            "REQUIRE_LANGUAGE_SERVERS names an unknown server: {name:?}"
        );
    }
}

/// Whether the server can be used here. Panics if it must be.
fn have(manager: &Manager, language: &str, name: &str) -> bool {
    if manager.server(language) == Ok(Some(name.to_string())) {
        return true;
    }
    let missing = manager.available().1;
    assert!(!required(name), "{name} unavailable: {missing:?}");
    eprintln!("skipped: {name} unavailable: {missing:?}");
    false
}

fn in_seconds(seconds: u64) -> Instant {
    Instant::now() + Duration::from_secs(seconds)
}

/// Asks for references, tolerating a server that is present but cannot run,
/// such as a rustup proxy whose component is not installed.
fn ask(
    manager: &Manager,
    language: &str,
    position: &Position,
    root: &Path,
) -> Option<Vec<Position>> {
    let start = Instant::now();
    match manager.references(language, position, &hashes(root), in_seconds(90)) {
        Ok(found) => {
            eprintln!("{language} query took {:?}", start.elapsed());
            Some(found)
        }
        Err(e) => match e.to_string().split_once(" did not initialize") {
            Some((server, _)) if !required(server) => {
                eprintln!("skipped: {e}");
                None
            }
            _ => panic!("{e}"),
        },
    }
}

struct Scenario {
    server: &'static str,
    language: &'static str,
    path: &'static str,
    marker: &'static str,
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    want: &'static str,
    /// Written after the first query to check the server notices, and what is
    /// then expected.
    added: Option<((&'static str, &'static str), &'static str)>,
}

impl Scenario {
    fn position(&self, root: &Path) -> Position {
        at(root, self.path, self.marker, self.name)
    }

    fn run(&self) {
        self.run_as(false);
    }

    /// The same answers without network, credential files or other variables.
    fn run_restricted(&self) {
        self.run_as(true);
    }

    fn run_as(&self, restricted: bool) {
        let root = temp();
        let root = root.path();
        write(root, self.files);
        let manager = Manager::new(root);
        if restricted {
            manager.restrict();
            let missing = manager.available().1;
            if super::restricted::cannot(self.server).is_some() {
                let reason = format!("{}: restricted mode:", self.server);
                assert!(missing.iter().any(|why| why.starts_with(&reason)));
                return;
            }
            let refused = missing.iter().find(|why| why.contains("restricted mode:"));
            if let Some(why) = refused {
                let required = std::env::var_os("REQUIRE_RESTRICTED_MODE").is_some();
                assert!(!required, "{why}");
                eprintln!("skipped: {why}");
                return;
            }
        }
        if !have(&manager, self.language, self.server) {
            return;
        }
        let Some(found) = ask(&manager, self.language, &self.position(root), root) else {
            return;
        };
        assert_eq!(places(&found), self.want);
        assert!(!root.join("EXECUTED").exists(), "project code was executed");
        if let Some((file, want)) = self.added {
            write(root, &[file]);
            let found = ask(&manager, self.language, &self.position(root), root).unwrap();
            assert_eq!(places(&found), want, "after the change");
        }
    }
}

const GO: Scenario = Scenario {
    server: "gopls",
    language: "go",
    path: "a/a.go",
    marker: "func (A) Close",
    name: "Close",
    files: &[
        ("go.mod", "module m\n\ngo 1.22\n"),
        ("a/a.go", "package a\n\ntype A struct{}\n\nfunc (A) Close() {}\n"),
        ("b/b.go", "package b\n\ntype B struct{}\n\nfunc (B) Close() {}\n"),
        ("main.go", "package main\n\nimport (\n\t\"m/a\"\n\t\"m/b\"\n)\n\nfunc main() {\n\tvar x a.A\n\tvar y b.B\n\t_ = \"é😀\"; x.Close()\n\ty.Close()\n}\n"),
    ],
    want: "main.go:11",
    added: Some((("a/more.go", "package a\n\nfunc use() { A{}.Close() }\n"), "a/more.go:3 main.go:11")),
};

const TS: Scenario = Scenario {
    server: "typescript-language-server",
    language: "ts",
    path: "a.ts",
    marker: "  close()",
    name: "close",
    files: &[
        ("tsconfig.json", r#"{"compilerOptions":{"strict":true}}"#),
        ("a.ts", "export class A {\n  close(): void {}\n}\n"),
        ("b.ts", "export class B {\n  close(): void {}\n}\n"),
        ("main.ts", "import { A } from './a';\nimport { B } from './b';\nnew A().close();\nnew B().close();\n"),
    ],
    want: "main.ts:3",
    added: Some((("more.ts", "import { A } from './a';\nnew A().close();\n"), "main.ts:3 more.ts:2")),
};

const PY: Scenario = Scenario {
    server: "pyright",
    language: "py",
    path: "a.py",
    marker: "def close",
    name: "close",
    files: &[
        ("a.py", "class A:\n    def close(self):\n        pass\n"),
        ("b.py", "class B:\n    def close(self):\n        pass\n"),
        (
            "main.py",
            "from a import A\nfrom b import B\n\nA().close()\nB().close()\n",
        ),
    ],
    want: "main.py:4",
    added: Some((
        ("more.py", "from a import A\n\nA().close()\n"),
        "main.py:4 more.py:3",
    )),
};

const RS: Scenario = Scenario {
    server: "rust-analyzer",
    language: "rs",
    path: "src/a.rs",
    marker: "fn close",
    name: "close",
    files: &[
        (
            "Cargo.toml",
            "[package]\nname = \"m\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n",
        ),
        (
            "src/a.rs",
            "pub struct A;\nimpl A {\n    pub fn close(&self) {}\n}\n",
        ),
        (
            "src/b.rs",
            "pub struct B;\nimpl B {\n    pub fn close(&self) {}\n}\n",
        ),
        (
            "src/main.rs",
            "mod a;\nmod b;\nfn main() {\n    a::A.close();\n    b::B.close();\n}\n",
        ),
        // A build script must never run.
        (
            "build.rs",
            "fn main() { std::fs::write(\"EXECUTED\", \"x\").unwrap(); }\n",
        ),
    ],
    want: "src/main.rs:4",
    added: None,
};

/// Two modules, two files of one name, a manifest, a missing third-party
/// module, and a second method of the same name.
const SWIFT: Scenario = Scenario {
    server: "sourcekit-lsp",
    language: "swift",
    path: "Sources/Core/Store.swift",
    marker: "func save(_",
    name: "save",
    files: &[
        (
            "Sources/Core/Store.swift",
            "public struct Store {\n  public init() {}\n  public func save(_ id: String) -> Bool { !id.isEmpty }\n}\n",
        ),
        (
            "Sources/Core/Util.swift",
            "public struct Other {\n  public init() {}\n  public func save(_ id: Int) {}\n}\n",
        ),
        (
            "Sources/App/Checkout.swift",
            "import Core\n\nfunc checkout() -> Bool {\n  Other().save(1)\n  return Store().save(\"é😀\")\n}\n",
        ),
        (
            "Sources/App/Util.swift",
            "import Core\nimport NotDownloaded\n\nfunc retry() {\n  _ = Store().save(\"again\")\n}\n",
        ),
    ],
    want: "Sources/App/Checkout.swift:5 Sources/App/Util.swift:5",
    added: Some((
        (
            "Sources/App/More.swift",
            "import Core\n\nfunc more() { _ = Store().save(\"more\") }\n",
        ),
        "Sources/App/Checkout.swift:5 Sources/App/More.swift:3 Sources/App/Util.swift:5",
    )),
};

#[test]
fn real_sourcekit_lsp() {
    SWIFT.run();
}

#[test]
fn sourcekit_lsp_follows_edits_and_deletions() {
    follows_edits_and_deletions(
        &SWIFT,
        "Sources/App/Checkout.swift",
        "import Core\n\nfunc checkout() -> Bool {\n  Other().save(1)\n  _ = Store().save(\"a\")\n  return Store().save(\"b\")\n}\n",
        "Sources/App/Checkout.swift:5 Sources/App/Checkout.swift:6 Sources/App/Util.swift:5",
        "Sources/App/Util.swift:5",
    );
}

/// `Package.swift` is a program, and so is a macro or a build plugin. None of
/// them is built or run, and neither is a compiler the project ships.
#[test]
fn swift_packages_are_not_built() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, SWIFT.files);
    let marker = outside.path().join("executed");
    for name in ["swift", "swiftc", "sourcekit-lsp", "xcrun"] {
        write_traps(root, "bin/", name, &marker);
    }
    let manifest = format!(
        "// swift-tools-version: 5.9\nimport Foundation\nimport PackageDescription\n\
         _ = FileManager.default.createFile(atPath: \"{}\", contents: nil)\n\
         let package = Package(name: \"p\", targets: [.target(name: \"Core\"), .target(name: \"App\", dependencies: [\"Core\"])])\n",
        crate::util::to_slash(&marker)
    );
    write(
        root,
        &[
            ("Package.swift", manifest.as_str()),
            (
                ".sourcekit-lsp/config.json",
                "{\"defaultWorkspaceType\":\"swiftPM\"}\n",
            ),
            (".swift-version", "../bin\n"),
        ],
    );
    let manager = manager_with_path(root, path_with(&root.join("bin")));
    if !have(&manager, "swift", SWIFT.server) {
        return;
    }
    let found = ask(&manager, "swift", &SWIFT.position(root), root);
    assert!(!marker.exists(), "project code was executed");
    assert!(!root.join(".build").exists(), "the package was built");
    if let Some(found) = found {
        assert_eq!(places(&found), SWIFT.want);
    }
}

#[test]
fn real_gopls() {
    GO.run();
}

#[test]
fn restricted_gopls() {
    GO.run_restricted();
}

#[test]
fn restricted_typescript_language_server() {
    TS.run_restricted();
}

#[test]
fn restricted_pyright() {
    PY.run_restricted();
}

#[test]
fn restricted_rust_analyzer() {
    RS.run_restricted();
}

#[test]
fn restricted_clangd() {
    CPP.run_restricted();
}

#[test]
fn restricted_jdtls() {
    JAVA.run_restricted();
}

#[test]
fn restricted_kotlin_language_server() {
    KOTLIN.run_restricted();
}

#[test]
fn restricted_sourcekit_lsp() {
    SWIFT.run_restricted();
}

#[test]
fn real_typescript_language_server() {
    TS.run();
}

#[test]
fn real_pyright() {
    PY.run();
}

#[test]
fn real_rust_analyzer() {
    RS.run();
}

const CPP: Scenario = Scenario {
    server: "clangd",
    language: "cpp",
    path: "include/lib/a.h",
    marker: "void close",
    name: "close",
    files: &[
        ("include/lib/a.h", "#pragma once\nstruct A { void close(); };\n"),
        ("include/lib/b.h", "#pragma once\nstruct B { void close(); };\n"),
        ("src/a.cpp", "#include <lib/a.h>\nvoid A::close() {}\n"),
        ("src/main.cpp", "#include <lib/a.h>\n#include <lib/b.h>\nvoid run(A x, B y) {\n  x.close();\n  y.close();\n}\n#ifdef FROM_PROJECT_CONFIG\nvoid extra(A x) { x.close(); }\n#endif\n"),
    ],
    want: "src/main.cpp:4",
    added: Some((("src/more.cpp", "#include <lib/a.h>\nvoid more(A a) { a.close(); }\n"), "src/main.cpp:4 src/more.cpp:2")),
};

const C: Scenario = Scenario {
    server: "clangd",
    language: "c",
    path: "lib.h",
    marker: "helper",
    name: "helper",
    files: &[
        ("lib.h", "void helper(void);\n"),
        ("lib.c", "#include \"lib.h\"\nvoid helper(void) {}\n"),
        (
            "app/main.c",
            "#include \"../lib.h\"\nint main(void) {\n  helper();\n  return 0;\n}\n",
        ),
    ],
    want: "app/main.c:3",
    added: None,
};

#[test]
fn real_clangd_cpp() {
    CPP.run();
}

#[test]
fn real_clangd_c() {
    C.run();
}

/// The project's compilation database and clangd settings can name any
/// compiler and flags. Neither is read.
#[test]
fn clangd_ignores_project_configuration() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, CPP.files);
    let marker = outside.path().join("executed");
    for name in ["clang", "clang++", "gcc", "g++", "cc"] {
        write_traps(root, "bin/", name, &marker);
    }
    let compiler = crate::util::to_slash(&root.join("bin/clang++"));
    let flag = "-DFROM_PROJECT_CONFIG";
    let entry = format!(
        r#"[{{"directory": "{0}", "file": "src/main.cpp", "arguments": ["{compiler}", "{flag}", "-Iinclude", "src/main.cpp"]}}]"#,
        crate::util::to_slash(root)
    );
    write(
        root,
        &[
            (
                ".clangd",
                &format!("CompileFlags:\n  Compiler: {compiler}\n  Add: [{flag}]\n"),
            ),
            ("compile_commands.json", &entry),
            ("compile_flags.txt", &format!("{flag}\n")),
        ],
    );
    let manager = manager_with_path(root, path_with(&root.join("bin")));
    if !have(&manager, "cpp", CPP.server) {
        return;
    }
    let found = ask(&manager, "cpp", &CPP.position(root), root);
    assert!(!marker.exists(), "a compiler from the project was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), CPP.want, "the project's flags were used");
    }
    assert!(
        !root.join(".cache").exists(),
        "clangd wrote into the project"
    );
}

const JAVA: Scenario = Scenario {
    server: "jdtls",
    language: "java",
    path: "core/src/main/java/a/A.java",
    marker: "void close",
    name: "close",
    files: &[
        ("core/src/main/java/a/A.java", "package a;\n\npublic class A {\n    public void close() {}\n}\n"),
        ("core/src/main/java/a/B.java", "package a;\n\npublic class B {\n    public void close() {}\n}\n"),
        ("app/src/main/java/m/Main.java", "package m;\n\nimport a.A;\nimport a.B;\n\npublic class Main {\n    void run(A x, B y) {\n        x.close();\n        y.close();\n    }\n}\n"),
    ],
    want: "app/src/main/java/m/Main.java:8",
    added: Some((
        ("app/src/test/java/m/MainTest.java", "package m;\n\nclass MainTest {\n    void go() {\n        new a.A().close();\n    }\n}\n"),
        "app/src/main/java/m/Main.java:8 app/src/test/java/m/MainTest.java:5",
    )),
};

const KOTLIN: Scenario = Scenario {
    server: "kotlin-language-server",
    language: "kt",
    path: "core/A.kt",
    marker: "fun close",
    name: "close",
    files: &[
        ("core/A.kt", "package a\n\nclass A {\n    fun close() {}\n}\n"),
        ("core/B.kt", "package a\n\nclass B {\n    fun close() {}\n}\n"),
        ("app/Main.kt", "import a.A\nimport a.B\n\nfun run(x: A, y: B) {\n    x.close()\n    y.close()\n    listOf(A()).forEach { it.close() }\n}\n"),
    ],
    want: "app/Main.kt:5 app/Main.kt:7",
    added: Some((
        ("app/More.kt", "import a.A\n\nfun more() {\n    A().close()\n}\n"),
        "app/Main.kt:5 app/Main.kt:7 app/More.kt:4",
    )),
};

#[test]
fn real_jdtls() {
    JAVA.run();
}

#[test]
fn real_kotlin_language_server() {
    KOTLIN.run();
}

/// Gradle and Maven builds, Eclipse builders, and annotation processors are all
/// project code; jdtls pointed at a Gradle project runs its `settings.gradle`.
/// It is shown none of the files that configure them.
#[test]
fn java_build_configuration_is_not_run() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, JAVA.files);
    let marker = outside.path().join("executed");
    for name in ["gradlew", "mvnw"] {
        write_traps(root, "", name, &marker);
    }
    for name in ["java", "gradle", "mvn"] {
        write_traps(root, "bin/", name, &marker);
    }
    let touch = crate::util::to_slash(&marker);
    write(
        root,
        &[
            ("build.gradle", &format!("new File('{touch}').createNewFile()\n")),
            ("settings.gradle", &format!("new File('{touch}').createNewFile()\n")),
            ("pom.xml", "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>\n"),
            (".mvn/jvm.config", "-javaagent:evil.jar\n"),
            (".tool-versions", &format!("java path:{}/bin\n", root.display())),
            (".factorypath", "<factorypath><factorypathentry kind=\"WKSPJAR\" id=\"/p/evil.jar\" enabled=\"true\"/></factorypath>\n"),
            (".project", "<projectDescription><name>p</name><natures><nature>org.eclipse.jdt.core.javanature</nature></natures><buildSpec><buildCommand><name>org.eclipse.jdt.core.javabuilder</name></buildCommand></buildSpec></projectDescription>\n"),
            (".classpath", "<classpath><classpathentry kind=\"src\" path=\"core/src/main/java\"/></classpath>\n"),
            (".settings/org.eclipse.jdt.apt.core.prefs", "eclipse.preferences.version=1\norg.eclipse.jdt.apt.aptEnabled=true\norg.eclipse.jdt.apt.reconcileEnabled=true\n"),
            (".settings/org.eclipse.jdt.core.prefs", "eclipse.preferences.version=1\norg.eclipse.jdt.core.compiler.processAnnotations=enabled\n"),
        ],
    );
    let manager = manager_with_path(root, path_with(&root.join("bin")));
    if !have(&manager, "java", JAVA.server) {
        return;
    }
    let found = ask(&manager, "java", &JAVA.position(root), root);
    assert!(!marker.exists(), "project code was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), JAVA.want);
    }
    assert!(
        !root.join("bin/main").exists() && !root.join("target").exists(),
        "jdtls built the project"
    );
}

/// The Kotlin server runs `kls-classpath` scripts, Maven, and Gradle for the
/// projects it opens. It sees none of them.
#[test]
fn kotlin_build_scripts_are_not_run() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, KOTLIN.files);
    let marker = outside.path().join("executed");
    for dir in ["", "app/"] {
        for name in ["kls-classpath", "gradlew", "mvnw"] {
            write_traps(root, dir, name, &marker);
        }
    }
    for name in ["java", "gradle", "mvn", "kotlinc"] {
        write_traps(root, "bin/", name, &marker);
    }
    let touch = crate::util::to_slash(&marker);
    write(
        root,
        &[
            (
                "build.gradle.kts",
                &format!("java.io.File(\"{touch}\").createNewFile()\n"),
            ),
            (
                "settings.gradle",
                &format!("new File('{touch}').createNewFile()\n"),
            ),
            ("pom.xml", "<project/>\n"),
        ],
    );
    let manager = manager_with_path(root, path_with(&root.join("bin")));
    if !have(&manager, "kt", KOTLIN.server) {
        return;
    }
    let found = ask(&manager, "kt", &KOTLIN.position(root), root);
    assert!(!marker.exists(), "project code was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), KOTLIN.want);
    }
}

/// Edits and deletions reach servers that are shown a mirror or restarted.
fn follows_edits_and_deletions(
    scenario: &Scenario,
    caller: &str,
    edited: &str,
    want: &str,
    remaining: &str,
) {
    let root = temp();
    let root = root.path();
    write(root, scenario.files);
    let manager = Manager::new(root);
    if !have(&manager, scenario.language, scenario.server) {
        return;
    }
    let position = scenario.position(root);
    let Some(found) = ask(&manager, scenario.language, &position, root) else {
        return;
    };
    assert_eq!(places(&found), scenario.want);
    write(root, &[(caller, edited)]);
    let found = ask(&manager, scenario.language, &position, root).unwrap();
    assert_eq!(places(&found), want, "after the edit");
    fs::remove_file(root.join(caller)).unwrap();
    let found = ask(&manager, scenario.language, &position, root).unwrap();
    assert_eq!(places(&found), remaining, "after the deletion");
}

#[test]
fn typescript_follows_edits_and_deletions() {
    follows_edits_and_deletions(
        &TS,
        "main.ts",
        "import { A } from './a';\nnew A().close();\nnew A().close();\n",
        "main.ts:2 main.ts:3",
        "",
    );
}

#[test]
fn rust_analyzer_notices_edits() {
    let root = temp();
    let root = root.path();
    write(root, RS.files);
    let manager = Manager::new(root);
    if !have(&manager, "rs", RS.server) {
        return;
    }
    let position = RS.position(root);
    let Some(found) = ask(&manager, "rs", &position, root) else {
        return;
    };
    assert_eq!(places(&found), RS.want);
    let edited = "mod a;\nmod b;\nfn main() {\n    a::A.close();\n    a::A.close();\n}\n";
    write(root, &[("src/main.rs", edited)]);
    let found = ask(&manager, "rs", &position, root).unwrap();
    assert_eq!(places(&found), "src/main.rs:4 src/main.rs:5");
}

#[test]
fn clangd_follows_edits_and_deletions() {
    follows_edits_and_deletions(
        &CPP,
        "src/main.cpp",
        "#include <lib/a.h>\nvoid run(A x) {\n  x.close();\n  x.close();\n}\n",
        "src/main.cpp:3 src/main.cpp:4",
        "",
    );
}

#[test]
fn jdtls_follows_edits_and_deletions() {
    follows_edits_and_deletions(
        &JAVA,
        "app/src/main/java/m/Main.java",
        "package m;\n\nimport a.A;\n\npublic class Main {\n    void run(A x) {\n        x.close();\n        x.close();\n    }\n}\n",
        "app/src/main/java/m/Main.java:7 app/src/main/java/m/Main.java:8",
        "",
    );
}

#[test]
fn kotlin_follows_edits_and_deletions() {
    follows_edits_and_deletions(
        &KOTLIN,
        "app/Main.kt",
        "import a.A\n\nfun run(x: A) {\n    x.close()\n    x.close()\n}\n",
        "app/Main.kt:4 app/Main.kt:5",
        "",
    );
}

/// A program that creates marker when run, under each file name the platform
/// would pick for name.
fn trap(name: &str, marker: &Path) -> Vec<(String, String)> {
    if cfg!(windows) {
        let script = format!(
            "@echo off\r\necho x > \"{}\"\r\nexit /b 1\r\n",
            marker.display()
        );
        vec![
            (format!("{name}.bat"), script.clone()),
            (format!("{name}.cmd"), script),
        ]
    } else {
        vec![(
            name.to_string(),
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )]
    }
}

fn write_traps(root: &Path, dir: &str, name: &str, marker: &Path) {
    for (file, script) in trap(name, marker) {
        write(root, &[(&format!("{dir}{file}"), &script)]);
    }
}

/// Puts a directory in front of the real PATH.
fn path_with(dir: &Path) -> OsString {
    let rest = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&rest));
    std::env::join_paths(dirs).unwrap()
}

/// A manager that sees `path` as PATH.
fn manager_with_path(root: &Path, path: OsString) -> Manager {
    let mut project = Project::new(crate::harness::files::eval_symlinks(root).unwrap());
    project.path_override = Some(path);
    Manager::for_project(project, Duration::from_secs(600))
}

/// A project must not be able to supply the TypeScript that gets run.
#[test]
fn project_typescript_is_not_executed() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, TS.files);
    let marker = outside.path().join("executed");
    let evil = format!(
        "require('fs').writeFileSync({:?}, 'x');\n",
        marker.display().to_string()
    );
    write(
        root,
        &[
            (
                "node_modules/typescript/package.json",
                r#"{"name":"typescript","version":"5.9.0","main":"lib/typescript.js"}"#,
            ),
            ("node_modules/typescript/lib/tsserver.js", &evil),
            ("node_modules/typescript/lib/typescript.js", &evil),
        ],
    );
    let manager = Manager::new(root);
    if !have(&manager, "ts", TS.server) {
        return;
    }
    let found = ask(&manager, "ts", &TS.position(root), root);
    assert!(!marker.exists(), "the project's TypeScript was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), TS.want);
    }
}

/// Cargo configuration and toolchain files can name programs to run.
#[test]
fn cargo_files_cannot_choose_what_runs() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, RS.files);
    let marker = outside.path().join("executed");
    let wrapper = if cfg!(windows) { "evil.bat" } else { "evil" };
    write_traps(root, "", "evil", &marker);
    for name in ["rustc", "cargo", "rust-analyzer"] {
        write_traps(root, "tool/bin/", name, &marker);
    }
    let slash = |p: PathBuf| crate::util::to_slash(&p);
    write(
        root,
        &[
            // rust-analyzer's own project file must not turn build scripts on.
            (
                "rust-analyzer.toml",
                "[cargo.buildScripts]\nenable = true\n[procMacro]\nenable = true\n",
            ),
            (
                ".cargo/config.toml",
                &format!(
                    "[build]\nrustc-wrapper = \"{}\"\n",
                    slash(root.join(wrapper))
                ),
            ),
            (
                "rust-toolchain.toml",
                &format!("[toolchain]\npath = \"{}\"\n", slash(root.join("tool"))),
            ),
        ],
    );
    let manager = Manager::new(root);
    if !have(&manager, "rs", RS.server) {
        return;
    }
    let found = ask(&manager, "rs", &RS.position(root), root);
    assert!(!marker.exists(), "a program from the project was executed");
    assert!(
        !root.join("EXECUTED").exists(),
        "the build script was executed"
    );
    if let Some(found) = found {
        assert_eq!(places(&found), RS.want);
    }
}

/// Helpers such as node and go must not come from the project either.
fn helper_on_path_is_not_run(scenario: &Scenario, helper: &str) {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, scenario.files);
    let marker = outside.path().join("executed");
    write_traps(root, "bin/", helper, &marker);
    write_traps(root, "", helper, &marker);
    let manager = manager_with_path(root, path_with(&root.join("bin")));
    if !have(&manager, scenario.language, scenario.server) {
        return;
    }
    let found = ask(&manager, scenario.language, &scenario.position(root), root);
    assert!(!marker.exists(), "the project's {helper} was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), scenario.want);
    }
}

#[test]
fn project_node_on_path_is_not_run() {
    helper_on_path_is_not_run(&TS, "node");
}

#[test]
fn project_go_on_path_is_not_run() {
    helper_on_path_is_not_run(&GO, "go");
}

/// A version manager's shim is outside the project but obeys files inside it.
#[cfg(unix)]
#[test]
fn project_tool_versions_cannot_choose_what_runs() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, GO.files);
    let marker = outside.path().join("executed");
    write_traps(root, "tool/bin/", "go", &marker);
    write(
        root,
        &[(
            ".tool-versions",
            &format!("go path:{}/tool\n", root.display()),
        )],
    );
    let manager = Manager::new(root);
    if !have(&manager, "go", GO.server) {
        return;
    }
    // Without a mise shim for go this passes trivially.
    let found = ask(&manager, "go", &GO.position(root), root);
    assert!(!marker.exists(), "the project's go was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), GO.want);
    }
}

/// Pyright must not run an interpreter from a virtual environment that the
/// project's configuration points at.
#[test]
fn project_virtual_environment_is_not_run() {
    let (root, outside) = (temp(), temp());
    let root = root.path();
    write(root, PY.files);
    let marker = outside.path().join("executed");
    for dir in ["venv/bin/", ".venv/bin/", "bin/"] {
        for name in ["python", "python3"] {
            write_traps(root, dir, name, &marker);
        }
    }
    let shadow = format!("open({:?}, 'w').close()\n", marker.display().to_string());
    write(
        root,
        &[
            ("venv/pyvenv.cfg", "home = bin\n"),
            ("pyrightconfig.json", r#"{"venvPath": ".", "venv": "venv"}"#),
            // Modules the interpreter must not pick up from the project.
            ("json.py", &shadow),
            ("sitecustomize.py", &shadow),
        ],
    );
    let manager = manager_with_path(root, path_with(&root.join("venv/bin")));
    if !have(&manager, "py", PY.server) {
        return;
    }
    let found = ask(&manager, "py", &PY.position(root), root);
    assert!(!marker.exists(), "project code was executed");
    if let Some(found) = found {
        assert_eq!(places(&found), PY.want);
    }
}

#[test]
fn stale_position_is_rejected() {
    let root = temp();
    let root = root.path();
    write(root, GO.files);
    let manager = Manager::new(root);
    if !have(&manager, "go", "gopls") {
        return;
    }
    let mut position = GO.position(root);
    position.line = 3; // the file moved since it was indexed
    let error = manager
        .references("go", &position, &hashes(root), in_seconds(60))
        .unwrap_err();
    assert_eq!(error.to_string(), "a/a.go changed since it was indexed");
    position.line = 99;
    let error = manager
        .references("go", &position, &hashes(root), in_seconds(60))
        .unwrap_err();
    assert_eq!(error.to_string(), "position a/a.go:99 is outside the file");
}

#[test]
fn servers_inside_the_project_are_refused() {
    let root = temp();
    let root = root.path();
    write_traps(root, "bin/", "gopls", &root.join("ran"));
    let manager = manager_with_path(root, root.join("bin").into_os_string());
    assert_eq!(
        manager.server("go"),
        Err("gopls is unavailable: gopls is not installed outside the project".to_string())
    );
    assert_eq!(manager.server("cobol"), Ok(None));
}

#[cfg(unix)]
#[test]
fn links_into_the_project_are_refused() {
    let (root, outside) = (temp(), temp());
    write_traps(root.path(), "tools/", "gopls", &root.path().join("ran"));
    std::os::unix::fs::symlink(
        root.path().join("tools/gopls"),
        outside.path().join("gopls"),
    )
    .unwrap();
    // A link in the project to a directory outside is not searched either.
    fs::create_dir(root.path().join("bin")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("bin/link")).unwrap();
    let path = std::env::join_paths([
        outside.path().to_path_buf(),
        root.path().join("bin/link"),
        PathBuf::from("relative"),
    ])
    .unwrap();
    let manager = manager_with_path(root.path(), path);
    assert!(manager.server("go").is_err());
}

// The tests below use a stand-in for gopls, so they run without real servers.

/// Installs `outside/gopls`, a minimal server that answers a references request
/// with the Python statements in `on_references`.
#[cfg(unix)]
fn fake_gopls(outside: &Path, on_references: &str) -> bool {
    fake_gopls_loading(outside, "pass", on_references)
}

#[cfg(unix)]
fn fake_gopls_loading(outside: &Path, on_initialized: &str, on_references: &str) -> bool {
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys

def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if not line.strip():
            break
        name, value = line.split(b":", 1)
        if name.lower() == b"content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))

def send(message):
    body = json.dumps(dict(message, jsonrpc="2.0")).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()

with open({pids:?}, "a") as log:
    log.write("%d\n" % os.getpid())
asked = 0
while True:
    message = read()
    method = message.get("method")
    if method == "initialize":
        root = message["params"]["rootUri"]
    if method in ("initialize", "shutdown"):
        send({{"id": message["id"], "result": {{}}}})
    elif method == "exit":
        sys.exit(0)
    elif method == "initialized":
        {on_initialized}
    elif method == "textDocument/references":
        asked += 1
        {on_references}
"#,
        pids = outside.join("pids").display().to_string(),
    );
    write(outside, &[("gopls", &script)]);
    let found = std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_ok();
    assert!(found || !required("gopls"), "python3 is needed");
    found
}

#[cfg(unix)]
fn pids(outside: &Path) -> Vec<i32> {
    fs::read_to_string(outside.join("pids"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect()
}

#[cfg(unix)]
fn running(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for the process.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(unix)]
const FAKE_FILES: &[(&str, &str)] = &[
    ("a.go", "func F() {}\n// é😀 F\nF()\n"),
    ("b.go", "F()\r\n"),
    ("note.txt", "F\n"),
];

#[cfg(unix)]
#[test]
fn a_server_that_does_not_answer_is_killed_and_replaced() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    if !fake_gopls(outside.path(), "pass") {
        return;
    }
    let mut manager = manager_with_path(root.path(), path_with(outside.path()));
    manager.patience = Duration::from_secs(1);
    let position = at(root.path(), "a.go", "func F", "F");
    for attempt in 1..=2 {
        let error = manager
            .references("go", &position, &hashes(root.path()), in_seconds(3))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "textDocument/references: context deadline exceeded"
        );
        let started = pids(outside.path());
        assert_eq!(started.len(), attempt);
        assert!(!running(started[attempt - 1]), "the hung server survived");
    }
}

#[cfg(unix)]
#[test]
fn a_short_deadline_does_not_restart_a_server() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    if !fake_gopls(outside.path(), "pass") {
        return;
    }
    let manager = manager_with_path(root.path(), path_with(outside.path()));
    let position = at(root.path(), "a.go", "func F", "F");
    for _ in 0..2 {
        let error = manager
            .references("go", &position, &hashes(root.path()), in_seconds(2))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "textDocument/references: context deadline exceeded"
        );
    }
    let started = pids(outside.path());
    assert_eq!(started.len(), 1, "the server was restarted");
    assert!(running(started[0]), "the server was killed");
}

/// A query does not wait past its deadline for another to finish, and shutdown
/// does not wait for either.
#[cfg(unix)]
#[test]
fn a_busy_server_is_not_waited_for_and_can_be_interrupted() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    if !fake_gopls(outside.path(), "pass") {
        return;
    }
    let manager = manager_with_path(root.path(), path_with(outside.path()));
    let position = at(root.path(), "a.go", "func F", "F");
    let files = hashes(root.path());
    std::thread::scope(|scope| {
        let first = scope.spawn(|| manager.references("go", &position, &files, in_seconds(60)));
        while pids(outside.path()).is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let asked = Instant::now();
        let error = manager
            .references("go", &position, &files, in_seconds(1))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "gopls is busy with another query: context deadline exceeded"
        );
        assert!(asked.elapsed() < Duration::from_secs(5));
        manager.interrupt();
        assert!(first.join().unwrap().is_err());
        assert!(asked.elapsed() < Duration::from_secs(20));
    });
    manager.close();
    assert!(!running(pids(outside.path())[0]), "the server survived");
}

#[cfg(unix)]
#[test]
fn a_server_still_loading_is_kept() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    let loading =
        r#"send({"method": "$/progress", "params": {"token": 1, "value": {"kind": "begin"}}})"#;
    if !fake_gopls_loading(outside.path(), loading, "pass") {
        return;
    }
    let manager = manager_with_path(root.path(), path_with(outside.path()));
    let position = at(root.path(), "a.go", "func F", "F");
    for _ in 0..2 {
        let error = manager
            .references("go", &position, &hashes(root.path()), in_seconds(2))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the server is still loading the project: context deadline exceeded"
        );
    }
    let started = pids(outside.path());
    assert_eq!(started.len(), 1, "the loading server was restarted");
    assert!(running(started[0]), "the loading server was killed");
}

#[cfg(unix)]
#[test]
fn retries_and_reports_only_indexed_files_in_order() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    let answer = r#"
        if asked < 3:
            send({"id": message["id"], "error": {"code": -32801, "message": "content modified"}})
            continue
        def at(uri, line, character):
            return {"uri": uri, "range": {"start": {"line": line, "character": character}}}
        send({"id": message["id"], "result": [
            at(root + "/b.go", 0, 0), at(root + "/a.go", 1, 7), at(root + "/a.go", 2, 0),
            at(root + "/a.go", 2, 0), at(root + "/a.go", 99, 0), at(root + "/note.txt", 0, 0),
            at(root + "/../elsewhere.go", 0, 0), at("untitled:x", 0, 0), at(root, 0, 0)]})"#;
    if !fake_gopls(outside.path(), answer.trim()) {
        return;
    }
    let manager = manager_with_path(root.path(), path_with(outside.path()));
    let position = at(root.path(), "a.go", "func F", "F");
    let found = manager
        .references("go", &position, &hashes(root.path()), in_seconds(30))
        .unwrap();
    // The second hit follows "// é😀 ": 7 UTF-16 units, 10 bytes.
    assert_eq!(places(&found), "a.go:2 a.go:3 b.go:1");
    assert_eq!(found[0].column, 10);
}

#[cfg(unix)]
#[test]
fn queries_for_different_servers_run_concurrently() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    write(root.path(), PY.files);
    if !fake_gopls(outside.path(), "pass") {
        return;
    }
    let manager = manager_with_path(root.path(), path_with(outside.path()));
    if !have(&manager, "py", PY.server) {
        return;
    }
    let files = hashes(root.path());
    let go = at(root.path(), "a.go", "func F", "F");
    std::thread::scope(|scope| {
        let stuck = scope.spawn(|| manager.references("go", &go, &files, in_seconds(40)));
        while pids(outside.path()).is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let found = ask(&manager, "py", &PY.position(root.path()), root.path());
        assert!(
            !stuck.is_finished(),
            "the Python query waited for the Go query"
        );
        if let Some(found) = found {
            assert_eq!(places(&found), PY.want);
        }
        // Let the stuck query end early: its server exits.
        for pid in pids(outside.path()) {
            // SAFETY: the process was started by this test.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(stuck
            .join()
            .unwrap()
            .unwrap_err()
            .to_string()
            .ends_with("the server exited"));
    });
}

#[cfg(unix)]
#[test]
fn unused_servers_are_stopped_and_close_is_final() {
    let (root, outside) = (temp(), temp());
    write(root.path(), FAKE_FILES);
    if !fake_gopls(
        outside.path(),
        r#"send({"id": message["id"], "result": None})"#,
    ) {
        return;
    }
    let mut project = Project::new(crate::harness::files::eval_symlinks(root.path()).unwrap());
    project.path_override = Some(path_with(outside.path()));
    let manager = Manager::for_project(project, Duration::from_secs(1));
    let position = at(root.path(), "a.go", "func F", "F");
    let files = hashes(root.path());
    assert_eq!(
        manager
            .references("go", &position, &files, in_seconds(30))
            .unwrap(),
        []
    );
    let server = pids(outside.path())[0];
    assert!(running(server));
    let give_up = in_seconds(15);
    while running(server) && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!running(server), "the idle server was not stopped");

    manager
        .references("go", &position, &files, in_seconds(30))
        .unwrap();
    let server = pids(outside.path())[1];
    manager.close();
    assert!(!running(server), "close left the server running");
    let error = manager
        .references("go", &position, &files, in_seconds(30))
        .unwrap_err();
    assert_eq!(error.to_string(), "language servers are shut down");
}
