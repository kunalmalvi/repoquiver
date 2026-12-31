# Benchmark: "who calls this?" and "what does changing this affect?"

800 functions, 100 sampled from each of eight open-source repositories at pinned commits, are put to RepoQuiver and compared with call graphs built by each language's own type checker.

## Run it

```bash
cargo build --release
python3 bench/run.py            # clone, ask, score, time: needs Python and git
```

The sampled functions and their true callers are committed in [`dataset/`](dataset), so no compiler is needed to check the numbers or to score another tool. To rebuild them from the source, with Go, Node and a global TypeScript 5, `pyright-langserver` and a JDK 17 or newer:

```bash
python3 bench/run.py fetch truth dataset
```

`--repo gin` limits a run to one repository, and `--work DIR` chooses where clones and answers go.

| Path | What |
|---|---|
| `repos.json` | Repositories, commits, and which files functions are sampled from |
| `truth/` | Call graph builders: `go/types`, the TypeScript compiler, Pyright, `javac` |
| `dataset/*.json` | Per function: call lines, other reference lines, lines that cannot be judged, files affected within two calls |
| `results/` | Scores and timings per release |

## Accuracy, 3.4.0

Default settings, no language server. Each cell is precision, then recall where it applies, pooled over the call lines or files of all sampled functions.

| Precision / recall | All | Go | TS/JS | Python | Java |
|---|---|---|---|---|---|
| `find_references`, confirmed calls | 99.9% / 96.7% | 99.8% / 99.5% | 100.0% / 93.1% | 99.8% / 92.6% | 100.0% / 99.7% |
| `find_references`, all calls | 90.6% / 98.3% | 93.5% / 100.0% | 88.2% / 96.0% | 92.0% / 96.8% | 91.4% / 100.0% |
| `analyze_impact`, confirmed call sites | 96.2% | 98.6% | 95.5% | 95.1% | 96.9% |
| `analyze_impact`, likely call sites | 37.0% | 0.0% | 43.5% | 77.8% | 0.0% |
| `analyze_impact`, affected files (2 hops) | 85.9% / 95.9% | 94.6% / 97.3% | 85.1% / 94.9% | 81.9% / 92.0% | 84.5% / 100.0% |
| `analyze_impact`, affected test files | 85.9% / 96.8% | 96.7% / 98.5% | 85.9% / 97.3% | 78.2% / 92.1% | 82.4% / 95.6% |

"All calls" adds the lines marked `matched by name only`. The likely row rests on few lines: 46 could be judged, and 1 of them in Go.

Timings and peak memory per repository are in [`results/performance-3.4.0.json`](results/performance-3.4.0.json). These repositories are small (under 2,000 files); the [README](../README.md#-performance) has figures for larger trees.

## What the numbers leave out

- **Lines that cannot be judged are not counted.** Calls through interfaces, and uses of the same name that the type checker cannot resolve, count neither for nor against. The committed dataset lists them as `unsure`.
- **The ground truth has gaps.** It is another program's reading of the code. On fastify the TypeScript builder does not connect calls of the factory made through `require()` or its type declarations to `fastify.js`, so correct files count as wrong: affected-file precision there is 30%, against 79 to 98% elsewhere.
- **Test dependencies are not installed.** Calls that need them to be typed fall under lines that cannot be judged.
- **Only functions the tool was asked about.** It found 792 of the 800 by name; those it missed count against recall.
- **The retrieval tools are measured separately,** from git history, by [`scripts/eval-retrieval.py`](../scripts/eval-retrieval.py).
