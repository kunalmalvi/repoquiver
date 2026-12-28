#!/usr/bin/env python3
"""End-to-end check of a built repoquiver binary.

    python3 scripts/smoke-test.py target/release/repoquiver

Drives the binary over MCP stdio the way an AI tool does: calls every tool it
offers against a small project, then opens hostile projects and checks that
nothing in them is run and that nothing hangs. Needs only Python and git.
"""

import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

TIMEOUT = 60

FILES = {
    "go.mod": "module example.com/shop\n\ngo 1.22\n",
    "store/store.go": (
        "package store\n\n// Save writes an order.\n"
        "func Save(id string) error { return nil }\n"
    ),
    "api/api.go": (
        'package api\n\nimport "example.com/shop/store"\n\n'
        "// Checkout saves the order.\n"
        "func Checkout(id string) error { return store.Save(id) }\n"
    ),
    "web/cart.ts": "export class Cart {\n  total(): number { return 0; }\n}\n",
    "web/app.ts": "import { Cart } from './cart';\nexport const sum = new Cart().total();\n",
    "tools/report.py": "def build_report(rows):\n    return len(rows)\n",
    "native/src/lib.rs": "pub fn checksum(data: &[u8]) -> u32 { data.len() as u32 }\n",
    "db/schema.sql": "CREATE TABLE orders (\n  id INT PRIMARY KEY\n);\n",
    "api/schema.graphql": "type Order {\n  id: ID!\n}\n",
    "svc/Order.cs": "namespace Shop;\n\npublic record Order(string Id);\n",
}


def fail(message):
    print(f"FAIL: {message}")
    sys.exit(1)


def git(root, *args, env=None):
    return subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@example.com",
         "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false", *args],
        cwd=root, check=True, capture_output=True, text=True, env=env,
    ).stdout.strip()


def write(root, path, content):
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(content.encode())


class Server:
    def __init__(self, binary, project, home):
        env = dict(os.environ)
        # Keep the index key and project history away from the real user's.
        env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home),
                   LOCALAPPDATA=str(home), XDG_CONFIG_HOME=str(home),
                   XDG_DATA_HOME=str(home), HISTORY_DIR=str(home / "history"))
        self.log = open(home / "server.log", "w+b")
        self.process = subprocess.Popen(
            [binary, "--project", str(project), "--watch=false"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log,
            env=env, cwd=project,
        )
        self.replies = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.next_id = 0
        self.request("initialize", {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "smoke-test", "version": "1"},
        })
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _read(self):
        for line in self.process.stdout:
            self.replies.put(line)
        self.replies.put(None)

    def _send(self, message):
        self.process.stdin.write((json.dumps(message) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, params=None):
        self.next_id += 1
        self._send({"jsonrpc": "2.0", "id": self.next_id, "method": method,
                    "params": params or {}})
        while True:
            try:
                line = self.replies.get(timeout=TIMEOUT)
            except queue.Empty:
                self.process.kill()
                fail(f"no reply to {method} {params} within {TIMEOUT}s")
            if line is None:
                self.log.seek(0)
                fail(f"server exited during {method} {params}:\n"
                     f"{self.log.read().decode(errors='replace')[-2000:]}")
            reply = json.loads(line)
            if reply.get("id") == self.next_id:
                if "error" in reply:
                    fail(f"{method} {params}: {reply['error']}")
                return reply["result"]

    def call(self, name, arguments):
        """The text of a tool's reply, and whether the tool reported an error."""
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        text = "".join(part.get("text", "") for part in result.get("content", []))
        return text, bool(result.get("isError"))

    def close(self):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=TIMEOUT)
        except subprocess.TimeoutExpired:
            self.process.kill()
            fail("server did not exit when its input closed")
        self.log.close()


def every_tool(binary, root, home):
    project = root / "shop"
    for path, content in FILES.items():
        write(project, path, content)
    git(project, "init", "-q")
    git(project, "add", "-A")
    git(project, "commit", "-qm", "add shop")
    write(project, "api/api.go", FILES["api/api.go"] + "\n// Cancel does nothing yet.\nfunc Cancel() {}\n")
    git(project, "commit", "-qam", "add cancel")
    commit = git(project, "rev-parse", "HEAD")
    write(project, "tools/report.py", FILES["tools/report.py"] + "\n# draft\n")

    server = Server(binary, project, home)
    offered = {tool["name"] for tool in server.request("tools/list")["tools"]}
    called = set()

    def call(name, arguments, expect=None):
        text, is_error = server.call(name, arguments)
        called.add(name)
        if is_error:
            fail(f"{name} {arguments}: {text[:500]}")
        if expect and expect not in text:
            fail(f"{name} {arguments}: no {expect!r} in: {text[:500]}")
        return text

    call("index_project", {})
    call("find_symbol", {"query": "Checkout"}, "api/api.go")
    call("find_symbol", {"query": "Order"}, "svc/Order.cs")
    call("find_symbol", {"query": "orders"}, "db/schema.sql")
    call("find_symbol", {"query": "Order"}, "api/schema.graphql")
    call("find_references", {"symbol": "Save"}, "api/api.go")
    call("search_codebase", {"query": "build_report"}, "tools/report.py")
    call("semantic_search", {"query": "save order"})
    call("get_file_context", {"file_path": "api/api.go"}, "Checkout")
    call("get_code_summary", {"file_path": "web/cart.ts"}, "Cart")
    call("analyze_code", {"file_path": "native/src/lib.rs"}, "1 function")
    call("detect_patterns", {"file_path": "store/store.go"})
    call("analyze_impact", {"file_path": "store/store.go"}, "api/api.go")
    call("get_related_files", {"file_path": "web/app.ts"}, "web/cart.ts")
    call("get_project_graph", {})
    call("get_repo_map", {}, "Checkout")
    call("get_task_context", {"task": "change how checkout saves orders"}, "api/api.go")
    call("get_harness_brief", {})
    call("detect_monorepo", {})
    call("register_project", {"path": str(project)})
    call("list_projects", {})
    call("search_projects", {"query": "shop"}, "shop")
    call("get_project_info", {"path": str(project)}, "shop")
    call("get_project_activity", {"path": str(project)})
    created = call("create_session", {})
    session = created.splitlines()[0].removeprefix("Created session: ")
    call("add_message", {"session_id": session, "role": "user", "content": "fix checkout"})
    call("get_session", {"session_id": session})
    call("list_sessions", {})
    call("get_conversation_history", {"session_id": session}, "fix checkout")
    call("get_git_info", {})
    call("get_commits", {}, "add cancel")
    call("get_diff", {}, "Cancel")
    call("get_changed_files", {"commit_hash": commit}, "api/api.go")
    call("get_file_history", {"file_path": "api/api.go"}, "add cancel")
    call("get_git_blame", {"file_path": "api/api.go"}, "Checkout")
    call("search_commits", {"query": "cancel"}, "add cancel")
    call("get_contributors", {}, "2 commits")
    call("get_code_hotspots", {}, "api/api.go")
    call("review_changes", {}, "tools/report.py")
    call("sync_after_edit", {"files": ["tools/report.py"], "summary": "draft"})
    call("estimate_tokens", {"text": "func Checkout(id string) error"})
    call("optimize_context", {"text": "// note\nx := 1\n", "max_tokens": 100}, "x := 1")
    call("get_token_stats", {})
    server.close()

    if offered != called:
        fail(f"not called: {sorted(offered - called)}; not offered: {sorted(called - offered)}")
    print(f"ok: all {len(called)} tools")


def hostile_projects(binary, root, home):
    """A project's own Git files must not get a command run."""
    marks = root / "marks"
    marks.mkdir()

    def command(name):
        # Git runs these through sh, on Windows too.
        return f"echo ran > '{(marks / name).as_posix()}'"

    def config(name):
        return command(name).replace("\\", "\\\\").replace('"', '\\"')

    project = root / "hostile"
    write(project, "a.txt", "one\n")
    write(project, ".gitattributes", "*.txt filter=evil diff=evil\n")
    # A committed directory that is laid out like a bare repository.
    write(project, "fake/HEAD", "ref: refs/heads/main\n")
    write(project, "fake/objects/keep", "")
    write(project, "fake/refs/heads/keep", "")
    # Git ignores the rest of a config that names no format version.
    write(project, "fake/config",
          '[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = .\n'
          f'\tfsmonitor = "{config("bare")}"\n')
    git(project, "init", "-q")
    git(project, "add", "-A")
    git(project, "commit", "-qm", "add")
    with open(project / ".git" / "config", "a", newline="\n") as file:
        file.write(
            f'[core]\n\tfsmonitor = "{config("fsmonitor")}"\n'
            f'[filter "evil"]\n\tclean = "{config("clean")}; cat"\n'
            f'[diff "evil"]\n\ttextconv = "{config("textconv")}; cat"\n'
        )
    write(project, "a.txt", "two\n")

    for target in (project, project / "fake"):
        server = Server(binary, target, home)
        for name, arguments in [
            ("get_git_info", {}), ("get_diff", {}), ("get_commits", {}),
            ("get_git_blame", {"file_path": "a.txt"}), ("review_changes", {}),
            ("get_code_hotspots", {}), ("get_contributors", {}),
        ]:
            server.call(name, arguments)
        server.close()
    ran = sorted(path.name for path in marks.iterdir())
    if ran:
        fail(f"a hostile project ran commands: {ran}")

    # The traps must be live, or the check above proves nothing.
    for directory, trap in ((project, "fsmonitor"), (project / "fake", "bare")):
        subprocess.run(["git", "-c", "safe.bareRepository=all", "status"],
                       cwd=directory, capture_output=True, check=False)
        if not (marks / trap).exists():
            fail(f"the {trap} trap did not catch plain git, so it tested nothing")
    print("ok: hostile Git configuration runs nothing")

    if os.name == "posix":
        project = root / "devices"
        write(project, "main.py", "def f():\n    pass\n")
        for name in ("go.mod", "tsconfig.json", "package.json"):
            os.symlink("/dev/zero", project / name)
        server = Server(binary, project, home)
        text, is_error = server.call("find_symbol", {"query": "f"})
        if is_error or "main.py" not in text:
            fail(f"project with device symlinks: {text[:500]}")
        server.close()
        print("ok: device symlinks do not hang indexing")


def main():
    if len(sys.argv) != 2:
        fail("usage: smoke-test.py <path to repoquiver binary>")
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp:
        root = Path(temp).resolve()
        home = root / "home"
        home.mkdir()
        every_tool(binary, root, home)
        hostile_projects(binary, root, home)


if __name__ == "__main__":
    main()
