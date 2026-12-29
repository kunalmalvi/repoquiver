#!/usr/bin/env python3
"""Check a built repoquiver binary inside Claude Code, without an API key.

    python3 scripts/test-claude-code.py target/release/repoquiver

A mock of the Anthropic Messages API on 127.0.0.1 stands in for the model: it
asks Claude Code to use tools, and what Claude Code sends back shows what a
model would have been given. The project is set up with `repoquiver init`, so
the server, its rules and the edit hook are the ones a user gets. Nothing
leaves this machine, and nothing outside a temporary directory is written.

Needs Python, git and Claude Code (`claude` on PATH, or --claude). Without
Claude Code it says so and succeeds.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

TIMEOUT = 120
PREFIX = "mcp__repoquiver__"
# A directory name that shells and URLs like to trip over.
PROJECT = "shop (it's $HOME) ü 日本"

FILES = {
    "src/charge.ts": (
        "export const LIMIT = 1;\n"
        "export function charge(id: string): string {\n  return id;\n}\n"
        "export function refund(id: string): void {}\n"
    ),
    "src/checkout.ts": (
        "import { charge, refund, LIMIT } from './charge';\n"
        "export const pay = () => { refund('a'); return charge(String(LIMIT)); };\n"
    ),
    "tests/checkout.test.ts": "import { pay } from '../src/checkout';\npay();\n",
}

failures = []


def check(passed, what, detail=""):
    print(f"  {'ok  ' if passed else 'FAIL'} {what}")
    if not passed:
        failures.append(what)
        if detail:
            print("       " + str(detail)[:1500].replace("\n", "\n       "))


class Mock(ThreadingHTTPServer):
    """The model. `turns[n]` are the blocks of its reply to a request that
    already holds n replies; "$NAME" in a tool input is taken from `values`."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.turns, self.values, self.requests, self.outside = [], {}, [], []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def answer(self, body):
        # Titles and the like are asked for without the tools of the session.
        if not any(t.get("name") == "Read" for t in body.get("tools", [])):
            return [{"type": "text", "text": "ok"}]
        self.requests.append(body)
        done = sum(1 for m in body["messages"] if m["role"] == "assistant")
        if done >= len(self.turns):
            return [{"type": "text", "text": "done"}]
        for found in re.finditer(r"Created session: (\S+?)(?=\\n|\s|\")", json.dumps(body)):
            self.values["$SESSION"] = found.group(1)
        blocks = []
        for at, (name, arguments) in enumerate(self.turns[done]):
            arguments = {k: self.values.get(v, v) if isinstance(v, str) else v
                         for k, v in arguments.items()}
            blocks.append({"type": "tool_use", "id": f"toolu_{done}_{at}",
                           "name": name, "input": arguments})
        return blocks


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, status, data, kind="application/json"):
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def do_GET(self):
        self.reply(200, b'{"data":[],"has_more":false}')

    do_HEAD = do_GET

    def do_CONNECT(self):
        # The proxy settings point here, so a call to the outside shows up.
        self.server.outside.append(self.path)
        self.reply(403, b"")

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        path = self.path.split("?")[0]
        if path.endswith("/count_tokens"):
            return self.reply(200, json.dumps({"input_tokens": len(raw) // 4}).encode())
        if not path.endswith("/v1/messages"):
            return self.reply(200, b"{}")
        body = json.loads(raw)
        content = self.server.answer(body)
        stop = "tool_use" if content[0]["type"] == "tool_use" else "end_turn"
        message = {
            "id": f"msg_{len(self.server.requests)}", "type": "message",
            "role": "assistant", "model": body.get("model", "mock"),
            "content": content, "stop_reason": stop, "stop_sequence": None,
            "usage": {"input_tokens": 10, "output_tokens": 10},
        }
        if not body.get("stream"):
            return self.reply(200, json.dumps(message).encode())
        events = [("message_start", {"message": {**message, "content": [], "stop_reason": None}})]
        for at, block in enumerate(content):
            if block["type"] == "text":
                start = {"type": "text", "text": ""}
                delta = {"type": "text_delta", "text": block["text"]}
            else:
                start = {**block, "input": {}}
                delta = {"type": "input_json_delta", "partial_json": json.dumps(block["input"])}
            events += [("content_block_start", {"index": at, "content_block": start}),
                       ("content_block_delta", {"index": at, "delta": delta}),
                       ("content_block_stop", {"index": at})]
        events += [("message_delta", {"delta": {"stop_reason": stop, "stop_sequence": None},
                                      "usage": {"output_tokens": 10}}),
                   ("message_stop", {})]
        stream = "".join(f"event: {name}\ndata: {json.dumps({'type': name, **data})}\n\n"
                         for name, data in events)
        self.reply(200, stream.encode(), "text/event-stream")


def text_of(content):
    """The text of a message's content, or of a tool result's."""
    if isinstance(content, str):
        return content
    parts = []
    for block in content or []:
        if block.get("type") == "text":
            parts.append(block["text"])
        elif block.get("type") == "tool_result":
            parts.append(text_of(block.get("content")))
        elif block.get("type") == "tool_reference":
            parts.append(block["tool_name"])
    return "\n".join(parts)


def results(requests):
    """tool_use_id -> (text, is_error), as the model was given them."""
    found = {}
    for message in requests[-1]["messages"] if requests else []:
        if message["role"] == "user" and isinstance(message["content"], list):
            for block in message["content"]:
                if block.get("type") == "tool_result":
                    found[block["tool_use_id"]] = (
                        text_of(block.get("content")), block.get("is_error", False))
    return found


def hook_note(request):
    """What a hook put after the model's last reply, or ""."""
    messages = request["messages"]
    last = max(i for i, m in enumerate(messages) if m["role"] == "assistant")
    text = "\n".join(text_of(m["content"]) for m in messages[last + 1:])
    note = re.search(r"hook additional context: (RepoQuiver.*?)(\n\n|\Z)", text, re.S)
    return note.group(1) if note else ""


class Session:
    def __init__(self, claude, binary, top, mock):
        self.claude, self.binary, self.mock = claude, binary, mock
        self.home, scratch = top / "home", top / "tmp"
        self.project = top / PROJECT
        for directory in (self.home, scratch, self.project):
            directory.mkdir(parents=True)
        # Nothing of the user's own setup: no key, account, proxy or settings.
        env = {k: v for k, v in os.environ.items()
               if not k.upper().startswith(("ANTHROPIC", "CLAUDE", "AWS_"))
               and not k.upper().endswith("_PROXY")
               or k == "CLAUDE_CODE_GIT_BASH_PATH"}
        address = f"http://127.0.0.1:{mock.server_address[1]}"
        env.update(
            HOME=str(self.home), USERPROFILE=str(self.home), APPDATA=str(self.home),
            LOCALAPPDATA=str(self.home), XDG_CONFIG_HOME=str(self.home),
            XDG_DATA_HOME=str(self.home), CLAUDE_CONFIG_DIR=str(self.home / ".claude"),
            TMPDIR=str(scratch), TEMP=str(scratch), TMP=str(scratch),
            CLAUDE_CODE_TMPDIR=str(scratch),
            ANTHROPIC_BASE_URL=address, ANTHROPIC_API_KEY="sk-ant-not-a-real-key",
            HTTP_PROXY=address, HTTPS_PROXY=address, NO_PROXY="127.0.0.1,localhost",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", DISABLE_AUTOUPDATER="1",
            DISABLE_TELEMETRY="1", DISABLE_ERROR_REPORTING="1",
            MCP_CONNECTION_NONBLOCKING="0",
        )
        self.env = env
        for path, content in FILES.items():
            target = self.project / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content.encode())
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("commit", "-qm", "add shop")
        self.run([str(binary), "init", "--harness", "claude", "--project", str(self.project)])

    def run(self, command, env=None):
        done = subprocess.run(command, cwd=self.project, env=env or self.env,
                              stdin=subprocess.DEVNULL, capture_output=True,
                              encoding="utf-8", errors="replace", timeout=TIMEOUT)
        if done.returncode != 0:
            raise RuntimeError(f"{command[0]} exited {done.returncode}:\n{done.stderr[-2000:]}"
                               f"\n{done.stdout[-2000:]}")
        return done.stdout

    def git(self, *args):
        self.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com",
                  "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false", *args])

    def ask(self, prompt, turns, *options, **env):
        """Runs `claude -p`; returns its init event and the requests made."""
        self.mock.turns, self.mock.requests = turns, []
        out = self.run([self.claude, "-p", prompt, "--output-format", "stream-json",
                        "--verbose", *options], env={**self.env, **env})
        events = [json.loads(line) for line in out.splitlines() if line.startswith("{")]
        init = next((e for e in events if e.get("subtype") == "init"), {})
        return init, self.mock.requests


def the_tools(session):
    """All tools listed up front, each called once; resources read."""
    print("MCP tools and resources (ENABLE_TOOL_SEARCH=false)")
    charge = "src/charge.ts"
    calls = [
        ("get_harness_brief", {}),
        ("get_repo_map", {"focus_files": [charge], "max_tokens": 1000}),
        ("find_symbol", {"query": "charge", "include_body": True}),
        ("find_references", {"symbol": "charge"}),
        ("analyze_impact", {"file_path": charge, "symbol": "charge"}),
        ("review_changes", {"from": "HEAD", "to": "HEAD"}),
        ("search_codebase", {"query": "charge", "exclude": ["tests"]}),
        ("get_task_context", {"task": "change how charge works", "max_tokens": 1000}),
        ("get_related_files", {"file_path": charge}),
        ("get_project_graph", {}),
        ("index_project", {}),
        ("get_file_context", {"file_path": charge}),
        ("list_sessions", {}),
        ("get_token_stats", {}),
        ("detect_monorepo", {}),
        ("analyze_code", {"file_path": charge}),
        ("semantic_search", {"query": "payment"}),
        ("get_code_summary", {"file_path": charge}),
        ("detect_patterns", {"file_path": charge}),
        ("get_git_info", {}),
        ("get_commits", {"limit": 3}),
        ("get_file_history", {"file_path": charge}),
        ("get_git_blame", {"file_path": charge, "start_line": 1, "end_line": 2}),
        ("get_code_hotspots", {"days": 30}),
        ("search_commits", {"query": "shop"}),
        ("get_contributors", {}),
        ("get_diff", {}),
        ("get_changed_files", {"commit_hash": "HEAD"}),
        ("list_projects", {}),
        ("search_projects", {"query": "shop"}),
        ("get_project_activity", {}),
        ("sync_after_edit", {"files": [charge], "summary": "checked in Claude Code"}),
    ]
    of_session = [
        ("add_message", {"session_id": "$SESSION", "role": "user", "content": "héllo 日本"}),
        ("get_session", {"session_id": "$SESSION"}),
        ("get_conversation_history", {"session_id": "$SESSION"}),
    ]
    resources = ["brief", "repo-map", "audit", "sync-history", "git-status"]
    turns = [
        [(PREFIX + name, arguments) for name, arguments in calls]
        + [(PREFIX + "create_session", {})],
        [(PREFIX + name, arguments) for name, arguments in of_session],
        [("ReadMcpResourceTool", {"server": "repoquiver", "uri": f"repoquiver://{name}"})
         for name in resources],
    ]
    init, requests = session.ask(
        "check the tools", turns, "--allowedTools", "mcp__repoquiver",
        ENABLE_TOOL_SEARCH="false")

    servers = {s["name"]: s["status"] for s in init.get("mcp_servers", [])}
    check(servers.get("repoquiver") == "connected",
          "the server from .mcp.json is connected", servers)
    if not requests:
        return check(False, "the model was asked")
    offered = [t for t in requests[0]["tools"] if t["name"].startswith(PREFIX)]
    size = len(json.dumps(offered, ensure_ascii=False).encode())
    print(f"       {len(offered)} tools offered, {size} bytes of definitions")
    called = {PREFIX + name for name, _ in calls + of_session} | {PREFIX + "create_session"}
    names = {t["name"] for t in offered}
    check(names == called, "every tool is offered and called here", names ^ called)
    check(all(t["input_schema"].get("type") == "object" and 0 < len(t["description"]) <= 2048
              for t in offered), "schemas are objects and descriptions are not cut off")
    system = "\n".join(text_of(m["content"]) for m in requests[0]["messages"]
                       if m["role"] == "system") + text_of(requests[0].get("system"))
    check("# MCP Server Instructions" in system
          and "RepoQuiver is a local-first" in system
          and "private keys) are excluded." in system,
          "the server's instructions reach the model whole", system[-800:])

    got = results(requests)
    silent = []
    for turn, blocks in enumerate(turns):
        for at, (name, arguments) in enumerate(blocks):
            label = name.removeprefix(PREFIX)
            if label == "ReadMcpResourceTool":
                label = arguments["uri"]
            text, failed = got.get(f"toolu_{turn}_{at}", ("no result", True))
            if failed or "Note: ignored" in text or not text.strip():
                silent.append(label)
                check(False, f"{label} answers", text)
    if not silent:
        check(True, f"{len(called)} tools and {len(resources)} resources answer the model")
    brief = got.get("toolu_0_0", ("", True))[0]
    check("src/charge.ts" in brief, "what a tool says is what the model reads", brief)


def the_deferred_tools(session):
    """Claude Code's default: tools are named, and loaded when asked for."""
    print("Deferred tools (Claude Code's default)")
    turns = [
        [("ToolSearch", {"query": f"select:{PREFIX}find_symbol", "max_results": 1})],
        [(PREFIX + "find_symbol", {"query": "refund"})],
    ]
    _, requests = session.ask("find refund", turns, "--allowedTools", "mcp__repoquiver")
    got = results(requests)
    text, failed = got.get("toolu_1_0", ("no result", True))
    check(not failed and "src/charge.ts" in text, "a tool loaded on demand answers", text)


def the_prompts(session):
    print("MCP prompts as slash commands")
    for command, expected in [
        ("safe-change-workflow src/charge.ts charge",
         'analyze_impact(file_path="src/charge.ts", symbol="charge")'),
        ('autonomous-start "add a retry"', 'get_task_context(task="add a retry")'),
        ("post-edit-sync", "sync_after_edit(summary="),
    ]:
        init, requests = session.ask(f"/{PREFIX}{command}", [])
        name = command.split()[0]
        check(PREFIX + name in init.get("slash_commands", []), f"/{PREFIX}{name} is offered")
        sent = "\n".join(text_of(m["content"]) for r in requests[:1] for m in r["messages"])
        check(expected in sent, f"/{PREFIX}{command} reaches the model",
              sent[max(sent.find("<command-name>"), 0):][:800])


def the_edit_guard(session):
    print("PostToolUse edit guard (--permission-mode acceptEdits)")
    charge = str(session.project / "src" / "charge.ts")
    checkout = str(session.project / "src" / "checkout.ts")
    added = str(session.project / "src" / "tip.ts")

    def edit(path, old, new):
        return [("Edit", {"file_path": path, "old_string": old, "new_string": new})]

    # Each step: the calls of one reply, and what the hook must add to them.
    steps = [
        ("reading", [("Read", {"file_path": charge}), ("Read", {"file_path": checkout})], None),
        ("a new body", edit(charge, "return id;", "return id + 1;"), None),
        ("a new value", edit(charge, "LIMIT = 1", "LIMIT = 2"), None),
        ("a caller no longer using refund",
         edit(checkout, "import { charge, refund, LIMIT } from './charge';\n"
                        "export const pay = () => { refund('a'); ",
              "import { charge, LIMIT } from './charge';\nexport const pay = () => { "), None),
        ("removing it, its caller just fixed",
         edit(charge, "export function refund(id: string): void {}\n", ""), None),
        ("a new caller", [("Write", {
            "file_path": added,
            "content": "import { charge } from './charge';\nexport const tip = charge('t');\n",
        })], None),
        ("a new parameter", edit(charge, "charge(id: string)", "charge(id: string, cents: number)"),
         ["signature changed: export function charge(id: string, cents: number)",
          "src/checkout.ts:", "src/tip.ts:", "Tests to run: tests/checkout.test.ts"]),
        ("removing what is still used (Write)", [("Write", {
            "file_path": charge, "content": "export const LIMIT = 2;\n",
        })], ["`charge` removed; still referenced in", "src/tip.ts:"]),
    ]
    _, requests = session.ask("edit", [calls for _, calls, _ in steps],
                              "--permission-mode", "acceptEdits")
    if len(requests) != len(steps) + 1:
        return check(False, "each step is followed by a request to the model", len(requests))
    got = results(requests)
    for turn, (what, calls, expected) in enumerate(steps):
        refused = [got.get(f"toolu_{turn}_{at}", ("no result", True))
                   for at in range(len(calls))]
        refused = [text for text, failed in refused if failed]
        if refused:
            check(False, f"{what}: Claude Code made the change", refused)
            continue
        note = hook_note(requests[turn + 1])
        if expected is None:
            check(not note, f"{what}: nothing is added", note)
        else:
            told = all(part in note for part in expected)
            check(told, f"{what}: the model is told", note)
            if told:
                print("       " + note.strip().replace("\n", "\n       "))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("binary", help="the repoquiver binary to check")
    parser.add_argument("--claude", default=os.environ.get("CLAUDE_BIN", "claude"),
                        help="Claude Code (default: claude on PATH, or CLAUDE_BIN)")
    parser.add_argument("--keep", action="store_true", help="keep the temporary directory")
    options = parser.parse_args()
    claude = shutil.which(options.claude)
    if not claude:
        print(f"SKIP: Claude Code is not installed ({options.claude} was not found)")
        return 0
    binary = Path(options.binary).resolve()
    if not binary.is_file():
        print(f"no such binary: {binary}")
        return 2
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")

    top = Path(tempfile.mkdtemp(prefix="repoquiver-claude-")).resolve()
    mock = Mock()
    try:
        session = Session(os.path.abspath(claude), binary, top, mock)
        print(session.run([session.claude, "--version"]).strip())
        the_tools(session)
        the_deferred_tools(session)
        the_prompts(session)
        the_edit_guard(session)
    except (RuntimeError, subprocess.TimeoutExpired) as error:
        check(False, "Claude Code ran", error)
    finally:
        mock.shutdown()
        if mock.outside:
            print(f"  note: connections out were refused: {sorted(set(mock.outside))}")
        if options.keep or failures:
            (top / "requests.json").write_text(
                json.dumps(mock.requests, ensure_ascii=False, indent=1), encoding="utf-8")
            print(f"kept {top} (requests.json: the last run)")
        else:
            shutil.rmtree(top, ignore_errors=True)
    print(f"FAIL: {len(failures)} check(s)" if failures else "PASS")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
