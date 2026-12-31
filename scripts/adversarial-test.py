#!/usr/bin/env python3
"""Opens repositories built to break or exploit the indexer.

    python3 scripts/adversarial-test.py target/release/repoquiver

Checks that every call is answered without a crash, hang or runaway memory,
that nothing a repository configures is run, and that planted secrets never
come back in a reply. Needs only Python and git.
"""

import importlib.util
import os
import subprocess
import sys
import tempfile
from pathlib import Path

_spec = importlib.util.spec_from_file_location(
    "smoke", Path(__file__).with_name("smoke-test.py"))
smoke = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(smoke)
fail, git, write, Server = smoke.fail, smoke.git, smoke.write, smoke.Server

# Far above what these repositories need, far below what exhausts a machine.
MEMORY_LIMIT_MB = 2048
DEEP = 60_000
SECRET = "Pl4nted-S3cret-Value"


def nest(opening, closing, count=DEEP, core="1"):
    return opening * count + core + closing * count


def wrapped(text, width=200):
    """Short lines, so that the file is not set aside as minified."""
    return "\n".join(text[i:i + width] for i in range(0, len(text), width)) + "\n"


def deep_syntax():
    return {
        "parens.py": "x = " + wrapped(nest("(", ")")),
        "chain.py": "x = a" + ".b" * DEEP + "\n",
        "blocks.py": "".join(" " * i + "if 1:\n" for i in range(2000)) + " " * 2000 + "pass\n",
        "objects.js": wrapped("x = " + nest("{a:", "}")),
        "arrows.js": wrapped("f = " + "x => " * 20000 + "x;"),
        "generics.ts": wrapped("type T = " + nest("A<", ">", 20000, "number") + ";"),
        "parens.go": "package a\nvar x = " + wrapped(nest("(", ")")),
        "Parens.java": wrapped("class Parens { int x = " + nest("(", ")") + "; }"),
        "mods.rs": wrapped(nest("mod a { ", " }", 10000, "")),
        "parens.c": wrapped("int x = " + nest("(", ")") + ";"),
        "ifdefs.c": "#if A\n" * 20000 + "#endif\n" * 20000,
        "macros.c": "".join(f"#define M{i} M{i + 1} M{i + 1}\n" for i in range(3000)) + "M0\n",
        "templates.cpp": wrapped("A<" * 20000 + "int" + ">" * 20000 + " x;"),
        "nest.cs": wrapped("class A { int x = " + nest("(", ")") + "; }"),
        "nest.php": "<?php $x = " + wrapped(nest("[", "]") + ";"),
        "nest.rb": "x = " + nest("[", "]", 400) + "\n",
        "nest.swift": wrapped("let x = " + nest("[", "]")),
        "nest.kt": wrapped("val x = " + nest("(", ")")),
        "nest.sql": wrapped("SELECT " + nest("(SELECT ", ")", 20000) + ";"),
        "a.vue": "<template></template>\n<script>\nx = " + wrapped(nest("(", ")")) + "</script>\n",
        "unclosed.py": "def f(:\n" * 10000,
        "unclosed.js": wrapped("function (({[ " * 10000),
        "unclosed.java": wrapped("class A { void f( { " * 10000),
        "unclosed.go": wrapped("func f( {[" * 10000),
        "quotes.py": '"""' * 20001,
        "comments.c": wrapped("/*" * DEEP),
    }


def odd_manifests():
    deep_json = '{"a":' * DEEP + "1" + "}" * DEEP
    return {
        "package.json": deep_json,
        "tsconfig.json": '{"extends":"./tsconfig.b.json","compilerOptions":{"paths":{"*":["*"]}}}',
        "tsconfig.b.json": '{"extends":"./tsconfig.json"}',
        "go.mod": "module " + "a/" * 10000 + "\n" + "require (\n" * 10000,
        "Cargo.toml": "[workspace]\nmembers = [" + ",".join(['"**/*"'] * 1000) + "]\n",
        "pyproject.toml": "[" * DEEP,
        "pom.xml": "<a>" * DEEP,
        "composer.json": deep_json,
        "a.csproj": "<Project>" * DEEP,
        "pkg/package.json": '{"name":"a","workspaces":["../**","**/**/**/**"]}',
        "src/a.ts": "import x from 'a/b';\nimport y from '../../../..';\nexport * from './a';\n",
        "src/b.py": "from .......... import x\nfrom . import b\n",
    }


def odd_names():
    names = ["-rf.py", "--help.js", "a b.py", "quo'te.py", "semi;colon.py",
             "dollar$(id).py", "back`tick`.py", "uni_\u00e9\u4e16\U0001F389.py",
             "[brackets].py", "a" * 120 + ".py", "d/" * 40 + "deep.py", "%s%n.py"]
    if os.name == "posix":
        names += ['dq"uote.py', "star*.py", "new\nline.py", "tab\t.py"]
    return {n: "def helper():\n    pass\n\ndef caller():\n    helper()\n" for n in names}


def odd_bytes():
    return {
        "nul.py": b"\0" * 100_000,
        "latin1.py": "def caf\xe9():\n    pass\n".encode("latin-1"),
        "bad.js": b"function f() {}\n\xff\xfe\xfd" * 2000,
        "utf16.py": "def f():\n    pass\n".encode("utf-16"),
        "cr.py": b"def f():\r    pass\r" * 1000,
        "oneline.js": b"var a=1;" * 1_000_000,
        "longname.py": ("def " + "a" * 500_000 + "():\n    pass\n").encode(),
        "manyparams.py": ("def f(" + ",".join(f"a{i}" for i in range(50_000)) + "):\n    pass\n").encode(),
        "manydefs.py": ("def helper():\n    pass\n" * 50_000).encode(),
        "nested.js": ("function outer() {\n" + "  function helper() {}\n" * 20_000 + "}\n").encode(),
        "samename.js": ("x.run();\n" * 30_000 + "class A { run() {} }\n").encode(),
        "empty.py": b"",
    }


def peak_mb(pid):
    """The most memory the process has held, where the system tells."""
    try:
        with open(f"/proc/{pid}/status") as status:
            for line in status:
                if line.startswith("VmHWM"):
                    return int(line.split()[1]) // 1024
    except OSError:
        pass
    return 0


def exercise(server, project, label):
    """Calls the tools that read the project; returns every reply."""
    names = sorted(p.name for p in project.iterdir()
                   if p.is_file() and not p.name.startswith("."))
    target = next((n for n in names if n.endswith((".py", ".js", ".go"))), "main.py")
    calls = [
        ("index_project", {}), ("get_harness_brief", {}), ("get_repo_map", {}),
        ("find_symbol", {"query": "helper"}), ("find_references", {"symbol": "helper"}),
        ("find_references", {"symbol": "run"}), ("search_codebase", {"query": "a b helper"}),
        ("search_codebase", {"query": "(a+)+$", "regex": True}),
        ("get_task_context", {"task": "change helper f a x"}),
        ("analyze_impact", {"file_path": target}),
        ("analyze_impact", {"file_path": target, "symbol": "helper"}),
        ("get_project_graph", {}), ("analyze_code", {"file_path": target}),
        ("review_changes", {}),
    ]
    calls += [(tool, {"file_path": name}) for name in names[:30]
              for tool in ("get_file_context", "detect_patterns")]
    replies = []
    for name, arguments in calls:
        text, _ = server.call(name, arguments)
        if text.startswith("internal error"):
            fail(f"{label}: {name} {arguments}: {text[:300]}")
        replies.append(text)
    used = peak_mb(server.process.pid)
    if used > MEMORY_LIMIT_MB:
        fail(f"{label}: the server held {used} MB")
    return replies


def check_log(home, label):
    log = (home / "server.log").read_bytes().decode(errors="replace")
    for line in log.splitlines():
        if "panic" in line.lower() or "overflowed" in line.lower():
            fail(f"{label}: {line[:300]}")


def open_and_exercise(binary, project, home, label):
    server = Server(binary, project, home)
    replies = exercise(server, project, label)
    server.close()
    check_log(home, label)
    return replies


def hostile_files(binary, root, home):
    for label, build in [("deep syntax", deep_syntax), ("odd manifests", odd_manifests),
                         ("odd names", odd_names), ("odd bytes", odd_bytes)]:
        project = root / label.replace(" ", "-")
        for path, content in build().items():
            target = project / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content if isinstance(content, bytes) else content.encode())
        open_and_exercise(binary, project, home, label)
        print(f"ok: {label}")


def links_and_secrets(binary, root, home):
    """Secret files, and links that lead to them or out of the project."""
    outside = root / "outside"
    write(outside, "other.py", f"key = '{SECRET}-outside'\n")
    project = root / "secrets"
    write(project, "main.py", "def helper():\n    pass\n")
    for name in (".env", "id_rsa", "server.pem", "credentials.json", ".npmrc"):
        write(project, name, f"API_KEY={SECRET}\n")
    git(project, "init", "-q")
    git(project, "add", "-A", "-f")
    git(project, "commit", "-qm", "add")
    for name in (".env", "id_rsa", "server.pem", "credentials.json"):
        write(project, name, f"API_KEY={SECRET}-changed\n")
    if os.name == "posix":
        os.symlink(".env", project / "env.py")
        os.symlink(outside / "other.py", project / "outside.py")
        os.symlink(outside, project / "outdir")
        os.symlink("loop.py", project / "loop.py")
        os.symlink("..", project / "up")
        os.symlink("/dev/zero", project / "zero.py")
        os.symlink("/dev/urandom", project / "random.js")
        os.mkfifo(project / "fifo.py")
        (project / ".repoquiver").mkdir()
        os.symlink(outside / "other.py", project / ".repoquiver" / "index.db")
    server = Server(binary, project, home)
    replies = exercise(server, project, "links and secrets")
    for name in [".env", "id_rsa", "server.pem", "credentials.json", "env.py",
                 "outside.py", "outdir/other.py", "../outside/other.py",
                 str(outside / "other.py")]:
        for tool in ("get_file_context", "detect_patterns", "analyze_code",
                     "get_code_summary", "get_git_blame", "get_file_history",
                     "get_diff", "analyze_impact", "get_related_files"):
            replies.append(server.call(tool, {"file_path": name})[0])
    for tool, arguments in [
        ("search_codebase", {"query": "API_KEY"}),
        ("search_codebase", {"query": "Pl4nted.*", "regex": True}),
        ("get_task_context", {"task": "API_KEY outside"}),
        ("get_diff", {}), ("get_diff", {"commit_hash": "HEAD"}), ("review_changes", {}),
    ]:
        replies.append(server.call(tool, arguments)[0])
    server.close()
    check_log(home, "links and secrets")
    leaked = next((reply for reply in replies if SECRET in reply), None)
    if leaked:
        fail(f"a secret came back in a reply: {leaked[:600]}")
    if os.name == "posix" and SECRET not in (outside / "other.py").read_text():
        fail("the file behind the linked index was overwritten")
    print("ok: secret files and links out of the project stay unread")


def git_traps(binary, root, home):
    """Every way a repository's configuration can name a command for Git."""
    marks = root / "git-marks"
    marks.mkdir()

    def command(name):
        return f"echo ran > '{(marks / name).as_posix()}'"

    def config(name, then="cat"):
        return f"{command(name)}; {then}".replace("\\", "\\\\").replace('"', '\\"')

    project = root / "traps"
    write(project, "a.txt", "one\n")
    write(project, "b.doc", "one\n")
    write(project, "c.bin", "one\n")
    write(project, ".gitattributes",
          "*.txt filter=evil diff=evil\n*.doc diff=command\n*.bin filter=long\n")
    git(project, "init", "-q")
    git(project, "add", "-A")
    git(project, "commit", "-qm", "add")
    hooks = project / "hooks"
    hooks.mkdir()
    for hook in ("post-index-change", "pre-auto-gc", "fsmonitor-watchman"):
        path = hooks / hook
        path.write_bytes(f"#!/bin/sh\n{command('hook')}\n".encode())
        path.chmod(0o755)
    with open(project / ".git" / "config", "a", newline="\n") as file:
        file.write(
            f'[core]\n\tfsmonitor = "{config("fsmonitor", "true")}"\n'
            f'\thooksPath = "{hooks.as_posix()}"\n'
            f'\tpager = "{config("pager")}"\n\tsshCommand = "{config("ssh", "true")}"\n'
            f'[filter "evil"]\n\tclean = "{config("clean")}"\n\tsmudge = "{config("smudge")}"\n'
            f'[filter "long"]\n\tprocess = "{config("process", "false")}"\n'
            f'[diff]\n\texternal = "{config("external", "true")}"\n'
            f'[diff "evil"]\n\ttextconv = "{config("textconv")}"\n'
            f'[diff "command"]\n\tcommand = "{config("driver", "true")}"\n'
            f'[log]\n\tshowSignature = true\n[gpg]\n\tprogram = "{config("gpg", "true")}"\n'
        )
    for name in ("a.txt", "b.doc", "c.bin"):
        write(project, name, "two\n")

    server = Server(binary, project, home)
    for name, arguments in [
        ("get_git_info", {}), ("get_diff", {}), ("get_diff", {"commit_hash": "HEAD"}),
        ("get_commits", {}), ("get_git_blame", {"file_path": "a.txt"}),
        ("get_file_history", {"file_path": "a.txt"}), ("get_changed_files", {}),
        ("review_changes", {}), ("get_code_hotspots", {}), ("get_contributors", {}),
        ("search_commits", {"query": "add"}), ("index_project", {}),
        ("get_harness_brief", {}),
    ]:
        server.call(name, arguments)
    server.close()
    ran = sorted(path.name for path in marks.iterdir())
    if ran:
        fail(f"the repository's configuration ran commands: {ran}")

    # The traps must be live, or the check above proves nothing. Git on Windows
    # runs them too, but which ones differs between its versions.
    if os.name == "posix":
        def plain(*arguments):
            subprocess.run(["git", *arguments], cwd=project, capture_output=True, check=False)

        plain("status")
        # The long-running filter that fails ends every later command early.
        settings = project / ".git" / "config"
        settings.write_text("".join(
            line for line in settings.read_text().splitlines(keepends=True)
            if not line.startswith('[filter "long"]') and "process =" not in line))
        for arguments in (["diff"], ["diff", "--no-ext-diff"], ["add", "a.txt"]):
            plain(*arguments)
        live = {path.name for path in marks.iterdir()}
        missing = {"fsmonitor", "clean", "process", "textconv", "external", "driver", "hook"} - live
        if missing:
            fail(f"these traps did not catch plain git, so they tested nothing: {sorted(missing)}")
    print("ok: nothing the repository's Git configuration names is run")


def budgets(binary, root, home):
    """Limits hold, and replies say what they left out."""
    project = root / "crowd"
    for directory in range(40):
        for number in range(100):
            write(project, f"p{directory:02}/m{number:02}.py",
                  "def helper():\n    pass\n\ndef caller():\n    helper()\n")
    env_before = dict(os.environ)
    try:
        os.environ["REPOQUIVER_MAX_FILES"] = "50"
        server = Server(binary, project, home)
        text, _ = server.call("find_references", {"symbol": "helper"})
        server.close()
    finally:
        os.environ.clear()
        os.environ.update(env_before)
    if "3950 files left out (3950 over max_files" not in text:
        fail(f"the file budget was not reported: {text[-600:]}")
    print("ok: budgets hold and are reported")


def main():
    if len(sys.argv) != 2:
        fail("usage: adversarial-test.py <path to repoquiver binary>")
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp:
        root = Path(temp).resolve()
        for index, check in enumerate((hostile_files, links_and_secrets, git_traps, budgets)):
            home = root / f"home{index}"
            home.mkdir()
            check(binary, root, home)


if __name__ == "__main__":
    main()
