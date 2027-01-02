//! Command-line flags with the syntax earlier releases accepted: `-name` or
//! `--name`, with the value after `=` or as the next argument. Existing
//! configs and hooks rely on it.

use std::collections::HashMap;
use std::fmt::Write;

use repoquiver::util::quote;

#[derive(Debug)]
pub struct Spec {
    name: &'static str,
    default: &'static str,
    usage: &'static str,
    boolean: bool,
}

/// A flag that takes a value.
pub const fn text(name: &'static str, default: &'static str, usage: &'static str) -> Spec {
    Spec {
        name,
        default,
        usage,
        boolean: false,
    }
}

/// A flag that is on or off; a value can only follow `=`.
pub const fn flag(name: &'static str, default: bool, usage: &'static str) -> Spec {
    Spec {
        name,
        default: if default { "true" } else { "false" },
        usage,
        boolean: true,
    }
}

/// Why parsing stopped without a result.
#[derive(Debug, PartialEq)]
pub enum Stop {
    /// `-h` or `-help` was given.
    Help,
    Invalid {
        message: String,
        /// The name of a flag that does not exist.
        undefined: Option<String>,
    },
}

fn invalid(message: String) -> Stop {
    Stop::Invalid {
        message,
        undefined: None,
    }
}

pub struct FlagSet {
    pub specs: &'static [Spec],
}

/// The values of one command line.
#[derive(Debug)]
pub struct Parsed {
    specs: &'static [Spec],
    given: HashMap<&'static str, String>,
    rest: Vec<String>,
}

impl Parsed {
    /// The arguments from the first that is not a flag onwards, none of them
    /// read.
    pub fn rest(&self) -> &[String] {
        &self.rest
    }

    /// Whether the flag was on the command line.
    pub fn given(&self, name: &str) -> bool {
        self.given.contains_key(name)
    }

    /// The value given, or the default.
    pub fn text(&self, name: &str) -> &str {
        match self.given.get(name) {
            Some(value) => value,
            None => self
                .specs
                .iter()
                .find(|s| s.name == name)
                .map_or("", |s| s.default),
        }
    }

    pub fn flag(&self, name: &str) -> bool {
        self.text(name) == "true"
    }
}

/// The boolean spellings flags have always taken.
fn boolean(value: &str) -> Option<bool> {
    match value {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

impl FlagSet {
    /// Parses up to the first argument that is not a flag, or `--`. Whatever
    /// follows is left in [`Parsed::rest`].
    pub fn parse(&self, args: &[String]) -> Result<Parsed, Stop> {
        self.parse_impl(args, false)
    }

    /// Parses flags anywhere on the command line (before or after positional
    /// arguments), stopping flag interpretation after `--`. Positional
    /// arguments are preserved in order in [`Parsed::rest`].
    pub fn parse_interspersed(&self, args: &[String]) -> Result<Parsed, Stop> {
        self.parse_impl(args, true)
    }

    fn parse_impl(&self, args: &[String], interspersed: bool) -> Result<Parsed, Stop> {
        let mut given = HashMap::new();
        let mut unread = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let Some(rest) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) else {
                unread.push(arg.clone());
                if !interspersed {
                    unread.extend(args.by_ref().cloned());
                    break;
                }
                continue;
            };
            let name = rest.strip_prefix('-').unwrap_or(rest);
            if name.is_empty() {
                unread.extend(args.by_ref().cloned()); // "--"
                break;
            }
            if name.starts_with(['-', '=']) {
                return Err(invalid(format!("bad flag syntax: {arg}")));
            }
            let (name, value) = match name.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (name, None),
            };
            let Some(spec) = self.specs.iter().find(|s| s.name == name) else {
                if name == "help" || name == "h" {
                    return Err(Stop::Help);
                }
                return Err(Stop::Invalid {
                    message: format!("flag provided but not defined: -{name}"),
                    undefined: Some(name.to_string()),
                });
            };
            let value = if spec.boolean {
                let value = value.unwrap_or("true");
                let Some(on) = boolean(value) else {
                    return Err(invalid(format!(
                        "invalid boolean value {} for -{name}: parse error",
                        quote(value)
                    )));
                };
                on.to_string()
            } else {
                match value.or_else(|| args.next().map(String::as_str)) {
                    Some(value) => value.to_string(),
                    None => return Err(invalid(format!("flag needs an argument: -{name}"))),
                }
            };
            given.insert(spec.name, value);
        }
        Ok(Parsed {
            specs: self.specs,
            given,
            rest: unread,
        })
    }

    /// The flag descriptions of the usage message.
    pub fn defaults(&self) -> String {
        let mut specs: Vec<&Spec> = self.specs.iter().collect();
        specs.sort_by_key(|s| s.name);
        let mut out = String::new();
        for spec in specs {
            let _ = write!(out, "  -{}", spec.name);
            if !spec.boolean {
                out.push_str(" string");
            }
            let _ = write!(out, "\n    \t{}", spec.usage);
            if !(spec.default.is_empty() || spec.boolean && spec.default == "false") {
                if spec.boolean {
                    let _ = write!(out, " (default {})", spec.default);
                } else {
                    let _ = write!(out, " (default {})", quote(spec.default));
                }
            }
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECS: &[Spec] = &[
        text("project", ".", "target directory"),
        flag("json", false, "output JSON"),
        flag("watch", true, "watch"),
    ];

    fn parse(words: &[&str]) -> Result<Parsed, Stop> {
        let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        FlagSet { specs: SPECS }.parse(&args)
    }

    #[test]
    fn accepts_every_spelling() {
        for words in [
            &["-project", "/p"][..],
            &["--project", "/p"],
            &["-project=/p"],
            &["--project=/p"],
            &["--project", "/x", "-project", "/p", "stray", "--nope"],
        ] {
            assert_eq!(parse(words).unwrap().text("project"), "/p", "{words:?}");
        }
        let parsed = parse(&["--watch=F", "-json", "--", "--project", "/p"]).unwrap();
        assert!(parsed.flag("json") && !parsed.flag("watch"));
        assert_eq!(parsed.text("project"), ".");
        // A boolean never takes the next argument.
        assert!(parse(&["--watch", "false"]).unwrap().flag("watch"));
        assert_eq!(
            parse(&["--project", "-json"]).unwrap().text("project"),
            "-json"
        );
    }

    #[test]
    fn reports_mistakes() {
        for (words, message) in [
            (&["--nope=1"][..], "flag provided but not defined: -nope"),
            (&["--project"], "flag needs an argument: -project"),
            (
                &["--watch=maybe"],
                "invalid boolean value \"maybe\" for -watch: parse error",
            ),
            (&["---x"], "bad flag syntax: ---x"),
        ] {
            let Err(Stop::Invalid { message: found, .. }) = parse(words) else {
                panic!("{words:?} was accepted");
            };
            assert_eq!(found, message);
        }
        assert_eq!(parse(&["-h"]).unwrap_err(), Stop::Help);
        assert_eq!(parse(&["--help"]).unwrap_err(), Stop::Help);
    }

    #[test]
    fn describes_flags_sorted() {
        assert_eq!(FlagSet { specs: SPECS }.defaults(), "  -json\n    \toutput JSON\n  -project string\n    \ttarget directory (default \".\")\n  -watch\n    \twatch (default true)\n");
    }

    #[test]
    fn parses_interspersed_flags() {
        let args: Vec<String> = [
            "retry",
            "--project",
            "/repo",
            "policy",
            "--json",
            "--",
            "--not-a-flag",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let parsed = FlagSet { specs: SPECS }.parse_interspersed(&args).unwrap();
        assert_eq!(parsed.text("project"), "/repo");
        assert!(parsed.flag("json"));
        assert_eq!(parsed.rest(), &["retry", "policy", "--not-a-flag"]);
    }
}
