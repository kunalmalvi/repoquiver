//! Lenient reading of tool arguments, which clients send with varying types.

use serde_json::Value;

use crate::error::invalid_input;

/// The arguments of a tool call.
pub type Args = serde_json::Map<String, Value>;

/// Every field must be a string that is not blank.
pub(super) fn require(args: &Args, fields: &[&str]) -> Result<(), String> {
    let missing = fields.iter().find(|field| {
        args.get(**field)
            .and_then(Value::as_str)
            .is_none_or(|text| text.trim().is_empty())
    });
    match missing {
        Some(field) => Err(invalid_input(field, "is required").to_string()),
        None => Ok(()),
    }
}

/// The argument exactly as sent, or "".
pub(super) fn raw<'a>(args: &'a Args, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The trimmed argument, or `default` when it is absent or blank.
pub(super) fn string<'a>(args: &'a Args, key: &str, default: &'a str) -> &'a str {
    match raw(args, key).trim() {
        "" => default,
        text => text,
    }
}

/// The items of a comma-separated string, or of the array that some clients
/// send instead.
pub(super) fn list(args: &Args, key: &str) -> Vec<String> {
    let items: Vec<&str> = match args.get(key) {
        Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).collect(),
        _ => raw(args, key).split(',').collect(),
    };
    items
        .into_iter()
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

/// A number, or a string starting with one.
pub(super) fn int(args: &Args, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(number)) => number.as_f64().map_or(i64::MIN, |f| {
            // Out of range becomes the minimum, as it did before.
            const LIMIT: f64 = 9.223_372_036_854_776e18;
            if (-LIMIT..LIMIT).contains(&f) {
                f as i64
            } else {
                i64::MIN
            }
        }),
        Some(Value::String(text)) => leading_int(text).unwrap_or(default),
        _ => default,
    }
}

fn leading_int(text: &str) -> Option<i64> {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() && c != '\n');
    let sign = usize::from(text.starts_with(['+', '-']));
    let digits = text[sign..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len() - sign);
    text[..sign + digits].parse().ok()
}

/// The `max` of a number with no ceiling of its own: as much as is asked for,
/// and small enough that sums of it do not overflow.
pub(super) const ANY: usize = u32::MAX as usize;

/// An integer argument within `min..=max`; zero and absent mean `default`.
pub(super) fn bounded(args: &Args, key: &str, default: usize, min: usize, max: usize) -> usize {
    let value = match int(args, key, default as i64) {
        0 => default as i64,
        value => value,
    };
    usize::try_from(value).map_or(min, |v| v.clamp(min, max))
}

/// A boolean, or one of the usual words for it.
pub(super) fn flag(args: &Args, key: &str, default: bool) -> bool {
    match args.get(key) {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => match text.to_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => default,
        },
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn lenient_values() {
        let Value::Object(args) = json!({
            "n": 2.9, "s": " +3x", "bad": "\n3", "huge": 1e300, "zero": 0, "neg": " -3",
            "yes": "YES", "text": "  a  ", "blank": "  "
        }) else {
            unreachable!()
        };
        assert_eq!(int(&args, "n", 9), 2);
        assert_eq!(int(&args, "s", 9), 3);
        assert_eq!(int(&args, "bad", 9), 9);
        assert_eq!(bounded(&args, "huge", 50, 1, 100), 1);
        assert_eq!(bounded(&args, "zero", 50, 1, 100), 50);
        assert_eq!(bounded(&args, "neg", 50, 1, 100), 1);
        assert!(flag(&args, "yes", false));
        assert_eq!(string(&args, "text", ""), "a");
        assert_eq!(string(&args, "blank", "d"), "d");
        assert_eq!(
            require(&args, &["text", "blank"]),
            Err("INVALID_INPUT: invalid blank: is required".to_string())
        );
    }
}
