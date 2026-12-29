#!/usr/bin/env python3
"""Measures whether the retrieval tools find the files a change needs.

    python3 scripts/eval-retrieval.py BINARY REPOS_DIR [--baseline OLD_BINARY]

REPOS_DIR holds git repositories. Their history is the ground truth: for each
commit that changes 1 to 8 source files, the commit message is the task, the
repository is indexed as it was at the parent commit, and the source files the
commit modified are what should be found. search_codebase, semantic_search and
get_task_context are asked over MCP, beside a ranking by plain term counts.

The repositories are only read: their .git directory is copied to a temporary
directory, and everything happens there. Needs only Python and git. Set TMPDIR
to choose where the copies go.

To keep a change from being fitted to the numbers it is judged by, tune on
some repositories and name the others with --held-out; they are reported apart.
"""

import argparse
import concurrent.futures
import importlib.util
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SOURCE_EXTENSIONS = {
    ".c", ".cc", ".cpp", ".cs", ".go", ".h", ".hpp", ".java", ".js", ".jsx",
    ".kt", ".mjs", ".cjs", ".php", ".py", ".rb", ".rs", ".swift", ".ts",
    ".tsx", ".mts", ".cts",
}
# Extensions that make a word of a commit message look like a file name.
PATH_EXTENSIONS = SOURCE_EXTENSIONS | {
    ".cfg", ".css", ".gradle", ".html", ".ini", ".json", ".lock", ".md",
    ".mod", ".rst", ".sh", ".sum", ".toml", ".txt", ".xml", ".yaml", ".yml",
}
MAX_QUERY_CHARS = 500
MIN_QUERY_WORDS = 4
MAX_CHANGED_SOURCES = 8
MAX_FILE_BYTES = 1 << 20
BUDGETS = (4000, 8000)

# Commits that are housekeeping rather than a task someone would describe.
SKIP_SUBJECT = re.compile(
    r"(?i)^(merge|revert|bump|release|prepare|publish|v?\d+\.\d+|start version)\b"
    r"|^\w+\((deps|deps-dev|release)\)"
    r"|\b(dependabot|bump(s|ed)?|release[sd]? v?\d|pre-commit|typos?|changelog"
    r"|gofmt|rustfmt|prettier|spotless|reformat)\b"
    r"|\b(update|upgrade)\s+(\w+\s+)?(dependencies|deps)\b"
)
TRAILER = re.compile(
    r"(?i)^\s*([a-z][a-z-]*-by|cc|change-id|gitorigin-revid|pr|refs?|see|fix(es|ed)?"
    r"|close[sd]?|resolve[sd]?|link)\s*(:|\s#|\shttps?:)"
)
CONVENTIONAL = re.compile(r"^\s*[\w./+-]{1,30}(\([^)]{0,60}\))?!?:\s+")
STOP_WORDS = set(
    "a an and are as at be been but by can do does for from has have how if in into "
    "is it its no not of on or so than that the their then there these this to "
    "was we were what when where which while who why will with would should "
    "could add fix use make new now all any also only via".split()
)


def git(root, *args, check=True):
    done = subprocess.run(
        ["git", "-c", "core.autocrlf=false", "-c", "core.quotepath=false",
         "-c", "advice.detachedHead=false", "-c", "core.hooksPath=" + os.devnull,
         *args],
        cwd=root, capture_output=True,
    )
    if check and done.returncode != 0:
        raise RuntimeError(f"git {args} in {root}: {done.stderr.decode(errors='replace')}")
    return done.stdout.decode(errors="replace") if done.returncode == 0 else None


def copy_repository(source, target):
    """A private repository with the history of `source`, which is not touched."""
    dot_git = source / ".git"
    if not dot_git.is_dir():
        raise RuntimeError(f"{source} has no .git directory")
    shutil.copytree(dot_git, target / ".git", symlinks=True)
    for lock in (target / ".git").glob("*.lock"):
        lock.unlink()


def extension(path):
    return os.path.splitext(path)[1].lower()


def tracked_names(root, commit):
    """The lower-cased paths, directories and file names of a tree."""
    paths, names = set(), set()
    for path in git(root, "ls-tree", "-r", "--name-only", commit).splitlines():
        lower = path.lower()
        parts = lower.split("/")
        names.add(parts[-1])
        for end in range(1, len(parts) + 1):
            paths.add("/".join(parts[:end]))
    return paths, names


def without_paths(line, paths, names):
    """The line without URLs, issue numbers, hashes and file paths."""
    line = re.sub(r"https?://\S+|\S+@\S+\.\w+", " ", line)
    # "(fixes #12, #13)" goes whole, so that no "fixes" is left behind.
    reference = r"(?:\b[\w.-]+/[\w.-]+)?(?:#|\bGH-)\d+"
    line = re.sub(
        r"(?i)\(?(?:\b(?:fix(?:es|ed)?|close[sd]?|resolve[sd]?|refs?|see|pr|issue)\b\s*:?\s*)?"
        + reference + r"(?:\s*(?:,|and)\s*" + reference + r")*\)?", " ", line)
    line = re.sub(r"\b(?=[0-9a-f]*\d)(?=[0-9a-f]*[a-f])[0-9a-f]{7,40}\b", " ", line)
    kept = []
    for word in line.split():
        bare = word.strip("()[]{}<>,.;:!?'\"`*").lower()
        bare = bare.split(":")[0]
        if not bare:
            continue
        # "e.g" and "Node.js"-like words are rare enough to lose too.
        if extension(bare) in PATH_EXTENSIONS or (bare in names and "." in bare):
            continue
        if "/" in bare:
            trimmed = bare.strip("./")
            if trimmed in paths or any(p.endswith("/" + trimmed) for p in paths):
                continue
        kept.append(word)
    return " ".join(kept)


def task_from_message(subject, body, paths, names, subject_only):
    """The commit message as a developer would ask for the change."""
    subject = without_paths(CONVENTIONAL.sub("", subject), paths, names).strip()
    lines = [subject]
    if not subject_only:
        body = re.sub(r"(?s)```.*?(```|\Z)", " ", body)
        for line in body.splitlines():
            if TRAILER.match(line) or re.match(r"^\s*-{3,}\s*$", line):
                continue
            line = re.sub(r"^\s*[*-]\s+", "", line)
            line = without_paths(CONVENTIONAL.sub("", line), paths, names).strip()
            # A squashed branch often repeats the subject.
            if line and line.lower() != subject.lower():
                lines.append(line)
    text = " ".join(" ".join(lines).split())
    if len(text) > MAX_QUERY_CHARS:
        text = text[:MAX_QUERY_CHARS].rsplit(" ", 1)[0]
    return text


def changed_hunks(root, parent, commit, paths):
    """For each file, the runs of parent lines that the commit changes. Where
    lines are only added, the lines on both sides of the insertion."""
    hunks = {}
    for path in paths:
        diff = git(root, "diff", "-U0", "--no-ext-diff", "--no-textconv", "-M",
                   parent, commit, "--", path)
        hunks[path] = [
            [int(start), int(start) + 1] if count == "0"
            else [int(start), int(start) + int(count or 1) - 1]
            for start, count in re.findall(r"(?m)^@@ -(\d+)(?:,(\d+))? \+", diff)
        ]
    return hunks


def select_commits(root, limit, subject_only):
    """The newest commits usable as tasks, newest first."""
    log = git(root, "log", "--no-merges", "--format=%H%x1f%P%x1f%s%x1f%b%x1e", "HEAD")
    selected = []
    for record in log.split("\x1e"):
        if len(selected) >= limit:
            break
        fields = record.strip("\n").split("\x1f")
        if len(fields) != 4:
            continue
        commit, parents, subject, body = fields
        if len(parents.split()) != 1 or SKIP_SUBJECT.search(subject):
            continue
        parent = parents.split()[0]
        # The oldest commit of a shallow clone has no parent to index.
        if git(root, "cat-file", "-e", parent + "^{commit}", check=False) is None:
            continue
        status = git(root, "diff-tree", "-r", "-M", "--name-status", parent, commit)
        sources, truth = 0, []
        for line in status.splitlines():
            parts = line.split("\t")
            if extension(parts[-1]) not in SOURCE_EXTENSIONS:
                continue
            sources += 1
            if parts[0] == "M" or (parts[0].startswith("R") and parts[0] != "R100"):
                truth.append(parts[1])
        if not truth or sources > MAX_CHANGED_SOURCES:
            continue
        paths, names = tracked_names(root, parent)
        task = task_from_message(subject, body, paths, names, subject_only)
        words = [w for w in re.findall(r"[A-Za-z_]{2,}", task)]
        meaningful = [w for w in words if w.lower() not in STOP_WORDS and len(w) > 2]
        if len(words) < MIN_QUERY_WORDS or len(meaningful) < 2:
            continue
        selected.append({"commit": commit, "parent": parent, "task": task,
                         "truth": sorted(truth),
                         "hunks": changed_hunks(root, parent, commit, truth)})
    return selected


def grep_ranking(root, task):
    """Tracked text files by how often the words of the task occur in them, and
    what each would cost to read."""
    words = {w for w in re.findall(r"[a-z0-9_]+", task.lower())
             if len(w) >= 3 and w not in STOP_WORDS}
    scored = []
    for path in git(root, "ls-files", "-z").split("\0"):
        file = root / path
        if not path or file.is_symlink() or not file.is_file():
            continue
        data = file.read_bytes()
        if len(data) > MAX_FILE_BYTES or b"\0" in data[:8000]:
            continue
        text = data.decode(errors="replace").lower()
        score = sum(text.count(word) for word in words)
        if score:
            scored.append((-score, path, len(text) // 4))
    scored.sort()
    return [(path, tokens) for _, path, tokens in scored]


def grep_pack(ranking, budget):
    """The whole files that fit in the budget, best first."""
    packed = []
    for path, tokens in ranking:
        if tokens <= budget:
            packed.append([path, "full", [[1, sys.maxsize]]])
            budget -= tokens
    return packed


def load_client():
    """The MCP client of the smoke test."""
    path = Path(__file__).resolve().with_name("smoke-test.py")
    spec = importlib.util.spec_from_file_location("smoke_test", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.Server


def timed(server, name, arguments, latency, key):
    started = time.perf_counter()
    text, is_error = server.call(name, arguments)
    latency[key] = (time.perf_counter() - started) * 1000
    if is_error:
        raise RuntimeError(f"{name}: {text[:500]}")
    return text


def search_paths(text):
    return re.findall(r"(?m)^\d+\. (.+?)(?: \(.*, line \d+\))?$", text)


def context_entries(text):
    """The files of a context pack: path, mode and the line ranges shown."""
    head, *sections = text.split("\n## ")
    shown = {}
    for section in sections:
        path = section.split("\n", 1)[0]
        shown[path] = [[int(a), int(b)] for a, b in
                       re.findall(r"(?m)^// \.\.\. lines (\d+)-(\d+)", section)]
    entries = []
    pattern = r"(?m)^\d+\. (.+?) \((full|excerpt|outline), ~\d+ tokens\)"
    for path, mode in re.findall(pattern, head):
        ranges = {"full": [[1, sys.maxsize]], "outline": []}.get(mode, shown.get(path, []))
        entries.append([path, mode, ranges])
    return entries


def ask(server_class, binary, root, home, task):
    """What one binary answers about the checked-out tree."""
    server = server_class(binary, root, home)
    latency = {}
    try:
        timed(server, "index_project", {}, latency, "index")
        query = {"query": task, "limit": 10}
        timed(server, "search_codebase", query, latency, "first query")
        answer = {
            "search_codebase": search_paths(
                timed(server, "search_codebase", query, latency, "search_codebase")),
            "semantic_search": search_paths(
                timed(server, "semantic_search", query, latency, "semantic_search")),
        }
        for budget in BUDGETS:
            key = f"context{budget}"
            answer[key] = context_entries(timed(
                server, "get_task_context",
                {"task": task, "max_tokens": budget}, latency, key))
    finally:
        server.close()
        shutil.rmtree(root / ".repoquiver", ignore_errors=True)
    answer["latency"] = latency
    return answer


def evaluate_repository(source, work, args, server_class):
    name = source.name
    root = work / name
    home = work / f"home-{name}"
    root.mkdir()
    home.mkdir()
    copy_repository(source, root)
    commits = select_commits(root, args.max_commits, args.query == "subject")
    for number, commit in enumerate(commits, 1):
        git(root, "checkout", "-q", "-f", commit["parent"])
        git(root, "clean", "-q", "-f", "-d", "-x")
        commit["repo"] = name
        ranking = grep_ranking(root, commit["task"])
        answers = {"grep": {
            "search": [path for path, _ in ranking[:10]],
            **{f"context{budget}": grep_pack(ranking, budget) for budget in BUDGETS},
        }}
        # Alternate which binary goes first, so neither always pays for what
        # the other has left in the disk cache.
        order = [("new", args.binary), ("old", args.baseline)]
        for label, binary in order[:: 1 if number % 2 else -1]:
            if binary:
                answers[label] = ask(server_class, binary, root, home, commit["task"])
        commit["answers"] = answers
        if number % 20 == 0:
            print(f"  {name}: {number}/{len(commits)}", file=sys.stderr, flush=True)
    return commits


def search_scores(found, truth):
    found = found[:10]
    ranks = [at for at, path in enumerate(found, 1) if path in truth]
    return (
        1.0 if ranks and ranks[0] <= 5 else 0.0,
        len(ranks) / len(truth),
        1.0 / ranks[0] if ranks else 0.0,
    )


def context_scores(entries, commit):
    truth = set(commit["truth"])
    included = {path for path, _, _ in entries}
    with_code = {path for path, mode, _ in entries if mode != "outline"}
    ranges = {path: found for path, _, found in entries}
    hunks = [(path, hunk) for path, found in commit["hunks"].items() for hunk in found]
    seen = sum(
        any(first <= end and start <= last for start, end in ranges.get(path, []))
        for path, (first, last) in hunks)
    return (
        len(included & truth) / len(truth),
        len(with_code & truth) / len(truth),
        1.0 if included & truth else 0.0,
        seen / len(hunks) if hunks else 0.0,
    )


def mean_columns(rows):
    return [statistics.fmean(column) for column in zip(*rows)]


def rows_for(commits, labels):
    for label in labels:
        if label == "grep":
            yield "grep term count", label, "search"
        else:
            yield f"{label} search_codebase", label, "search_codebase"
            yield f"{label} semantic_search", label, "semantic_search"


def print_group(title, commits, labels):
    if not commits:
        return
    truth_files = sum(len(c["truth"]) for c in commits) / len(commits)
    print(f"\n== {title}: {len(commits)} commits, {truth_files:.1f} files to find each ==")
    print(f"{'ranked results':<28}{'hit@5':>8}{'recall@10':>11}{'MRR':>8}")
    for row, label, tool in rows_for(commits, labels):
        hit, recall, mrr = mean_columns(
            search_scores(c["answers"][label][tool], c["truth"]) for c in commits)
        print(f"{row:<28}{hit:8.3f}{recall:11.3f}{mrr:8.3f}")
    header = "".join(f"{f'{kind}@{budget // 1000}k':>11}"
                     for budget in BUDGETS for kind in ("recall", "code", "hit", "hunks"))
    print(f"{'get_task_context':<28}{header}")
    for label in labels:
        cells = []
        for budget in BUDGETS:
            cells += mean_columns(
                context_scores(c["answers"][label][f"context{budget}"], c)
                for c in commits)
        print(f"{label:<28}" + "".join(f"{value:11.3f}" for value in cells))


def print_latency(commits, labels):
    labels = [label for label in labels if label != "grep"]
    keys = ["index", "first query", "search_codebase", "semantic_search",
            *(f"context{budget}" for budget in BUDGETS)]
    print(f"\n== latency in ms, median / 90th percentile ==")
    print(f"{'':<20}" + "".join(f"{label:>20}" for label in labels))
    for key in keys:
        cells = []
        for label in labels:
            values = sorted(c["answers"][label]["latency"][key] for c in commits)
            p90 = values[min(len(values) - 1, len(values) * 9 // 10)]
            cells.append(f"{statistics.median(values):9.1f} / {p90:7.1f}")
        print(f"{key:<20}" + "".join(f"{cell:>20}" for cell in cells))


def report(commits, args):
    labels = ["grep"] + (["old"] if args.baseline else []) + ["new"]
    held_out = [name for name in args.held_out.split(",") if name]
    names = sorted({c["repo"] for c in commits})
    print("recall: share of the changed files listed. code: share shown in full or in"
          " excerpts.\nhit: any one of them listed. hunks: share of the changed places whose"
          " lines are shown.")
    if args.baseline:
        print(f"old = {args.baseline}\nnew = {args.binary}")
    for name in names:
        print_group(name, [c for c in commits if c["repo"] == name], labels)
    if held_out:
        print_group("development", [c for c in commits if c["repo"] not in held_out], labels)
        print_group("held out", [c for c in commits if c["repo"] in held_out], labels)
    print_group("all", commits, labels)
    print_latency(commits, labels)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("binary", help="the repoquiver binary to measure")
    parser.add_argument("repositories", help="a directory of git repositories")
    parser.add_argument("--baseline", help="a second binary to compare with")
    parser.add_argument("--held-out", default="", help="comma-separated names reported apart")
    parser.add_argument("--only", default="", help="comma-separated names to evaluate")
    parser.add_argument("--max-commits", type=int, default=100, help="per repository")
    parser.add_argument("--query", choices=["message", "subject"], default="message",
                        help="ask with the whole commit message or its first line")
    parser.add_argument("--jobs", type=int, default=1,
                        help="repositories evaluated at once; use 1 to compare latency")
    parser.add_argument("--json", help="also write every task and answer to this file")
    args = parser.parse_args()
    args.binary = str(Path(args.binary).resolve())
    if args.baseline:
        args.baseline = str(Path(args.baseline).resolve())

    only = {name for name in args.only.split(",") if name}
    sources = sorted(
        path for path in Path(args.repositories).resolve().iterdir()
        if (path / ".git").is_dir() and (not only or path.name in only)
    )
    if not sources:
        sys.exit("no git repositories found")
    server_class = load_client()
    with tempfile.TemporaryDirectory(prefix="eval-", ignore_cleanup_errors=True) as temp:
        work = Path(temp).resolve()
        with concurrent.futures.ThreadPoolExecutor(max(1, args.jobs)) as pool:
            done = pool.map(
                lambda source: evaluate_repository(source, work, args, server_class), sources)
            commits = [commit for found in done for commit in found]
    if args.json:
        Path(args.json).write_text(json.dumps(commits), encoding="utf-8")
    report(commits, args)


if __name__ == "__main__":
    main()
