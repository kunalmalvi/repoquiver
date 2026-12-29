//! Resolution of the declaration-based languages. These need no parser: the
//! names come from the file contents.

use std::sync::Arc;

use super::*;

/// Resolves in-memory files; language keys follow the extension.
fn resolve(files: &[(&str, &str)]) -> BTreeMap<String, Vec<String>> {
    let root = tempfile::tempdir().unwrap();
    resolve_in(root.path(), files)
}

fn resolve_in(root: &Path, files: &[(&str, &str)]) -> BTreeMap<String, Vec<String>> {
    let mut snapshots: Vec<Arc<FileSnapshot>> = files
        .iter()
        .map(|&(path, content)| {
            Arc::new(FileSnapshot {
                path: path.to_string(),
                language: crate::util::ext(path).trim_start_matches('.').to_string(),
                content: content.to_string(),
                ..FileSnapshot::default()
            })
        })
        .collect();
    snapshots.sort_by(|a, b| a.path.cmp(&b.path));
    resolve_all(root, &snapshots, &mut FactsCache::default()).imports
}

#[track_caller]
fn expect(resolved: &BTreeMap<String, Vec<String>>, want: &[(&str, &str)]) {
    for (file, deps) in want {
        let got = resolved
            .get(*file)
            .map_or_else(String::new, |d| d.join(" "));
        assert_eq!(&got, deps, "dependencies of {file}");
    }
}

#[test]
fn csharp_namespaces_and_usings() {
    let resolved = resolve(&[
        (
            "Models/User.cs",
            "namespace App.Models;\npublic class User { public string Name { get; set; } }\n",
        ),
        (
            "Models/Order.cs",
            "namespace App.Models { public record Order(int Id); public enum State { New } }\n",
        ),
        (
            "Other/User.cs",
            "namespace Legacy { public class User {} }\n",
        ),
        (
            "Services/UserService.cs",
            "using System.Linq;\nusing App.Models;\n\nnamespace App.Services;\n\
             // Order is only mentioned in a comment\n\
             public class UserService { public User Get() => new User { Name = \"State\" }; }\n",
        ),
        (
            "Services/Relative.cs",
            "namespace App\n{\n    using Models;\n    class Relative { Order o; }\n}\n",
        ),
        (
            "Full.cs",
            "class Full { object a = new App.Models.User(); object b = global::Legacy.User.Empty; }\n",
        ),
        (
            "Alias.cs",
            "using M = App.Models;\nclass Alias { M.Order order; }\n",
        ),
        (
            "Unrelated.cs",
            "namespace Elsewhere; class Unrelated { User u; Order o; }\n",
        ),
        (
            "Interpolated.cs",
            "using App.Models;\nclass Interpolated { string s = $\"{{Order}} {State.New}\"; }\n",
        ),
    ]);
    expect(
        &resolved,
        &[
            ("Services/UserService.cs", "Models/User.cs"),
            ("Services/Relative.cs", "Models/Order.cs"),
            ("Full.cs", "Models/User.cs Other/User.cs"),
            ("Alias.cs", "Models/Order.cs"),
            ("Unrelated.cs", ""),
            ("Interpolated.cs", "Models/Order.cs"),
            ("Models/User.cs", ""),
        ],
    );
}

#[test]
fn csharp_partial_classes_extensions_attributes_and_global_usings() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("App.csproj"),
        "<Project><ItemGroup><Using Include=\"App.Extra\" /></ItemGroup></Project>\n",
    )
    .unwrap();
    let resolved = resolve_in(
        root.path(),
        &[
            ("Globals.cs", "global using App.Util;\n"),
            (
                "Util/Ext.cs",
                "namespace App.Util;\npublic static class Ext\n{\n    public static string Slug(this string s) => s;\n}\n",
            ),
            (
                "Util/Audit.cs",
                "namespace App.Util;\npublic class AuditAttribute : System.Attribute {}\n",
            ),
            ("Extra/Clock.cs", "namespace App.Extra; public class Clock {}\n"),
            (
                "Form.cs",
                "namespace App.Ui;\npublic partial class Form\n{\n    public Form() { InitializeComponent(); }\n}\n",
            ),
            (
                "Form.Designer.cs",
                "namespace App.Ui;\npartial class Form\n{\n    private void InitializeComponent()\n    {\n        var x = 1;\n    }\n}\n",
            ),
            (
                "Main.cs",
                "using App.Ui;\n[Audit]\nclass Main { Clock c; Form f = new Form(); string s = \"a\".Slug(); }\n",
            ),
        ],
    );
    expect(
        &resolved,
        &[
            (
                "Main.cs",
                "Extra/Clock.cs Form.Designer.cs Form.cs Util/Audit.cs Util/Ext.cs",
            ),
            ("Form.cs", "Form.Designer.cs"),
            ("Form.Designer.cs", ""),
        ],
    );
}

#[test]
fn php_use_statements_namespaces_and_requires() {
    let resolved = resolve(&[
        (
            "app/Models/User.php",
            "<?php\nnamespace App\\Models;\nclass User {}\n",
        ),
        (
            "app/Models/Post.php",
            "<?php\nnamespace App\\Models;\nfinal class Post { public function author() { return User::class; } }\n",
        ),
        (
            "app/Support/Loggable.php",
            "<?php\nnamespace App\\Support;\ntrait Loggable {}\n",
        ),
        (
            "app/Support/helpers.php",
            "<?php\nnamespace App\\Support;\nif (!function_exists('slug')) {\n    function slug($s) { return $s; }\n}\n",
        ),
        (
            "app/Http/Controller.php",
            "<?php\nnamespace App\\Http;\n\nuse App\\Models\\{User, Post as Article};\nuse function App\\Support\\slug;\n\
             class Controller\n{\n    use \\App\\Support\\Loggable;\n    // new Post in a comment\n    public function show() { return slug('App\\Models\\Post'); }\n}\n",
        ),
        (
            "app/Http/Qualified.php",
            "<?php\nnamespace App\\Http;\nuse App\\Models;\n$a = new Models\\user();\n$b = new Post();\n",
        ),
        ("public/index.php", "<html>User</html>\n<?php\nrequire_once __DIR__ . '/../bootstrap.php';\n\
             include dirname(__DIR__) . '/config/app.php';\nrequire 'routes.php'; // require 'bootstrap.php'\n?>\n<b>Post</b>\n"),
        ("public/routes.php", "<?php\nreturn [];\n"),
        ("bootstrap.php", "<?php\n$x = 1;\n"),
        ("config/app.php", "<?php\nreturn ['model' => \\App\\Models\\User::class];\n"),
    ]);
    expect(
        &resolved,
        &[
            (
                "app/Http/Controller.php",
                "app/Models/Post.php app/Models/User.php app/Support/Loggable.php app/Support/helpers.php",
            ),
            // `Post` without a use statement means App\Http\Post.
            ("app/Http/Qualified.php", "app/Models/User.php"),
            ("app/Models/Post.php", "app/Models/User.php"),
            (
                "public/index.php",
                "bootstrap.php config/app.php public/routes.php",
            ),
            ("config/app.php", "app/Models/User.php"),
        ],
    );
}

#[test]
fn kotlin_packages_imports_and_java_interop() {
    let resolved = resolve(&[
        (
            "core/Models.kt",
            "package com.x.core\n\ndata class User(val name: String)\nclass Order\nfun String.shout() = uppercase()\n",
        ),
        (
            "core/Format.kt",
            "package com.x.core\n\nfun format(value: Int): String = \"$value\"\nval DEFAULT_NAME = \"x\"\n",
        ),
        (
            "core/Other.java",
            "package com.x.core;\npublic class Other {}\n",
        ),
        (
            "app/Imports.kt",
            "package com.x.app\nimport com.x.core.User\nimport com.x.core.format as render\nfun a(u: User) = render(1)\n",
        ),
        (
            "app/Wildcard.kt",
            "package com.x.app\nimport com.x.core.*\nfun b() = \"hi\".shout()\n",
        ),
        (
            "core/Same.kt",
            "package com.x.core\nfun c() { val x = Other(); println(\"name: ${DEFAULT_NAME}\") }\n",
        ),
        ("app/Full.kt", "package com.x.app\nval o = com.x.core.Order()\n"),
        (
            "app/Use.java",
            "package com.x.app;\nimport com.x.core.User;\nclass Use {}\n",
        ),
        (
            "app/None.kt",
            "package com.x.app\n// User\nfun d() = \"Order\"\n",
        ),
        (
            "core/Member.kt",
            "package com.x.core\nclass Member { fun format(x: Int) = x }\n",
        ),
        (
            "core/build.gradle.kts",
            "val DEFAULT_NAME = \"script\"\n",
        ),
    ]);
    expect(
        &resolved,
        &[
            ("app/Imports.kt", "core/Format.kt core/Models.kt"),
            ("app/Wildcard.kt", "core/Models.kt"),
            ("core/Same.kt", "core/Format.kt core/Other.java"),
            ("app/Full.kt", "core/Models.kt"),
            ("app/Use.java", "core/Models.kt"),
            ("app/None.kt", ""),
            // Declaring a method is not calling the function of that name.
            ("core/Member.kt", ""),
        ],
    );
}

#[test]
fn swift_modules_and_extensions() {
    let resolved = resolve(&[
        (
            "Sources/Core/User.swift",
            "import Foundation\npublic struct User { let name: String\n  func hello() { greet() } }\n",
        ),
        (
            "Sources/Core/User+Greet.swift",
            "extension User {\n    func greet() {}\n}\n",
        ),
        (
            "Sources/Core/String+Slug.swift",
            "extension String {\n    var slugified: String { self }\n}\n",
        ),
        (
            "Sources/App/main.swift",
            "import Core\nlet u = User(name: \"A b\".slugified)\n",
        ),
        ("Sources/App/NoImport.swift", "let v: User? = nil\n"),
        (
            "Tests/CoreTests/UserTests.swift",
            "@testable import Core\nfinal class UserTests { func testIt() { _ = User(name: \"\") } }\n",
        ),
        (
            "Package.swift",
            "let package = Package(name: \"Demo\")\n",
        ),
    ]);
    expect(
        &resolved,
        &[
            ("Sources/Core/User.swift", "Sources/Core/User+Greet.swift"),
            ("Sources/Core/User+Greet.swift", "Sources/Core/User.swift"),
            (
                "Sources/App/main.swift",
                "Sources/Core/String+Slug.swift Sources/Core/User+Greet.swift Sources/Core/User.swift",
            ),
            ("Sources/App/NoImport.swift", ""),
            (
                "Tests/CoreTests/UserTests.swift",
                "Sources/Core/User+Greet.swift Sources/Core/User.swift",
            ),
        ],
    );
}

#[test]
fn ruby_requires_and_autoloaded_constants() {
    let resolved = resolve(&[
        (
            "app/models/user.rb",
            "class User < ApplicationRecord\n  def admin?\n    false\n  end\nend\n",
        ),
        (
            "app/models/application_record.rb",
            "class ApplicationRecord < ActiveRecord::Base\n  self.abstract_class = true\nend\n",
        ),
        (
            "app/controllers/users_controller.rb",
            "class UsersController\n  def show\n    # Billing::Invoice\n    @user = User.find(\"Billing\")\n  end\nend\n",
        ),
        (
            "app/models/billing/invoice.rb",
            "module Billing\n  class Invoice\n    STATES = %w[User].freeze\n  end\nend\n",
        ),
        (
            "app/services/charge.rb",
            "module Billing\n  class Charge\n    def call = Invoice::STATES\n  end\nend\n",
        ),
        (
            "lib/gem.rb",
            "require_relative 'gem/client'\nrequire \"json\"\nrequire 'gem/version'\n",
        ),
        (
            "lib/gem/client.rb",
            "module Gem2\n  class Client\n  end\nend\n",
        ),
        (
            "lib/gem/version.rb",
            "module Gem2\n  VERSION = '1'\nend\n",
        ),
        (
            "spec/client_spec.rb",
            "require 'spec_helper'\nRSpec.describe Gem2::Client do\n  it(Gem2::VERSION) {}\nend\n",
        ),
        ("spec/spec_helper.rb", "require 'gem'\n"),
        (
            "lib/core_ext/string.rb",
            "class String\n  def shout\n    upcase\n  end\nend\n",
        ),
    ]);
    expect(
        &resolved,
        &[
            ("app/models/user.rb", "app/models/application_record.rb"),
            ("app/controllers/users_controller.rb", "app/models/user.rb"),
            ("app/services/charge.rb", "app/models/billing/invoice.rb"),
            ("app/models/billing/invoice.rb", ""),
            ("lib/gem.rb", "lib/gem/client.rb lib/gem/version.rb"),
            (
                "spec/client_spec.rb",
                "lib/gem/client.rb lib/gem/version.rb spec/spec_helper.rb",
            ),
            ("spec/spec_helper.rb", "lib/gem.rb"),
            ("lib/core_ext/string.rb", ""),
        ],
    );
}

#[test]
fn dependents_of_some_files_stay_unknown() {
    let file = |path: &str, content: &str| FileSnapshot {
        path: path.to_string(),
        language: crate::util::ext(path).trim_start_matches('.').to_string(),
        content: content.to_string(),
        ..FileSnapshot::default()
    };
    let conformance = file("A.swift", "extension Array: Shape {}\n");
    assert!(dependents_unknown(&conformance, false));
    assert!(!dependents_unknown(&conformance, true));
    assert!(dependents_unknown(
        &file("a.rb", "class String\n  def x\n  end\nend\n"),
        false
    ));
    assert!(dependents_unknown(&file("a.sql", ""), true));
    for resolved in ["A.cs", "a.php", "a.kt", "a.swift", "a.rb", "a.go"] {
        assert!(
            !dependents_unknown(&file(resolved, ""), false),
            "{resolved}"
        );
    }
}

#[test]
fn lexing_blanks_comments_and_text_but_keeps_embedded_code() {
    use super::lex::{code_only, Dialect};
    let cases = [
        (
            Dialect::CSharp,
            "a(@\"x\"\"y\", $\"{{n}} {Used}\", '\\'', \"\"\"\n raw \"\"\") // c",
            "a(@\"    \", $\"       Used \", '  ', \"\"\"\n     \"\"\")     ",
        ),
        (
            Dialect::Kotlin,
            "/* a /* b */ c */ \"x $y ${Z(\"w\")}\"",
            "                  \"   y   Z(\" \") \"",
        ),
        (
            Dialect::Swift,
            "#\"a \" \\#(B)\"# + \"\\(C)\"",
            "#\"       B \"# + \"  C \"",
        ),
        (
            Dialect::Php,
            "x<?php echo '?>'; # c ?>y",
            "       echo '  ';        ",
        ),
        (
            Dialect::Ruby,
            "a = <<~SQL + 1\n  User\n  SQL\n%w[User] ?\" x =~ /User/ # User",
            "a = <<~SQL + 1\n      \n  SQL\n%w[    ] ?\" x =~ /    /       ",
        ),
    ];
    for (dialect, source, want) in cases {
        assert_eq!(code_only(source, dialect), want, "{dialect:?}");
    }
    // Deep nesting and unterminated literals must not overflow or panic.
    for dialect in [Dialect::CSharp, Dialect::Kotlin, Dialect::Ruby] {
        let deep = "$\"{\"${\"#{é\\".repeat(20_000);
        assert_eq!(code_only(&deep, dialect).len(), deep.len());
    }
}

// The tests below index real files and need the parsers.

fn expect_indexed(files: &[(&str, &str)], want: &[(&str, &str)]) {
    let root = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let full = root.path().join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    let storage = crate::storage::MemoryStorage::default();
    let indexer = crate::indexer::Indexer::new(root.path(), 2, Box::new(storage));
    indexer.index("").unwrap();
    for (file, deps) in want {
        let entry = indexer
            .get_file_info(file)
            .unwrap_or_else(|| panic!("{file} is not indexed"));
        assert_eq!(
            &entry.resolved_imports.join(" "),
            deps,
            "dependencies of {file}"
        );
    }
}

#[test]
fn python_submodules_and_subdirectory_roots() {
    expect_indexed(
        &[
            ("app/__init__.py", ""),
            ("app/models.py", "class User:\n    pass\n"),
            ("app/svc.py", "from app import (\n    models,  # ORM\n)\n"),
            (
                "app/api.py",
                "from app import models as m, missing\nfrom . import models\n",
            ),
            ("backend/pkg/__init__.py", ""),
            ("backend/pkg/core.py", "X = 1\n"),
            (
                "backend/pkg/use.py",
                "from pkg.core import X\nimport pkg.core\n",
            ),
            ("tests/test_core.py", "from pkg import core\n"),
            ("other/logging/a.py", ""),
            ("other/run.py", "import logging\n"),
        ],
        &[
            ("app/svc.py", "app/__init__.py app/models.py"),
            ("app/api.py", "app/__init__.py app/models.py"),
            ("backend/pkg/use.py", "backend/pkg/core.py"),
            ("tests/test_core.py", "backend/pkg/core.py"),
            ("other/run.py", ""),
        ],
    );
}

#[test]
fn java_across_source_roots() {
    expect_indexed(
        &[
            (
                "core/src/main/java/com/x/User.java",
                "package com.x;\npublic class User {}\n",
            ),
            (
                "web/src/main/java/com/x/web/C.java",
                "package com.x.web;\nimport com.x.User;\nimport java.util.List;\npublic class C {}\n",
            ),
            (
                "web/src/test/java/com/x/web/CTest.java",
                "package com.x.web;\nimport static com.x.web.C.run;\npublic class CTest {}\n",
            ),
            (
                "other/src/main/java/com/x/web/C2.java",
                "package com.x.web;\npublic class C2 {}\n",
            ),
            (
                "other/src/main/java/com/y/Missing2.java",
                "package com.y;\nimport com.y.Nope;\npublic class Missing2 {}\n",
            ),
        ],
        &[
            (
                "web/src/main/java/com/x/web/C.java",
                "core/src/main/java/com/x/User.java",
            ),
            (
                "web/src/test/java/com/x/web/CTest.java",
                "web/src/main/java/com/x/web/C.java",
            ),
            ("other/src/main/java/com/y/Missing2.java", ""),
        ],
    );
}

#[test]
fn tsconfig_extends_and_nearest() {
    expect_indexed(
        &[
            ("tsconfig.json", "{\"extends\":\"./tsconfig.base\"}"),
            (
                "tsconfig.base.json",
                "{\"compilerOptions\":{\"baseUrl\":\".\",\"paths\":{\"@lib/*\":[\"libs/*\"]}}}",
            ),
            ("libs/util.ts", "export const u=1\n"),
            ("src/main.ts", "import {u} from '@lib/util'\n"),
            (
                "packages/web/tsconfig.json",
                "{\"compilerOptions\":{\"paths\":{\"#/*\":[\"./src/*\"]}}}",
            ),
            ("packages/web/src/h.ts", "export const h=1\n"),
            (
                "packages/web/src/i.ts",
                "import {h} from '#/h'\nimport {u} from '@lib/util'\n",
            ),
        ],
        &[
            ("src/main.ts", "libs/util.ts"),
            (
                "packages/web/src/i.ts",
                "libs/util.ts packages/web/src/h.ts",
            ),
        ],
    );
}

#[test]
fn c_includes_name_files_only() {
    expect_indexed(
        &[
            (
                "main.cpp",
                "#include <string>\n#include <memory>\n#include \"string/pool.hpp\"\n#include <lib/a.h>\n",
            ),
            ("string/pool.hpp", "int a;\n"),
            ("memory/arena.cpp", "int b;\n"),
            ("include/lib/a.h", "int c;\n"),
            ("string/unrelated.cc", "int d;\n"),
        ],
        &[("main.cpp", "include/lib/a.h string/pool.hpp")],
    );
}

#[test]
fn rust_modules() {
    expect_indexed(
        &[
            ("Cargo.toml", "[package]\nname='x'\n"),
            ("src/lib.rs", "mod net;\npub mod types;\n"),
            (
                "src/net.rs",
                "mod tcp;\nuse crate::{\n    types::Config, // one\n    types::Other,\n};\n#[cfg(test)]\nmod tests {\n    use super::*;\n}\n",
            ),
            (
                "src/net/tcp.rs",
                "use super::helper;\nuse crate::{types::{Config, Other}, more::{self, Thing}};\n",
            ),
            ("src/types.rs", "pub struct Config;\npub struct Other;\n"),
            ("src/more.rs", "pub struct Thing;\n"),
        ],
        &[
            ("src/net.rs", "src/net/tcp.rs src/types.rs"),
            ("src/net/tcp.rs", "src/more.rs src/net.rs src/types.rs"),
        ],
    );
}

#[test]
fn rust_crates_without_src_and_paths_written_in_full() {
    expect_indexed(
        &[
            (
                "Cargo.toml",
                "[package]\nname='tool'\n[dependencies]\nhelper = { path = \"helper\" }\n",
            ),
            (
                "app/main.rs",
                "mod flags;\nmod messages;\nfn main() { flags::run(); helper::text::trim(); }\n",
            ),
            (
                "app/flags/mod.rs",
                "pub mod defs;\nuse crate::flags::defs::Flag;\npub struct Mode;\n\
                 pub fn run() { let _ = Vec::<u8>::new(); std::fs::read(\"x\"); }\n",
            ),
            (
                "app/flags/defs.rs",
                "use crate::Root;\npub struct Flag;\nfn f() -> crate::messages::Text { super::Mode }\n\
                 #[cfg(test)]\nmod tests { fn t() { super::helper(); } }\n",
            ),
            ("app/messages.rs", "pub struct Text;\n"),
            ("helper/Cargo.toml", "[package]\nname='helper'\n"),
            ("helper/src/lib.rs", "pub mod text;\n"),
            ("helper/src/text.rs", "pub fn trim() {}\n"),
        ],
        &[
            (
                "app/main.rs",
                "app/flags/mod.rs app/messages.rs helper/src/text.rs",
            ),
            ("app/flags/mod.rs", "app/flags/defs.rs"),
            (
                "app/flags/defs.rs",
                "app/flags/mod.rs app/main.rs app/messages.rs",
            ),
        ],
    );
}

#[test]
fn requiring_a_directory_above_reaches_the_root_index() {
    expect_indexed(
        &[
            ("index.js", "module.exports = require('./lib/app');\n"),
            ("lib/app.js", "exports.listen = function () {};\n"),
            (
                "examples/hello/index.js",
                "var app = require('../../')();\n",
            ),
            ("test/app.js", "var app = require('..');\n"),
        ],
        &[
            ("examples/hello/index.js", "index.js"),
            ("test/app.js", "index.js"),
        ],
    );
}

#[test]
fn go_imports_link_the_files_whose_declarations_are_used() {
    let files: &[(&str, &str)] = &[
        ("go.mod", "module ex.com/m\n"),
        ("shop/cart.go", "package shop\n\ntype Cart struct {\n\tItems []Item\n}\n\nfunc New() *Cart { return nil }\n"),
        ("shop/item.go", "package shop\n\ntype Item struct{ Price int }\n"),
        // Methods of types declared elsewhere.
        ("shop/total.go", "package shop\n\nfunc (c *Cart) Total() int { return 0 }\n"),
        // Code that runs on import.
        ("shop/register.go", "package shop\n\nfunc init() {}\n"),
        ("shop/unused.go", "package shop\n\nfunc Unused() {}\n\ntype other struct{ Price int }\n"),
        (
            "call.go",
            "package main\n\nimport \"ex.com/m/shop\"\n\nfunc f() int { return shop.New().Total() }\n",
        ),
        (
            "alias.go",
            "package main\n\nimport (\n\t// A comment.\n\tstore \"ex.com/m/shop\"\n\t\"strings\"\n)\n\nvar v store.Item\nvar w = strings.Unused()\n",
        ),
        // Where the uses cannot be told, the whole package.
        ("blank.go", "package main\n\nimport _ \"ex.com/m/shop\"\n"),
        ("dot.go", "package main\n\nimport . \"ex.com/m/shop\"\n\nvar x Item\n"),
        (
            "gone.go",
            "package main\n\nimport \"ex.com/m/shop\"\n\nvar y = shop.Removed()\n",
        ),
        // Windows line endings.
        (
            "crlf.go",
            "package main\r\n\r\n// shop.Unused\r\nimport \"ex.com/m/shop\"\r\n\r\nvar z shop.Cart\r\n",
        ),
        // Within a package, a method only one file declares is that file's.
        (
            "shop/print.go",
            "package shop\n\nfunc print(c *Cart) { _ = c.Total(); _ = c.Price }\n",
        ),
    ];
    let whole =
        "shop/cart.go shop/item.go shop/print.go shop/register.go shop/total.go shop/unused.go";
    expect_indexed(
        files,
        &[
            ("call.go", "shop/cart.go shop/register.go shop/total.go"),
            ("alias.go", "shop/item.go shop/register.go"),
            ("blank.go", whole),
            ("dot.go", whole),
            // The init file is used whatever the name was.
            ("gone.go", "shop/register.go"),
            ("crlf.go", "shop/cart.go shop/register.go"),
            ("shop/print.go", "shop/cart.go shop/total.go"),
        ],
    );
}

#[test]
fn go_modules_in_a_monorepo() {
    expect_indexed(
        &[
            ("go.mod", "module example.com/app\n"),
            ("tools/go.mod", "module example.com/app/tools\n"),
            (
                "main.go",
                "package main\n\nimport \"example.com/app/tools/gen\"\n",
            ),
            ("tools/gen/gen.go", "package gen\n"),
        ],
        &[("main.go", "tools/gen/gen.go")],
    );
}

#[test]
fn dependency_notes_name_unresolved_languages() {
    assert!(dependency_note("schema.sql").contains("SQL imports are not resolved"));
    assert!(dependency_note("api.graphql").contains("GraphQL"));
    for resolved in ["A.cs", "a.php", "a.swift", "a.go", "notes.txt"] {
        assert_eq!(dependency_note(resolved), "", "{resolved}");
    }
}

#[test]
fn npm_workspace_packages_by_name() {
    expect_indexed(
        &[
            (
                "package.json",
                r#"{"workspaces":{"packages":["packages/*","!packages/ignored"]}}"#,
            ),
            (
                "packages/main/package.json",
                r#"{"name":"@a/main","main":"./lib/entry.js"}"#,
            ),
            ("packages/main/lib/entry.js", "module.exports = 1\n"),
            ("packages/main/lib/other.js", "module.exports = 2\n"),
            (
                "packages/built/package.json",
                r#"{"name":"@a/dist","types":"dist/index.d.ts","main":"dist/index.js"}"#,
            ),
            ("packages/built/src/index.ts", "export const d = 1\n"),
            (
                "packages/map/package.json",
                r#"{"name":"@a/map","exports":{
                    ".":{"import":"./dist/esm/main.js","require":"./dist/cjs/main.js"},
                    "./feature":"./src/the-feature.ts",
                    "./utils/*":{"types":"./dist/types/utils/*.d.ts"}}}"#,
            ),
            ("packages/map/src/main.ts", "export const m = 1\n"),
            ("packages/map/src/the-feature.ts", "export const f = 1\n"),
            ("packages/map/src/utils/date.ts", "export const u = 1\n"),
            ("packages/bare/package.json", r#"{"name":"bare"}"#),
            ("packages/bare/src/index.tsx", "export const b = 1\n"),
            ("packages/bare/src/deep/thing.ts", "export const t = 1\n"),
            ("packages/ignored/package.json", r#"{"name":"ignored"}"#),
            ("packages/ignored/index.ts", "export const i = 1\n"),
            (
                "app/main.ts",
                "import a from '@a/main'\nimport {d} from '@a/dist'\nimport {m} from '@a/map'\n",
            ),
            (
                "app/subpaths.ts",
                "import {f} from '@a/map/feature'\nimport {u} from '@a/map/utils/date'\n\
                 import {b} from 'bare'\nimport {t} from 'bare/deep/thing'\n",
            ),
            (
                "app/none.ts",
                "import x from 'ignored'\nimport y from '@a/unknown'\nimport z from 'react'\n\
                 import w from 'bare/missing'\n",
            ),
        ],
        &[
            (
                "app/main.ts",
                "packages/built/src/index.ts packages/main/lib/entry.js packages/map/src/main.ts",
            ),
            (
                "app/subpaths.ts",
                "packages/bare/src/deep/thing.ts packages/bare/src/index.tsx \
                 packages/map/src/the-feature.ts packages/map/src/utils/date.ts",
            ),
            ("app/none.ts", ""),
        ],
    );
}

#[test]
fn pnpm_workspaces_below_the_root() {
    expect_indexed(
        &[
            (
                "web/pnpm-workspace.yaml",
                "packages:\n  - 'libs/**'\n  - apps/*\n",
            ),
            ("web/libs/ui/core/package.json", r#"{"name":"@w/core"}"#),
            ("web/libs/ui/core/index.ts", "export const c = 1\n"),
            ("web/apps/site/page.ts", "import {c} from '@w/core'\n"),
            // Outside that workspace the name means an installed package.
            ("tools/script.ts", "import {c} from '@w/core'\n"),
        ],
        &[
            ("web/apps/site/page.ts", "web/libs/ui/core/index.ts"),
            ("tools/script.ts", ""),
        ],
    );
}

#[test]
fn rust_workspace_crates_by_name() {
    expect_indexed(
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/*\"]\n[workspace.dependencies]\n\
                 shared = { path = \"crates/shared\", package = \"the-shared\" }\n",
            ),
            (
                "crates/core/Cargo.toml",
                "[package]\nname = \"core\"\n[lib]\nname = \"engine\"\npath = \"lib/root.rs\"\n",
            ),
            ("crates/core/lib/root.rs", "pub mod run;\npub struct Top;\n"),
            ("crates/core/lib/run.rs", "pub fn go() {}\n"),
            (
                "crates/shared/Cargo.toml",
                "[package]\nname = \"the-shared\"\n",
            ),
            ("crates/shared/src/lib.rs", "pub mod text;\n"),
            ("crates/shared/src/text.rs", "pub fn trim() {}\n"),
            (
                "crates/app-cli/Cargo.toml",
                "[package]\nname = \"app-cli\"\n[dependencies]\nshared.workspace = true\n\
                 core = { path = \"../core\" }\n[dev-dependencies]\nrenamed = { package = \"core\", path = \"../core\" }\n",
            ),
            ("crates/app-cli/src/lib.rs", "pub fn start() {}\n"),
            (
                "crates/app-cli/src/main.rs",
                "use app_cli::start;\nuse engine::run::go;\nfn main() {}\n",
            ),
            (
                "crates/app-cli/src/bin/tool.rs",
                "use shared::text::{self, trim};\nfn main() {}\n",
            ),
            ("crates/app-cli/examples/demo.rs", "use app_cli::*;\n"),
            ("crates/app-cli/benches/bench.rs", "use ::engine::Top;\n"),
            ("crates/app-cli/tests/it.rs", "use renamed::run;\n"),
            // Not a dependency: `core` here is the language's own.
            (
                "crates/shared/src/fmt.rs",
                "use core::fmt;\nuse engine::run;\nuse the_shared::text;\n",
            ),
        ],
        &[
            (
                "crates/app-cli/src/main.rs",
                "crates/app-cli/src/lib.rs crates/core/lib/run.rs",
            ),
            ("crates/app-cli/src/bin/tool.rs", "crates/shared/src/text.rs"),
            ("crates/app-cli/examples/demo.rs", "crates/app-cli/src/lib.rs"),
            ("crates/app-cli/benches/bench.rs", "crates/core/lib/root.rs"),
            ("crates/app-cli/tests/it.rs", "crates/core/lib/run.rs"),
            ("crates/shared/src/fmt.rs", "crates/shared/src/text.rs"),
        ],
    );
}

#[test]
fn java_and_kotlin_uses_without_a_single_import() {
    expect_indexed(
        &[
            (
                "src/main/java/a/Repo.java",
                "package a;\npublic interface Repo {}\n",
            ),
            (
                "src/main/java/a/Unused.java",
                "package a;\npublic class Unused {}\n",
            ),
            (
                "src/main/java/a/Clock.java",
                "package a;\npublic class Clock {}\n",
            ),
            (
                "src/main/java/b/Repo.java",
                "package b;\npublic class Repo {}\n",
            ),
            (
                "src/main/java/b/Builder.java",
                "package b;\npublic class Builder {}\n",
            ),
            (
                "src/main/java/b/Own.java",
                "package b;\nimport a.*;\n// Unused\npublic class Own { Repo r; Clock c; String s = \"Unused\"; }\n",
            ),
            (
                "src/main/java/b/Explicit.java",
                "package b;\nimport java.time.Clock;\nimport a.*;\npublic class Explicit { Clock c; }\n",
            ),
            (
                "src/main/java/b/Nested.java",
                "package b;\npublic class Nested { static class Builder {} Builder b; Object o = x.Repo; }\n",
            ),
            (
                "src/test/java/b/Fake.java",
                "package b;\npublic class Fake { Repo r; }\n",
            ),
            (
                "src/main/java/b/NotATest.java",
                "package b;\npublic class NotATest {}\n",
            ),
            (
                "src/main/java/b/UsesFake.java",
                "package b;\npublic class UsesFake { Fake f; }\n",
            ),
            (
                "src/main/kotlin/k/Helpers.kt",
                "package k\nfun help() = 1\nclass Box\n",
            ),
            (
                "src/main/kotlin/c/Wild.kt",
                "package c\nimport k.*\nfun w() = help().also { Box() }\n",
            ),
            (
                "src/main/kotlin/c/Alias.kt",
                "package c\nimport k.Box as Crate\nimport a.*\nfun z(b: Crate, r: Repo) = 1\n",
            ),
        ],
        &[
            // The package's own Repo wins over the wildcard import's.
            (
                "src/main/java/b/Own.java",
                "src/main/java/a/Clock.java src/main/java/b/Repo.java",
            ),
            ("src/main/java/b/Explicit.java", ""),
            ("src/main/java/b/Nested.java", ""),
            ("src/test/java/b/Fake.java", "src/main/java/b/Repo.java"),
            ("src/main/java/b/UsesFake.java", ""),
            ("src/main/kotlin/c/Wild.kt", "src/main/kotlin/k/Helpers.kt"),
            (
                "src/main/kotlin/c/Alias.kt",
                "src/main/java/a/Repo.java src/main/kotlin/k/Helpers.kt",
            ),
        ],
    );
}

#[test]
fn go_files_of_one_package_use_each_other() {
    expect_indexed(
        &[
            ("go.mod", "module ex.com/m\n"),
            (
                "store/item.go",
                "package store\n\ntype Item struct{ ID string }\n\nfunc (i Item) Valid() bool { return i.ID != \"\" }\n",
            ),
            (
                "store/sql.go",
                "package store\n\n// limit and helper are only mentioned here\nfunc Insert(i Item) string { return i.ID + \"limit\" }\n",
            ),
            (
                "store/config.go",
                "package store\n\nconst (\n\tlimit = 10\n\tother, third = 1, 2\n)\n\nvar db *int\n\nfunc helper() {}\n",
            ),
            (
                "store/use.go",
                "package store\n\nfunc use() int {\n\thelper()\n\treturn limit\n}\n",
            ),
            (
                "store/shadow.go",
                "package store\n\ntype row struct {\n\tlimit int\n\thelper string\n}\n\nfunc (r row) get(db int) (third int) {\n\tlimit := db\n\tfor other := range limit {\n\t\tthird = other\n\t}\n\treturn r.helper + third\n}\n",
            ),
            (
                "store/keys.go",
                "package store\n\nvar table = map[int]string{limit: \"a\"}\n\nfunc make2() any { return struct{ helper int }{helper: 1} }\n",
            ),
            (
                "store/generic.go",
                "package store\n\ntype List[Item any] []Item\n\nfunc first[limit any](v []limit) limit { return v[0] }\n",
            ),
            (
                "store/stack.go",
                "package store\n\ntype Stack[T any] struct{ items []T }\n\nfunc (s *Stack[limit]) Push(v limit) { s.items = append(s.items, v) }\n",
            ),
            (
                "store/item_test.go",
                "package store\n\nfunc fixture() Item { return Item{} }\n",
            ),
            (
                "store/more_test.go",
                "package store\n\nfunc again() Item { return fixture() }\n",
            ),
            (
                "store/outside.go",
                "package store\n\nfunc leak() { fixture() }\n",
            ),
            (
                "store/external_test.go",
                "package store_test\n\nfunc other() { helper() }\n",
            ),
            ("other/a.go", "package other\n\nfunc b() { helper() }\n"),
        ],
        &[
            ("store/item.go", ""),
            ("store/sql.go", "store/item.go"),
            ("store/use.go", "store/config.go"),
            ("store/shadow.go", ""),
            ("store/keys.go", "store/config.go"),
            ("store/generic.go", ""),
            ("store/stack.go", ""),
            ("store/item_test.go", "store/item.go"),
            ("store/more_test.go", "store/item.go store/item_test.go"),
            ("store/outside.go", ""),
            ("store/external_test.go", ""),
            ("other/a.go", ""),
        ],
    );
}

#[test]
fn c_uses_of_what_a_header_declares() {
    expect_indexed(
        &[
            (
                "include/list.h",
                "int push(int v);\nextern int total;\n// gone\n#define LIMIT 10\n",
            ),
            (
                "src/list.c",
                "#include \"list.h\"\nint total = 0;\nstatic int hidden(void) { return 1; }\nint push(int v) { return v + hidden(); }\nint gone(void) { return 0; }\n",
            ),
            ("include/app.h", "#include \"list.h\"\nint run(void);\n"),
            (
                "src/app.c",
                "#include \"app.h\"\nint run(void) { return push(1); }\n",
            ),
            (
                "src/count.c",
                "#include <list.h>\nint main(void) { return total; }\n",
            ),
            // Its own `push`, a member, a comment, and no include.
            (
                "src/own.c",
                "#include \"list.h\"\nstatic int push(int v) { return v; }\nint f(void) { return push(1); }\n",
            ),
            (
                "src/member.c",
                "#include \"list.h\"\nint g(struct q *s) { return s->push(1) + s.total; /* push(2) */ }\n",
            ),
            ("src/none.c", "int push(int);\nint h(void) { return push(1); }\n"),
            (
                "tests/mock.c",
                "#include \"list.h\"\nint push(int v) { return 0; }\n",
            ),
            (
                "tests/test_list.c",
                "#include \"list.h\"\nint t(void) { return push(1); }\n",
            ),
            (
                "shape.hpp",
                "namespace geo {\nclass Shape {\npublic:\n  Shape();\n  double area() const;\n};\n}\n",
            ),
            (
                "shape.cpp",
                "#include \"shape.hpp\"\nnamespace geo {\nShape::Shape() {}\ndouble Shape::area() const { return 1; }\n}\n",
            ),
            ("log.hpp", "namespace util { void log(); void trace(); }\n"),
            (
                "log.cpp",
                "#include \"log.hpp\"\nvoid util::log() {}\n",
            ),
            (
                "trace.cpp",
                "#include \"log.hpp\"\nvoid util::trace() {}\n",
            ),
            (
                "report.cpp",
                "#include \"log.hpp\"\nvoid report() { util::log(); }\n",
            ),
            (
                "draw.cpp",
                "#include \"shape.hpp\"\nvoid draw(geo::Shape& s) { s.area(); }\n",
            ),
            (
                "factory.cpp",
                "#include \"shape.hpp\"\ndouble total(const std::vector<int>& v) { auto s = make(); return s->area(); }\n",
            ),
        ],
        &[
            ("src/list.c", "include/list.h"),
            ("src/app.c", "include/app.h src/list.c"),
            ("src/count.c", "include/list.h src/list.c"),
            ("src/own.c", "include/list.h"),
            ("src/member.c", "include/list.h"),
            ("src/none.c", ""),
            ("tests/test_list.c", "include/list.h src/list.c"),
            ("report.cpp", "log.cpp log.hpp"),
            ("draw.cpp", "shape.cpp shape.hpp"),
            ("factory.cpp", "shape.cpp shape.hpp"),
        ],
    );
}

#[test]
fn c_names_defined_twice_follow_the_header() {
    expect_indexed(
        &[
            ("a/util.h", "void init(void);\n"),
            ("a/util.c", "#include \"util.h\"\nvoid init(void) {}\n"),
            (
                "a/main.c",
                "#include \"util.h\"\nint main(void) { init(); }\n",
            ),
            ("b/util.h", "void init(void);\n"),
            ("b/util.c", "#include \"util.h\"\nvoid init(void) {}\n"),
            (
                "b/main.c",
                "#include \"util.h\"\nint main(void) { init(); }\n",
            ),
        ],
        &[
            ("a/main.c", "a/util.c a/util.h"),
            ("b/main.c", "b/util.c b/util.h"),
        ],
    );
}

#[test]
fn python_src_layout_inside_a_subproject() {
    expect_indexed(
        &[
            ("services/api/src/mypkg/__init__.py", ""),
            ("services/api/tests/test_a.py", "import mypkg\n"),
        ],
        &[(
            "services/api/tests/test_a.py",
            "services/api/src/mypkg/__init__.py",
        )],
    );
}
