//! How many tokens a model is likely to see in a piece of text.
//!
//! No model's tokenizer is used. Text is read as the units tokenizers tend to
//! split it into (words, digit groups, punctuation, line breaks), and each is
//! given a weight fitted to OpenAI's `o200k_base` and `cl100k_base` on source
//! code in a dozen languages. On files held out from the fit the mean error is
//! about 5%. Other models' tokenizers differ, so budgets remain estimates.

/// Costs are counted in thousandths of a token.
const TOKEN: usize = 1000;
const WORD: usize = 892;
/// Each letter of a word beyond the fifth.
const LONG_WORD_LETTER: usize = 79;
const DIGIT_GROUP: usize = 1458;
const PUNCTUATION: usize = 541;
const LINE_BREAK: usize = 1537;
/// Two or more spaces or tabs; a single space joins the word after it.
const GAP: usize = 1319;
const ACCENTED_LETTER: usize = 400;
/// A letter of another alphabet.
const LETTER: usize = 280;
/// A Chinese, Japanese or Korean character.
const WIDE: usize = 750;
const SYMBOL: usize = TOKEN;
const PICTOGRAPH: usize = 2 * TOKEN;

/// The longest run read as one unit, which bounds how far a truncation can
/// fall short of its budget.
const MAX_WORD: usize = 32;
const MAX_DIGITS: usize = 9;
const MAX_REPEAT: usize = 64;
const MAX_BLANK: usize = 128;

pub fn estimate_tokens(content: &str) -> usize {
    let mut total = 0;
    for (_, cost) in Units::new(content) {
        total += cost;
    }
    total.div_ceil(TOKEN)
}

/// The length in bytes of the longest prefix, ending between two units, that is
/// estimated at no more than `max_tokens`.
pub(crate) fn prefix_within(content: &str, max_tokens: usize) -> usize {
    let budget = max_tokens.saturating_mul(TOKEN);
    let mut total = 0usize;
    let mut fitting = 0;
    for (end, cost) in Units::new(content) {
        total += cost;
        if total > budget {
            break;
        }
        fitting = end;
    }
    fitting
}

/// The units of a text, each as the offset at which it ends and its cost.
struct Units<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Units<'a> {
    fn new(text: &'a str) -> Self {
        Units { text, at: 0 }
    }

    /// The end of the run of at most `limit` bytes from `from` that satisfy
    /// `wanted`.
    fn run(&self, from: usize, limit: usize, wanted: impl Fn(u8) -> bool) -> usize {
        let bytes = self.text.as_bytes();
        let limit = bytes.len().min(from.saturating_add(limit));
        (from..limit)
            .find(|&at| !wanted(bytes[at]))
            .unwrap_or(limit)
    }

    /// The end of the word starting here, and its letters and accented letters.
    fn word(&self) -> (usize, usize, usize) {
        let start = self.at;
        let mut end = self.run(start, MAX_WORD, |b| b.is_ascii_uppercase());
        // In `HTTPServer` the last capital starts the next word.
        let lower_follows = self
            .text
            .as_bytes()
            .get(end)
            .is_some_and(u8::is_ascii_lowercase);
        if lower_follows && end - start > 1 {
            return (end - 1, end - 1 - start, 0);
        }
        let mut letters = end - start;
        let mut accented = 0;
        for next in self.text[end..].chars() {
            let accent = is_accented(next);
            if letters >= MAX_WORD || !(accent || next.is_ascii_lowercase()) {
                break;
            }
            end += next.len_utf8();
            letters += 1;
            accented += usize::from(accent);
        }
        (end, letters, accented)
    }
}

fn is_accented(c: char) -> bool {
    matches!(c, '\u{c0}'..='\u{24f}' if c != '×' && c != '÷')
}

fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

impl Iterator for Units<'_> {
    type Item = (usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        let start = self.at;
        let first = self.text.get(start..)?.chars().next()?;
        let (end, cost) = if first.is_ascii_alphabetic() || is_accented(first) {
            let (end, letters, accented) = self.word();
            let long = letters.saturating_sub(5);
            (
                end,
                WORD + long * LONG_WORD_LETTER + accented * ACCENTED_LETTER,
            )
        } else if first.is_ascii_digit() {
            let end = self.run(start, MAX_DIGITS, |b| b.is_ascii_digit());
            (end, (end - start).div_ceil(3) * DIGIT_GROUP)
        } else if first.is_ascii() && is_blank(first as u8) {
            let end = self.run(start, MAX_BLANK, is_blank);
            let cost = if self.text.as_bytes()[start..end].contains(&b'\n') {
                LINE_BREAK
            } else if end - start > 1 {
                GAP
            } else {
                0
            };
            (end, cost)
        } else if first.is_ascii() {
            let end = self.run(start, MAX_REPEAT, |b| b == first as u8);
            let length = end - start;
            // Tokenizers know long runs of `=`, `-` and the like.
            let units = if length > 2 {
                length.div_ceil(8)
            } else {
                length
            };
            (end, units * PUNCTUATION)
        } else {
            let cost = match first {
                '\u{3000}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' => WIDE,
                '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3fffd}' => WIDE,
                '\u{1f000}'.. => PICTOGRAPH,
                c if c.is_alphabetic() => LETTER,
                _ => SYMBOL,
            };
            (start + first.len_utf8(), cost)
        };
        self.at = end;
        Some((end, cost))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_units() {
        for (text, tokens) in [
            ("", 0),
            (" ", 0),
            ("a", 1),
            ("héllo", 2),
            ("func Save(id string) error {\n", 8),
            ("==================================================", 4),
        ] {
            assert_eq!(estimate_tokens(text), tokens, "{text:?}");
        }
    }

    /// Against the average of the two reference tokenizers, within a third.
    #[test]
    fn stays_near_real_tokenizers() {
        for (text, real) in [
            ("The function checks the changes and saves the results to the database for further processing. ", 17),
            ("这个函数检查更改并将结果保存到数据库中以便进一步处理。", 20),
            ("    if err != nil {\n        return nil, fmt.Errorf(\"read %s: %w\", path, err)\n    }\n", 29),
        ] {
            let estimated = estimate_tokens(text);
            assert!(
                estimated * 3 >= real * 2 && estimated * 3 <= real * 4,
                "{text:?}: {estimated} against {real}"
            );
        }
    }

    #[test]
    fn a_prefix_fits_its_budget() {
        let texts = [
            "a".repeat(10_000),
            "7".repeat(10_000),
            "x = 1\n".repeat(500),
            "é日🚀 — ".repeat(500),
            " ".repeat(5_000),
        ];
        for text in &texts {
            for budget in [0, 1, 2, 7, 100, 100_000] {
                let prefix = &text[..prefix_within(text, budget)];
                assert!(estimate_tokens(prefix) <= budget);
                // Nothing that fits is left behind, to within one unit.
                if prefix.len() < text.len() {
                    assert!(estimate_tokens(prefix) + 6 >= budget, "{budget}");
                }
            }
        }
    }
}
