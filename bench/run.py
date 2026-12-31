#!/usr/bin/env python3
"""Measures how well RepoQuiver answers "who calls this?" and "what does
changing this affect?" on open-source repositories at pinned commits.

    python3 bench/run.py                    # fetch, ask, score, perf
    python3 bench/run.py truth dataset      # rebuild the committed ground truth

Stages:
  fetch    clone the repositories in repos.json
  truth    build call graphs with each language's own type checker
  dataset  sample 100 functions per repository and write bench/dataset/
  ask      put every sampled function to RepoQuiver
  score    compare the answers with bench/dataset/
  perf     time indexing and queries, and record peak memory

fetch, ask, score and perf need Python and git. truth also needs Go, Node with a
global TypeScript 5, pyright-langserver and a JDK 17 or newer.
"""

import argparse
import collections
import json
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from mcp import Server  # noqa: E402

REPOS = json.loads((HERE / "repos.json").read_text())
DATASET = HERE / "dataset"
SAMPLE = 100
# More callers than any sampled function has, so that lists are not shortened.
LIMIT = 1000


def run(*command, **kwargs):
    return subprocess.run(command, check=True, **kwargs)


def is_test(language, path):
    name = path.rsplit("/", 1)[-1]
    directories = path.split("/")[:-1]
    if language == "Go":
        return name.endswith("_test.go")
    if language == "TS/JS":
        return bool({"test", "tests", "__tests__"} & set(directories)) or bool(
            re.search(r"\.(test|spec|test-d)\.", name))
    if language == "Python":
        return (bool({"test", "tests"} & set(directories)) or name.startswith("test_")
                or name.endswith("_test.py") or name == "conftest.py")
    return ("/src/test/" in "/" + path or name.endswith("Test.java")
            or bool(directories[:1]) and directories[0].startswith("test-"))


# Ground truth -----------------------------------------------------------------

def checkout(repo, work):
    return work / "repos" / repo["name"]


def fetch(work, repos):
    for repo in repos:
        target = checkout(repo, work)
        if target.exists():
            continue
        run("git", "clone", "-q", "--filter=blob:none", repo["url"], str(target))
        run("git", "-C", str(target), "checkout", "-q", repo["commit"])


def truth(work, repos):
    out = work / "truth"
    out.mkdir(exist_ok=True)
    tools = HERE / "truth"
    for repo in repos:
        # The builders may write settings files, so they get a copy.
        copy = work / "truth-copies" / repo["name"]
        shutil.rmtree(copy, ignore_errors=True)
        shutil.copytree(checkout(repo, work), copy, symlinks=True)
        env = dict(os.environ)
        if repo["language"] == "Go":
            binary = work / "gotruth"
            run("go", "build", "-o", str(binary), ".", cwd=tools / "gotruth")
            command = [str(binary), str(copy)]
        elif repo["language"] == "TS/JS":
            env["NODE_PATH"] = subprocess.check_output(["npm", "root", "-g"], text=True).strip()
            command = ["node", "--max-old-space-size=8192", str(tools / "tstruth.js"), str(copy)]
        elif repo["language"] == "Python":
            command = [sys.executable, str(tools / "pytruth.py"), str(copy)]
        else:
            classes = work / "javatruth"
            run("javac", "-d", str(classes), str(tools / "JavaTruth.java"))
            command = ["java", "-cp", str(classes), "JavaTruth", str(copy)]
        with open(out / f"{repo['name']}.json", "w") as file:
            run(*command, stdout=file, env=env)
        print(f"truth {repo['name']}")


def in_frame(repo, unit):
    """Whether a function is one a developer would ask about."""
    path, language = unit["file"], repo["language"]
    if is_test(language, path) or unit["kind"] == "ctor" or unit["name"] == "constructor":
        return False
    if language == "Go" and unit["name"] in ("init", "main"):
        return False
    if language == "Python" and (unit["kind"] == "setter" or unit["name"].startswith("__")):
        return False
    if language == "TS/JS" and (unit["kind"] == "prop"
                                or unit["kind"] == "assigned" and "." in unit["parent"]):
        return False
    return bool(re.match(repo["sources"], path))


class Graph:
    def __init__(self, path):
        data = json.loads(path.read_text())
        self.units = {u["id"]: u for u in data["units"]}
        self.files = sorted(set(data["files"]))
        self.spans = collections.defaultdict(list)
        for unit in data["units"]:
            self.spans[unit["file"]].append((unit["start"], unit["end"], unit["id"]))
        self.direct = collections.defaultdict(lambda: {"call": set(), "ref": set()})
        self.dispatch = collections.defaultdict(set)
        for edge in data["calls"] or []:
            if edge["d"]:
                self.dispatch[edge["t"]].add((edge["f"], edge["l"]))
            else:
                self.direct[edge["t"]][edge["k"]].add((edge["f"], edge["l"]))
        self.unknown = collections.defaultdict(set)
        for use in data["unknown"] or []:
            self.unknown[use["name"]].add((use["f"], use["l"]))

    def holder(self, file, line):
        inside = [(end - start, unit) for start, end, unit in self.spans.get(file, ())
                  if start <= line <= end]
        return min(inside)[1] if inside else None

    def overloads(self, unit):
        """The functions a query for this one names: those of the same name in
        the same class and file."""
        place = (unit["file"], unit["parent"], unit["name"])
        return [u for u in self.units.values() if (u["file"], u["parent"], u["name"]) == place]

    def affected(self, targets):
        """Files with a call within two hops, and files that may or may not."""
        files, maybe, frontier = set(), set(), list(targets)
        for _ in range(2):
            following = []
            for unit in frontier:
                for file, line in self.direct[unit]["call"] | self.direct[unit]["ref"]:
                    files.add(file)
                    holder = self.holder(file, line)
                    if holder is not None and holder not in targets:
                        following.append(holder)
                maybe.update(f for f, _ in self.dispatch[unit])
                maybe.update(f for f, _ in self.unknown.get(self.units[unit]["name"], ()))
            frontier = following
        own = {self.units[target]["file"] for target in targets}
        return files - own, maybe - files - own


def dataset(work, repos):
    DATASET.mkdir(exist_ok=True)
    for repo in repos:
        graph = Graph(work / "truth" / f"{repo['name']}.json")
        frame = [u for u in graph.units.values() if in_frame(repo, u)]
        picked = random.Random(f"accuracy-{repo['name']}").sample(frame, min(SAMPLE, len(frame)))
        functions = []
        for unit in sorted(picked, key=lambda u: (u["file"], u["line"])):
            together = graph.overloads(unit)
            ids = [u["id"] for u in together]
            own = [[u["start"], u["end"]] for u in together]
            inside = {(unit["file"], n) for start, end in own for n in range(start, end + 1)}
            calls = set().union(*(graph.direct[i]["call"] for i in ids)) - inside
            refs = set().union(*(graph.direct[i]["ref"] for i in ids)) - inside - calls
            cannot_tell = set().union(*(graph.dispatch[i] for i in ids), graph.unknown.get(unit["name"], set()))
            cannot_tell -= calls | refs
            files, maybe = graph.affected(ids)
            functions.append({
                "file": unit["file"], "line": unit["line"], "start": unit["start"],
                "end": unit["end"], "own": own, "name": unit["name"], "parent": unit["parent"],
                "calls": sorted(calls), "refs": sorted(refs), "unsure": sorted(cannot_tell),
                "affected": sorted(files), "maybe_affected": sorted(maybe),
            })
        record = {"repository": repo["url"], "commit": repo["commit"],
                  "files": graph.files, "functions": functions}
        (DATASET / f"{repo['name']}.json").write_text(json.dumps(record, separators=(",", ":")) + "\n")
        print(f"dataset {repo['name']}: {len(functions)} of {len(frame)} functions")


# Asking -----------------------------------------------------------------------

def environment(work, name):
    home = work / "home" / name
    shutil.rmtree(home, ignore_errors=True)
    home.mkdir(parents=True)
    env = dict(os.environ, HOME=str(home), USERPROFILE=str(home), APPDATA=str(home),
               XDG_CONFIG_HOME=str(home), XDG_CACHE_HOME=str(home), XDG_DATA_HOME=str(home),
               HISTORY_DIR=str(home / "history"))
    return env, home


def start(binary, work, repo):
    """A server on a fresh copy of a repository, with no stored index."""
    copy = work / "ask-copies" / repo["name"]
    shutil.rmtree(copy, ignore_errors=True)
    shutil.copytree(checkout(repo, work), copy, symlinks=True)
    env, home = environment(work, repo["name"])
    server = Server([binary, "--project", str(copy), "--watch=false"], env, copy, home / "log")
    return server, copy, env, home


def symbol_of(server, function):
    """The name RepoQuiver knows the function at this place by."""
    qualified = ".".join(filter(None, [function["parent"], function["name"]]))
    for query in dict.fromkeys([qualified, function["name"]]):
        text, _ = server.call("find_symbol", {"query": query, "scope": function["file"], "limit": 100})
        best = None
        pattern = r"^\d+\. (.+?) \((\w+)\)(?: \[exported\])? — (.+?):L(\d+)(?:-(\d+))?$"
        for name, _, path, line, _ in re.findall(pattern, text, re.M):
            distance = abs(int(line) - function["line"])
            near = function["start"] - 5 <= int(line) <= function["line"] + 1 or 0 <= function["line"] - int(line) <= 60
            if path == function["file"] and name.rsplit(".", 1)[-1] == function["name"] and near:
                if best is None or distance < best[0]:
                    best = (distance, name)
        if best:
            return best[1], True
    return qualified, False


def ask(binary, work, repos):
    out = work / "answers"
    out.mkdir(exist_ok=True)
    for repo in repos:
        functions = json.loads((DATASET / f"{repo['name']}.json").read_text())["functions"]
        server = start(binary, work, repo)[0]
        rows = []
        for function in functions:
            symbol, found = symbol_of(server, function)
            references, _ = server.call("find_references", {
                "symbol": symbol, "file_path": function["file"], "limit": LIMIT})
            impact, _ = server.call("analyze_impact", {
                "file_path": function["file"], "symbol": symbol, "depth": 2, "limit": LIMIT})
            rows.append({"found": found, "references": references, "impact": impact})
        server.close()
        (out / f"{repo['name']}.json").write_text(json.dumps(rows))
        print(f"ask {repo['name']}: found {sum(r['found'] for r in rows)}/{len(rows)}")


# Scoring ----------------------------------------------------------------------

def reference_calls(text):
    """(file, line, by_name_only) for every call find_references lists."""
    calls, listing, file = [], False, None
    for line in text.split("\n"):
        if re.match(r"(Usages|Test usages) \(", line):
            listing = True
        elif line and not line.startswith(" "):
            listing = False
        elif listing:
            single = re.match(r"^  - (.+?):(\d+) \[(.*?)\]: ", line)
            grouped = re.match(r"^      (\d+) \[(.*?)\]: ", line)
            if single:
                path, number, about = single.groups()
            elif grouped and file:
                path, (number, about) = file, grouped.groups()
            else:
                heading = re.match(r"^  - (.+)$", line)
                file = heading.group(1) if heading else file
                continue
            if about.split(" ")[0].rstrip(",") == "call":
                calls.append((path, int(number), "matched by name only" in about))
    return calls


def expand(item):
    """`dir/{a, b}` as the two files it stands for."""
    grouped = re.match(r"^(.*?)\{(.*)\}$", item)
    return [grouped.group(1) + name for name in grouped.group(2).split(", ")] if grouped else [item]


def impact_answer(text):
    """The first-hop call sites of analyze_impact as (file, line, confirmed),
    and the files and test files it names as affected."""
    counts = re.search(r"^Call sites: (\d+) confirmed", text, re.M)
    none_confirmed = bool(counts) and counts.group(1) == "0"
    sites, files, tests, section = [], set(), set(), None
    for line in text.split("\n"):
        if line.startswith("Calls into the change"):
            section = "first"
        elif line.startswith("Hop "):
            section = "later"
        elif line.startswith("Affected tests to run"):
            section = "tests"
        elif not line.startswith(" "):
            section = None
        elif section == "tests" and line.startswith("  - "):
            tests.update(expand(line[4:]))
        elif section in ("first", "later") and line.startswith("  - "):
            path, _, places = line[4:].partition(": ")
            files.add(path)
            if section == "first":
                for _, number, doubt in re.findall(r"(^|, )[^,]+?:(\d+)(\??)(?= |,|$)", places):
                    sites.append((path, int(number), not doubt and not none_confirmed))
    return sites, files | tests, tests


class Count:
    """Pooled true and false positives."""

    def __init__(self):
        self.tp = self.fp = self.unsure = self.found = self.wanted = 0

    def add(self, given, right, unsure, wanted=None):
        self.tp += len(given & right)
        self.fp += len(given - right - unsure)
        self.unsure += len((given & unsure) - right)
        if wanted is not None:
            self.found += len(given & wanted)
            self.wanted += len(wanted)

    def merge(self, other):
        for key, value in vars(other).items():
            setattr(self, key, getattr(self, key) + value)

    def precision(self):
        return self.tp / (self.tp + self.fp) if self.tp + self.fp else None

    def recall(self):
        return self.found / self.wanted if self.wanted else None


MEASURES = [
    ("refs_confirmed", "find_references, confirmed calls"),
    ("refs_all", "find_references, all calls"),
    ("impact_confirmed", "analyze_impact, confirmed call sites"),
    ("impact_likely", "analyze_impact, likely call sites"),
    ("impact_files", "analyze_impact, affected files (2 hops)"),
    ("impact_tests", "analyze_impact, affected test files"),
]


def score(work, repos, version):
    results = {}
    for repo in repos:
        record = json.loads((DATASET / f"{repo['name']}.json").read_text())
        rows = json.loads((work / "answers" / f"{repo['name']}.json").read_text())
        known = set(record["files"])
        counts = collections.defaultdict(Count)
        found = 0
        for function, row in zip(record["functions"], rows):
            found += row["found"]
            calls = {tuple(x) for x in function["calls"]}
            refs = {tuple(x) for x in function["refs"]}
            unsure = {tuple(x) for x in function["unsure"]}
            unsure |= {(function["file"], n) for start, end in function["own"] for n in range(start, end + 1)}
            given = [c for c in reference_calls(row["references"]) if c[0] in known]
            counts["refs_confirmed"].add({c[:2] for c in given if not c[2]}, calls | refs, unsure, calls)
            counts["refs_all"].add({c[:2] for c in given}, calls | refs, unsure, calls)
            sites, files, tests = impact_answer(row["impact"])
            sites = [s for s in sites if s[0] in known]
            for label, confirmed in (("impact_confirmed", True), ("impact_likely", False)):
                counts[label].add({s[:2] for s in sites if s[2] == confirmed}, calls | refs, unsure)
            affected = set(function["affected"])
            maybe = set(function["maybe_affected"])
            for label, given_files, wanted in (
                    ("impact_files", files, affected),
                    ("impact_tests", tests, {f for f in affected if is_test(repo["language"], f)})):
                given_files = {f for f in given_files if f in known and f != function["file"]}
                counts[label].add(given_files, wanted, maybe, wanted)
        results[repo["name"]] = {"language": repo["language"], "functions": len(rows), "found": found,
                                 "counts": {k: vars(v) for k, v in counts.items()}}

    groups = {"all": list(results)}
    for name, result in results.items():
        groups.setdefault(result["language"], []).append(name)
    table = {}
    for group, names in groups.items():
        table[group] = {}
        for measure, _ in MEASURES:
            total = Count()
            for name in names:
                part = Count()
                vars(part).update(results[name]["counts"].get(measure, {}))
                total.merge(part)
            table[group][measure] = {
                "precision": total.precision(), "recall": total.recall(),
                "listed": total.tp + total.fp + total.unsure, "unjudged": total.unsure}
    summary = {"version": version, "found": sum(r["found"] for r in results.values()),
               "functions": sum(r["functions"] for r in results.values()),
               "by_group": table, "by_repository": results}
    (HERE / "results").mkdir(exist_ok=True)
    (HERE / "results" / f"accuracy-{version}.json").write_text(json.dumps(summary, indent=1) + "\n")

    order = ["all"] + [g for g in ("Go", "TS/JS", "Python", "Java") if g in groups]
    percent = lambda value: "–" if value is None else f"{100 * value:.1f}%"
    print(f"\nFunctions found: {summary['found']} of {summary['functions']}\n")
    print("| Precision / recall | " + " | ".join(order) + " |")
    print("|---|" + "---|" * len(order))
    for measure, title in MEASURES:
        cells = []
        for group in order:
            value = table[group][measure]
            cell = percent(value["precision"])
            if value["recall"] is not None:
                cell += f" / {percent(value['recall'])}"
            cells.append(cell)
        print(f"| {title} | " + " | ".join(cells) + " |")


# Performance ------------------------------------------------------------------

def peak_mb(pid):
    try:
        with open(f"/proc/{pid}/status") as status:
            return next(int(x.split()[1]) // 1024 for x in status if x.startswith("VmHWM"))
    except (OSError, StopIteration):
        return None


def perf(binary, work, repos, version):
    results = {}
    for repo in repos:
        functions = json.loads((DATASET / f"{repo['name']}.json").read_text())["functions"][:30]
        began = time.perf_counter()
        server, copy, env, home = start(binary, work, repo)
        server.call("find_symbol", {"query": "nothing_of_this_name"})
        first = time.perf_counter() - began
        times = collections.defaultdict(list)
        for function in functions:
            for tool, arguments in [
                ("find_symbol", {"query": function["name"]}),
                ("find_references", {"symbol": function["name"], "file_path": function["file"]}),
                ("analyze_impact", {"file_path": function["file"], "symbol": function["name"]}),
                ("search_codebase", {"query": function["name"]}),
                ("get_task_context", {"task": f"change how {function['name']} works"}),
            ]:
                asked = time.perf_counter()
                server.call(tool, arguments)
                times[tool].append(time.perf_counter() - asked)
        memory = peak_mb(server.p.pid)
        server.close()
        began = time.perf_counter()
        server = Server([binary, "--project", str(copy), "--watch=false"], env, copy, home / "log2")
        server.call("find_symbol", {"query": "nothing_of_this_name"})
        restart = time.perf_counter() - began
        server.close()
        results[repo["name"]] = {
            "first_answer_s": round(first, 2), "restart_s": round(restart, 2), "peak_mb": memory,
            "median_ms": {tool: round(1000 * statistics.median(t)) for tool, t in times.items()}}
        print(f"perf {repo['name']}: {results[repo['name']]}")
    machine = {"cpus": os.cpu_count(), "system": sys.platform}
    (HERE / "results").mkdir(exist_ok=True)
    (HERE / "results" / f"performance-{version}.json").write_text(
        json.dumps({"version": version, "machine": machine, "repositories": results}, indent=1) + "\n")


def main():
    stages = ["fetch", "truth", "dataset", "ask", "score", "perf"]
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("stages", nargs="*", help=f"any of {', '.join(stages)}")
    parser.add_argument("--binary", default=str(HERE.parent / "target" / "release" / "repoquiver"))
    parser.add_argument("--work", default=str(HERE / "work"), help="where clones and answers go")
    parser.add_argument("--repo", action="append", help="only this repository; may be repeated")
    options = parser.parse_args()
    chosen = options.stages or ["fetch", "ask", "score", "perf"]
    unknown = set(chosen) - set(stages)
    if unknown:
        parser.error(f"unknown stage: {', '.join(sorted(unknown))}")
    work = Path(options.work).resolve()
    (work / "repos").mkdir(parents=True, exist_ok=True)
    repos = [r for r in REPOS if not options.repo or r["name"] in options.repo]
    binary = str(Path(options.binary).resolve())
    version = ""
    if {"ask", "score", "perf"} & set(chosen):
        version = subprocess.check_output([binary, "--version"], text=True).split()[-1]
    for stage in stages:
        if stage not in chosen:
            continue
        if stage == "fetch":
            fetch(work, repos)
        elif stage == "truth":
            truth(work, repos)
        elif stage == "dataset":
            dataset(work, repos)
        elif stage == "ask":
            ask(binary, work, repos)
        elif stage == "score":
            score(work, repos, version)
        else:
            perf(binary, work, repos, version)


if __name__ == "__main__":
    main()
