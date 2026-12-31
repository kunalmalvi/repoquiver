#!/usr/bin/env python3
"""Ground truth call graph for a Python repository: `ast` finds functions and
uses, pyright-langserver (textDocument/definition) says what each use is.

usage: pytruth.py <repo> > truth.json
Writes pyrightconfig.json into <repo>, so point it at a private copy.
"""
import ast
import json
import os
import queue
import subprocess
import sys
import threading
from pathlib import Path

root = Path(sys.argv[1]).resolve()
files = [f for f in subprocess.check_output(["git", "-C", str(root), "ls-files", "*.py"], text=True).split("\n") if f]

(root / "pyrightconfig.json").write_text(json.dumps({
    "include": ["."],
    "extraPaths": ["src"],
    "executionEnvironments": [{"root": ".", "extraPaths": ["src"]}],
    "pythonVersion": "3.11",
}))

units, unit_at, classes, trees, texts, skipped = [], {}, {}, {}, {}, []

def dec_name(d):
    d = d.func if isinstance(d, ast.Call) else d
    return d.attr if isinstance(d, ast.Attribute) else getattr(d, "id", "")


for f in files:
    try:
        text = (root / f).read_text(encoding="utf-8")
        trees[f] = ast.parse(text)
        texts[f] = text.split("\n")
    except (SyntaxError, UnicodeDecodeError, ValueError):
        skipped.append(f)

# Units and classes.
spans = {f: [] for f in trees}
for f, tree in trees.items():
    def walk(node, parent_class):
        for child in ast.iter_child_nodes(node):
            if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                decs = {dec_name(d) for d in child.decorator_list}
                line = child.lineno
                # The line of the `def` itself, below any decorators.
                while line <= child.end_lineno and f"def {child.name}" not in texts[f][line - 1]:
                    line += 1
                if "overload" not in decs:
                    if decs & {"setter", "deleter"}:
                        kind = "setter"
                    else:
                        kind = "prop" if decs & {"property", "cached_property", "locked_cached_property"} else ("method" if parent_class else "func")
                    uid = len(units)
                    units.append({"id": uid, "file": f, "line": line, "start": child.lineno, "end": child.end_lineno,
                                  "name": child.name, "parent": parent_class or "", "kind": kind})
                    unit_at[(f, line)] = uid
                    spans[f].append((child.lineno, child.end_lineno, uid))
                walk(child, None)
            elif isinstance(child, ast.ClassDef):
                line = child.lineno
                while f"class {child.name}" not in texts[f][line - 1]:
                    line += 1
                classes[(f, line)] = {"name": child.name, "node": child, "bases": [], "subs": []}
                walk(child, child.name)
            else:
                walk(child, parent_class)
    walk(tree, None)


def enclosing(f, line, col_node=None):
    best, size = -1, 10**9
    for s, e, uid in spans[f]:
        if s <= line <= e and e - s < size:
            best, size = uid, e - s
    return best


class Lsp:
    def __init__(self):
        self.p = subprocess.Popen(["pyright-langserver", "--stdio"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, cwd=root)
        self.q = {}
        self.cv = threading.Condition()
        self.n = 0
        self.lock = threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()

    def send(self, msg):
        b = json.dumps(msg).encode()
        with self.lock:
            self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
            self.p.stdin.flush()

    def read(self):
        while True:
            length = 0
            while True:
                line = self.p.stdout.readline()
                if not line:
                    return
                if line == b"\r\n":
                    break
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
            msg = json.loads(self.p.stdout.read(length))
            if "method" in msg and "id" in msg:
                # Server request (configuration, progress): answer emptily.
                result = [{} for _ in msg["params"]["items"]] if msg["method"] == "workspace/configuration" else None
                self.send({"jsonrpc": "2.0", "id": msg["id"], "result": result})
            elif "id" in msg:
                with self.cv:
                    self.q[msg["id"]] = msg
                    self.cv.notify_all()

    def ask(self, method, params):
        self.n += 1
        self.send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
        return self.n

    def wait(self, i):
        with self.cv:
            while i not in self.q:
                if not self.cv.wait(timeout=300):
                    raise TimeoutError(i)
            return self.q.pop(i)


def definitions(platform):
    config = json.loads((root / "pyrightconfig.json").read_text())
    config["executionEnvironments"][0]["pythonPlatform"] = config["pythonPlatform"] = platform
    (root / "pyrightconfig.json").write_text(json.dumps(config))
    lsp = Lsp()
    lsp.wait(lsp.ask("initialize", {"processId": os.getpid(), "rootUri": root.as_uri(),
                                    "workspaceFolders": [{"uri": root.as_uri(), "name": "r"}],
                                    "capabilities": {"textDocument": {"definition": {"linkSupport": False}}}}))
    lsp.send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
    for f in trees:
        lsp.send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": (root / f).as_uri(), "languageId": "python", "version": 1, "text": "\n".join(texts[f])}}})


    def position(f, line, byte_col):
        prefix = texts[f][line - 1].encode()[:byte_col].decode("utf-8", "ignore")
        return {"line": line - 1, "character": len(prefix.encode("utf-16-le")) // 2}


    unit_names = {u["name"] for u in units}
    prop_names = {u["name"] for u in units if u["kind"] == "prop"}
    sites = []  # (file, line, byte col, name, kind)
    for f, tree in trees.items():
        funcs = set()
        seen = set()

        def add(node, kind):
            if isinstance(node, ast.Name):
                line, col, name = node.lineno, node.col_offset, node.id
            elif isinstance(node, ast.Attribute):
                name = node.attr
                line, col = node.end_lineno, node.end_col_offset - len(name.encode())
            else:
                return
            if (line, col) not in seen:
                seen.add((line, col))
                sites.append((f, line, col, name, kind))

        for node in ast.walk(tree):
            if isinstance(node, ast.Call):
                funcs.add(id(node.func))
                add(node.func, "call")
            elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                for d in node.decorator_list:
                    if isinstance(d, ast.Attribute) and d.attr in ("setter", "deleter"):
                        funcs.add(id(d))
                        funcs.add(id(d.value))
                        continue
                    if not isinstance(d, ast.Call):
                        funcs.add(id(d))
                        add(d, "call")
        for node in ast.walk(tree):
            if isinstance(node, (ast.Name, ast.Attribute)) and id(node) not in funcs and isinstance(node.ctx, ast.Load):
                nm = node.id if isinstance(node, ast.Name) else node.attr
                if nm in unit_names:
                    add(node, "ref")
        # Base classes, for overrides.
        for (cf, line), c in classes.items():
            if cf != f:
                continue
            for b in c["node"].bases:
                b = b.value if isinstance(b, ast.Subscript) else b
                if isinstance(b, ast.Name):
                    sites.append((f, b.lineno, b.col_offset, "", ("base", (cf, line))))
                elif isinstance(b, ast.Attribute):
                    sites.append((f, b.end_lineno, b.end_col_offset - len(b.attr.encode()), "", ("base", (cf, line))))

    pending = [(lsp.ask("textDocument/definition", {"textDocument": {"uri": (root / s[0]).as_uri()},
                                                    "position": position(s[0], s[1], s[2])}), s) for s in sites]


    def locations(msg):
        r = msg.get("result") or []
        for loc in r if isinstance(r, list) else [r]:
            uri = loc.get("uri") or loc.get("targetUri")
            rng = loc.get("range") or loc.get("targetSelectionRange")
            p = Path(uri.removeprefix("file://"))
            try:
                f = str(p.relative_to(root))
            except ValueError:
                yield None, 0, ""
                continue
            # The declared name, so that a parameter on a `def` line is not the def.
            line, start = rng["start"]["line"] + 1, rng["start"]["character"]
            end = rng["end"]["character"]
            src = texts.get(f)
            name = src[line - 1].encode("utf-16-le")[start * 2:end * 2].decode("utf-16-le", "ignore") if src else ""
            yield f, line, name


    answers = []
    for i, s in pending:
        answers.append((s, list(locations(lsp.wait(i)))))
    lsp.p.kill()
    return answers


answers = definitions("Linux")
for i, (site, locs) in enumerate(definitions("Windows")):
    assert site == answers[i][0]
    answers[i] = (site, list(dict.fromkeys(answers[i][1] + locs)))

# Class hierarchy.
for s, locs in answers:
    if isinstance(s[4], tuple):
        sub = s[4][1]
        for l in locs:
            loc = l[:2]
            if loc in classes and classes[loc]["name"] == l[2]:
                classes[sub]["bases"].append(loc)
                classes[loc]["subs"].append(sub)
methods_of = {}
for (cf, line), c in classes.items():
    methods_of[(cf, line)] = {units[unit_at[k]]["name"]: unit_at[k] for k in
                              [(cf, u["line"]) for u in units if u["file"] == cf and u["parent"] == c["name"]
                               and c["node"].lineno <= u["line"] <= c["node"].end_lineno]}
class_of_unit = {uid: cls for cls, ms in methods_of.items() for uid in ms.values()}


def overrides(cls, name, seen=None):
    seen = seen or set()
    for sub in classes[cls]["subs"]:
        if sub in seen:
            continue
        seen.add(sub)
        if name in methods_of[sub]:
            yield methods_of[sub][name]
        yield from overrides(sub, name, seen)


calls, unknown = {}, {}
for (f, line, col, name, kind), locs in answers:
    if isinstance(kind, tuple):
        continue
    caller = enclosing(f, line)
    if not locs:
        # A bare name pyright cannot resolve is not a repository function.
        before = texts[f][line - 1].encode()[:col].rstrip()
        if kind == "call" and before.endswith(b".") or (kind == "call" and not before and line > 1 and texts[f][line - 2].rstrip().endswith(".")):
            unknown[(name, f, line)] = {"name": name, "c": caller, "f": f, "l": line}
        continue
    targets = {unit_at[l[:2]] for l in locs if l[:2] in unit_at and units[unit_at[l[:2]]]["name"] == l[2]}
    for t in targets:
        u = units[t]
        # A definition is not a use of itself.
        if u["file"] == f and u["line"] == line:
            continue
        k = kind
        if u["kind"] == "setter":
            # A name stands for the property; reads and writes of it are its getter's.
            same = [x for x in units if x["kind"] == "prop" and (x["file"], x["parent"], x["name"]) == (u["file"], u["parent"], u["name"])]
            if same:
                t, u = same[0]["id"], same[0]
        calls[(t, caller, f, line, k, False)] = {"t": t, "c": caller, "f": f, "l": line, "k": k, "d": False}
        if t in class_of_unit:
            for o in overrides(class_of_unit[t], u["name"]):
                calls[(o, caller, f, line, k, True)] = {"t": o, "c": caller, "f": f, "l": line, "k": k, "d": True}

json.dump({"lang": "py", "files": sorted(trees), "skipped": skipped, "units": units,
           "calls": list(calls.values()), "unknown": list(unknown.values()),
           "stats": {"sites": len(answers), "unresolved_sites": sum(1 for s, l in answers if not l)}}, sys.stdout)
