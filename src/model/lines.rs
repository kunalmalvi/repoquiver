//! Where the lines of a file are and which symbols surround them, worked out
//! once. A search asks for both at every hit, which would otherwise cost the
//! size of the file each time.

use std::sync::OnceLock;

use super::{FileSnapshot, Symbol};

/// Which symbols [`FileSnapshot::tightest`] looks among. Each value must always
/// be given the same test.
#[derive(Clone, Copy, Debug)]
pub enum Around {
    Any,
    /// Those with a parent.
    Member,
    Callable,
}

/// Looking through this few symbols costs less than remembering the answers.
const FEW_SYMBOLS: usize = 64;
const NONE: u32 = u32::MAX;

#[derive(Debug, Default)]
pub struct LineCache {
    starts: OnceLock<Box<[usize]>>,
    around: [OnceLock<Box<[u32]>>; 3],
}

/// A copy starts afresh, as it may be changed.
impl Clone for LineCache {
    fn clone(&self) -> Self {
        LineCache::default()
    }
}

/// What is cached says nothing about the file that its other fields do not.
impl PartialEq for LineCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

fn span(symbol: &Symbol) -> (usize, usize) {
    let start = symbol.location.line;
    (start, symbol.location.end_line.max(start))
}

impl FileSnapshot {
    /// Line `number`, counted from 1, without its line ending; "" past the end.
    pub fn line(&self, number: usize) -> &str {
        let starts = self.cache.starts.get_or_init(|| {
            let breaks = self.content.match_indices('\n').map(|(at, _)| at + 1);
            std::iter::once(0).chain(breaks).collect()
        });
        let at = number.saturating_sub(1);
        let Some(&start) = starts.get(at) else {
            return "";
        };
        let end = starts
            .get(at + 1)
            .map_or(self.content.len(), |next| next - 1);
        self.content[start..end].trim_end_matches('\r')
    }

    /// The symbol with the fewest lines that holds `line`, among those `accept`
    /// takes; the first of equals.
    pub fn tightest(
        &self,
        among: Around,
        line: usize,
        accept: impl Fn(&Symbol) -> bool,
    ) -> Option<&Symbol> {
        if self.symbols.len() <= FEW_SYMBOLS {
            return self
                .symbols
                .iter()
                .filter(|s| {
                    let (start, end) = span(s);
                    (start..=end).contains(&line) && accept(s)
                })
                .min_by_key(|s| {
                    let (start, end) = span(s);
                    end - start
                });
        }
        let table = self.cache.around[among as usize].get_or_init(|| {
            let mut taken: Vec<(usize, usize)> = self
                .symbols
                .iter()
                .enumerate()
                .filter(|(_, s)| accept(s))
                .map(|(at, s)| (span(s).1 - span(s).0, at))
                .collect();
            // The widest first, so that tighter ones are written over them.
            taken.sort_unstable_by(|a, b| b.cmp(a));
            let last = taken.iter().map(|&(_, at)| span(&self.symbols[at]).1).max();
            let lines = self.content.len() + 1;
            let mut table = vec![NONE; last.unwrap_or(0).min(lines) + 1];
            for (_, at) in taken {
                let (start, end) = span(&self.symbols[at]);
                let end = end.min(table.len() - 1);
                if let Some(held) = table.get_mut(start..=end) {
                    held.fill(at as u32);
                }
            }
            table.into_boxed_slice()
        });
        self.symbols.get(*table.get(line)? as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Location;

    fn file(spans: &[(usize, usize)]) -> FileSnapshot {
        let symbol = |(at, &(line, end_line)): (usize, &(usize, usize))| Symbol {
            name: at.to_string(),
            location: Location {
                line,
                end_line,
                ..Location::default()
            },
            ..Symbol::default()
        };
        FileSnapshot {
            content: "x\n".repeat(1000),
            symbols: spans.iter().enumerate().map(symbol).collect(),
            ..FileSnapshot::default()
        }
    }

    #[test]
    fn many_symbols_answer_as_few_do() {
        // Nested, equal, adjacent, and overlapping spans.
        let mut spans = vec![(1, 900), (10, 50), (10, 50), (20, 30), (25, 60), (61, 61)];
        spans.extend((0..100).map(|n| (100 + n * 3, 101 + n * 3)));
        let many = file(&spans);
        let even = |s: &Symbol| s.name.parse::<usize>().is_ok_and(|n| n % 2 == 0);
        for line in 0..1002 {
            let slow = |accept: &dyn Fn(&Symbol) -> bool| {
                many.symbols
                    .iter()
                    .filter(|s| (span(s).0..=span(s).1).contains(&line) && accept(s))
                    .min_by_key(|s| span(s).1 - span(s).0)
                    .map(|s| s.name.clone())
            };
            let found = many.tightest(Around::Any, line, |_| true);
            assert_eq!(found.map(|s| s.name.clone()), slow(&|_| true), "{line}");
            let found = many.tightest(Around::Member, line, even);
            assert_eq!(found.map(|s| s.name.clone()), slow(&even), "{line}");
        }
    }

    #[test]
    fn lines_are_those_of_the_content() {
        let file = FileSnapshot {
            content: "a\n\nbc\n".to_string(),
            ..FileSnapshot::default()
        };
        let found: Vec<&str> = (0..6).map(|n| file.line(n)).collect();
        assert_eq!(found, ["a", "a", "", "bc", "", ""]);
    }
}
