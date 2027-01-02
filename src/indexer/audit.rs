//! Circular dependencies in the local import graph. Edges that no import
//! statement can cycle through, `weak_imports`, are left out.

use std::collections::HashMap;

use super::{lock, Indexer};

const DEFAULT_MAX_CYCLES: usize = 25;

pub(super) struct CycleCache {
    generation: u64,
    limit: usize,
    truncated: bool,
    cycles: Vec<Vec<String>>,
}

impl Indexer {
    /// Up to `max_cycles` import cycles (0 means 25), found by depth-first
    /// search in path order. Each starts and ends with its smallest path, such
    /// as `["a.go", "b.go", "a.go"]`.
    pub fn find_import_cycles(&self, max_cycles: usize) -> Vec<Vec<String>> {
        let max_cycles = if max_cycles == 0 {
            DEFAULT_MAX_CYCLES
        } else {
            max_cycles
        };
        let snapshot = self.snapshot();
        let mut cache = lock(&self.cycle_cache);
        if let Some(cached) = cache.as_ref() {
            if cached.generation == snapshot.generation
                && (!cached.truncated || cached.limit >= max_cycles)
            {
                return cached.cycles.iter().take(max_cycles).cloned().collect();
            }
        }
        let graph: Vec<(&str, Vec<&str>)> = snapshot
            .files
            .iter()
            .map(|f| {
                let mut deps: Vec<&str> = f
                    .resolved_imports
                    .iter()
                    .zip(0..)
                    .filter(|(_, at)| f.weak_imports.binary_search(at).is_err())
                    .map(|(dependency, _)| dependency.as_str())
                    .collect();
                deps.sort_unstable();
                (f.path.as_str(), deps)
            })
            .collect();
        let cycles = cycles(&graph, max_cycles);
        *cache = Some(CycleCache {
            generation: snapshot.generation,
            limit: max_cycles,
            truncated: cycles.len() >= max_cycles,
            cycles: cycles.clone(),
        });
        cycles
    }
}

/// Work cap per SCC so dense cyclic subgraphs cannot blow up latency.
const MAX_SCC_STEPS: usize = 50_000;

/// Finds elementary import cycles using iterative Tarjan SCC decomposition
/// followed by bounded iterative Johnson enumeration, round-robin across SCCs.
/// Every returned cycle starts and ends at its smallest path and order is
/// independent of `max`.
fn cycles(graph: &[(&str, Vec<&str>)], max: usize) -> Vec<Vec<String>> {
    if max == 0 || graph.is_empty() {
        return Vec::new();
    }
    // Order nodes by path so index order equals lexicographical path order.
    let mut paths: Vec<&str> = graph.iter().map(|&(p, _)| p).collect();
    paths.sort_unstable();
    paths.dedup();
    let index_of: HashMap<&str, usize> = paths.iter().enumerate().map(|(i, &p)| (p, i)).collect();
    let n = paths.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (path, deps) in graph {
        let Some(&u) = index_of.get(path) else {
            continue;
        };
        let list = &mut adj[u];
        for dep in deps {
            if let Some(&v) = index_of.get(dep) {
                list.push(v);
            }
        }
        list.sort_unstable();
        list.dedup();
    }

    let sccs = tarjan_sccs(&adj);
    let mut active: Vec<SccCycles> = sccs
        .into_iter()
        .map(|nodes| SccCycles::new(nodes, &adj))
        .collect();

    let mut found = Vec::new();
    while found.len() < max && !active.is_empty() {
        let mut next_active = Vec::with_capacity(active.len());
        for mut scc in active {
            if found.len() >= max {
                break;
            }
            if let Some(cycle) = scc.next_cycle(&paths) {
                found.push(cycle);
                next_active.push(scc);
            }
        }
        active = next_active;
    }
    found
}

/// Iterative Tarjan SCC algorithm returning non-trivial SCCs (size > 1 or
/// self-loop), with each SCC sorted ascending and SCCs ordered by smallest node.
fn tarjan_sccs(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = adj.len();
    let mut next_index = 0usize;
    let mut indices = vec![usize::MAX; n];
    let mut lowlink = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut sccs: Vec<Vec<usize>> = Vec::new();

    for start in 0..n {
        if indices[start] != usize::MAX {
            continue;
        }
        indices[start] = next_index;
        lowlink[start] = next_index;
        next_index += 1;
        on_stack[start] = true;
        tarjan_stack.push(start);
        call_stack.push((start, 0));

        while let Some((u, edge_at)) = call_stack.last_mut() {
            let u = *u;
            if *edge_at < adj[u].len() {
                let v = adj[u][*edge_at];
                *edge_at += 1;
                if indices[v] == usize::MAX {
                    indices[v] = next_index;
                    lowlink[v] = next_index;
                    next_index += 1;
                    on_stack[v] = true;
                    tarjan_stack.push(v);
                    call_stack.push((v, 0));
                } else if on_stack[v] {
                    lowlink[u] = lowlink[u].min(indices[v]);
                }
            } else {
                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    lowlink[parent] = lowlink[parent].min(lowlink[u]);
                }
                if lowlink[u] == indices[u] {
                    let mut scc = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        scc.push(w);
                        if w == u {
                            break;
                        }
                    }
                    if scc.len() > 1 || adj[u].binary_search(&u).is_ok() {
                        scc.sort_unstable();
                        sccs.push(scc);
                    }
                }
            }
        }
    }
    sccs.sort_by_key(|scc| scc[0]);
    sccs
}

struct Frame {
    u: usize,
    next_edge: usize,
    closed: bool,
}

/// Resumable iterative Johnson elementary-cycle enumerator for one SCC.
struct SccCycles {
    /// Global node indices in ascending path order.
    nodes: Vec<usize>,
    /// Local adjacency lists (indices into `nodes`, sorted ascending).
    adj: Vec<Vec<usize>>,
    next_start: usize,
    start: usize,
    blocked: Vec<bool>,
    b_map: Vec<Vec<usize>>,
    path: Vec<usize>,
    frames: Vec<Frame>,
    steps: usize,
}

impl SccCycles {
    fn new(nodes: Vec<usize>, global_adj: &[Vec<usize>]) -> Self {
        let k = nodes.len();
        let local: HashMap<usize, usize> = nodes.iter().enumerate().map(|(i, &g)| (g, i)).collect();
        let mut adj = vec![Vec::new(); k];
        for (i, &g) in nodes.iter().enumerate() {
            for &neighbor in &global_adj[g] {
                if let Some(&j) = local.get(&neighbor) {
                    adj[i].push(j);
                }
            }
            adj[i].sort_unstable();
        }
        Self {
            nodes,
            adj,
            next_start: 0,
            start: 0,
            blocked: vec![false; k],
            b_map: vec![Vec::new(); k],
            path: Vec::new(),
            frames: Vec::new(),
            steps: 0,
        }
    }

    fn next_cycle(&mut self, paths: &[&str]) -> Option<Vec<String>> {
        while self.steps < MAX_SCC_STEPS {
            if self.frames.is_empty() {
                if self.next_start >= self.nodes.len() {
                    return None;
                }
                self.start = self.next_start;
                self.next_start += 1;
                self.blocked.fill(false);
                for list in &mut self.b_map {
                    list.clear();
                }
                self.path.clear();
                self.blocked[self.start] = true;
                self.path.push(self.start);
                self.frames.push(Frame {
                    u: self.start,
                    next_edge: 0,
                    closed: false,
                });
            }
            self.steps += 1;
            let frame = self.frames.last_mut().unwrap();
            let u = frame.u;
            if frame.next_edge < self.adj[u].len() {
                let w = self.adj[u][frame.next_edge];
                frame.next_edge += 1;
                if w < self.start {
                    continue;
                }
                if w == self.start {
                    frame.closed = true;
                    let mut cycle = Vec::with_capacity(self.path.len() + 1);
                    for &local in &self.path {
                        cycle.push(paths[self.nodes[local]].to_string());
                    }
                    cycle.push(paths[self.nodes[self.start]].to_string());
                    return Some(cycle);
                }
                if !self.blocked[w] {
                    self.blocked[w] = true;
                    self.path.push(w);
                    self.frames.push(Frame {
                        u: w,
                        next_edge: 0,
                        closed: false,
                    });
                }
            } else {
                let finished = self.frames.pop().unwrap();
                self.path.pop();
                if finished.closed {
                    unblock(finished.u, &mut self.blocked, &mut self.b_map);
                    if let Some(parent) = self.frames.last_mut() {
                        parent.closed = true;
                    }
                } else {
                    for &w in &self.adj[finished.u] {
                        if w >= self.start && !self.b_map[w].contains(&finished.u) {
                            self.b_map[w].push(finished.u);
                        }
                    }
                }
            }
        }
        None
    }
}

fn unblock(start: usize, blocked: &mut [bool], b_map: &mut [Vec<usize>]) {
    let mut stack = vec![start];
    while let Some(u) = stack.pop() {
        if blocked[u] {
            blocked[u] = false;
            stack.append(&mut b_map[u]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cycles;

    #[test]
    fn finds_both_overlapping_diamond_cycles() {
        // A <-> B and A <-> C share node A in one SCC.
        let graph = [
            ("a.ts", vec!["b.ts", "c.ts"]),
            ("b.ts", vec!["a.ts"]),
            ("c.ts", vec!["a.ts"]),
        ];
        let mut found = cycles(&graph, 10);
        found.sort();
        assert_eq!(
            found,
            vec![vec!["a.ts", "b.ts", "a.ts"], vec!["a.ts", "c.ts", "a.ts"],]
        );
    }
}
