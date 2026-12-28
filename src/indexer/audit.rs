//! Circular dependencies in the local import graph. Edges that no import
//! statement can cycle through, `weak_imports`, are left out.

use std::collections::{HashMap, HashSet};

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

/// The search keeps its own stack: long import chains must not overflow.
fn cycles(graph: &[(&str, Vec<&str>)], max: usize) -> Vec<Vec<String>> {
    let edges: HashMap<&str, &[&str]> = graph
        .iter()
        .map(|(path, deps)| (*path, deps.as_slice()))
        .collect();
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut visited: HashSet<&str> = HashSet::new();
    // The current path, each node with the edges still to follow.
    let mut stack: Vec<(&str, std::slice::Iter<&str>)> = Vec::new();
    let mut position: HashMap<&str, usize> = HashMap::new();
    let follow = |node: &str| edges.get(node).copied().unwrap_or_default().iter();

    for &(start, _) in graph {
        if found.len() >= max {
            break;
        }
        if !visited.insert(start) {
            continue;
        }
        position.insert(start, 0);
        stack.push((start, follow(start)));
        while let Some((node, pending)) = stack.last_mut() {
            let node = *node;
            let next = (found.len() < max).then(|| pending.next()).flatten();
            let Some(&next) = next else {
                stack.pop();
                position.remove(node);
                continue;
            };
            if let Some(&at) = position.get(next) {
                let cycle: Vec<&str> = stack[at..].iter().map(|(node, _)| *node).collect();
                let cycle = canonical(&cycle);
                if seen.insert(cycle.clone()) {
                    found.push(cycle);
                }
            } else if visited.insert(next) {
                position.insert(next, stack.len());
                stack.push((next, follow(next)));
            }
        }
    }
    found
}

/// The cycle rotated to start at its smallest path, which is repeated at the
/// end.
fn canonical(cycle: &[&str]) -> Vec<String> {
    let first = (0..cycle.len()).min_by_key(|&i| cycle[i]).unwrap_or(0);
    (0..=cycle.len())
        .map(|i| cycle[(first + i) % cycle.len()].to_string())
        .collect()
}
