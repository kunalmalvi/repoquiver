//! Updating the server entry a config file already has, without losing what the
//! user added to it.

use super::json::{Map, Value};

/// The file name of a command, lower-cased and without `.exe`. Both kinds of
/// separator count, as a config file may come from another system.
fn program(command: &str) -> String {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Whether a command runs RepoQuiver: the installed binary, a release asset such
/// as `repoquiver-2.1.0-linux-amd64`, or the binary that is running now.
fn is_repoquiver(command: &str, ours: &str) -> bool {
    let name = program(command);
    command == ours
        || name == "repoquiver"
        || name == program(ours)
        || name
            .strip_prefix("repoquiver-")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// The entry `init --transport http` of versions before 2.0.0 wrote.
fn is_old_http_entry(entry: &Map) -> bool {
    entry.keys().all(|key| key == "type" || key == "url")
        && entry.get("type").and_then(Value::as_str) == Some("http")
        && entry
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| url.ends_with("/mcp"))
}

/// Points `--project` at `root`, keeping every other argument. Returns the new
/// arguments, the directory it replaced, and the arguments that are the user's.
fn merge_args(old: &[&str], root: &str) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut args = Vec::new();
    let mut extra = Vec::new();
    let mut replaced = None;
    let mut found = false;
    let mut flags = true;
    let mut rest = old.iter();
    while let Some(&arg) = rest.next() {
        let inline = ["--project=", "-project="]
            .into_iter()
            .find_map(|flag| arg.strip_prefix(flag).map(|value| (flag, value)));
        if flags && (arg == "--project" || arg == "-project") {
            found = true;
            args.push(arg.to_string());
            args.push(root.to_string());
            replaced = rest.next().filter(|&&value| value != root).copied();
        } else if let Some((flag, value)) = inline.filter(|_| flags) {
            found = true;
            args.push(format!("{flag}{root}"));
            replaced = Some(value).filter(|&value| value != root);
        } else {
            flags &= arg != "--";
            args.push(arg.to_string());
            extra.push(arg.to_string());
        }
    }
    if !found {
        let at = usize::from(args.first().is_some_and(|first| first == "serve"));
        args.splice(at..at, ["--project".to_string(), root.to_string()]);
    }
    (args, replaced.map(str::to_string), extra)
}

/// The entry to write in place of `existing`, or `None` to leave it as it is,
/// and what the user should be told about either.
pub(super) fn merge(existing: &Value, ours: &Map) -> (Option<Map>, Vec<String>) {
    let keep = |why: String| {
        let note = format!(
            "left your repoquiver entry unchanged ({why}); delete it and run init again to replace it"
        );
        (None, vec![note])
    };
    let existing = match existing {
        Value::Null => return (Some(ours.clone()), Vec::new()),
        Value::Object(map) if map.is_empty() => return (Some(ours.clone()), Vec::new()),
        Value::Object(map) => map,
        _ => return keep("it is not an object".to_string()),
    };
    let new_command = ours
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let old_command = match existing.get("command") {
        Some(command) => match command.as_str() {
            Some(command) if is_repoquiver(command, new_command) => Some(command),
            Some(command) => return keep(format!("it runs {command}")),
            None => return keep("its command is not a string".to_string()),
        },
        None if is_old_http_entry(existing) => {
            let note = "replaced the HTTP entry; the http transport was removed in 2.0.0";
            return (Some(ours.clone()), vec![note.to_string()]);
        }
        // Not printed, as a URL can carry a token.
        None if existing.contains_key("url") => return keep("it connects to a URL".to_string()),
        None => None,
    };

    let mut merged = existing.clone();
    let mut notes = Vec::new();
    let mut yours = Vec::new();
    if let Some(old) = old_command.filter(|&old| old != new_command) {
        notes.push(format!("changed the command from {old} to {new_command}"));
    }
    merged.insert("command".to_string(), Value::from(new_command));

    let new_args = ours
        .get("args")
        .and_then(Value::as_array)
        .unwrap_or_default();
    let root = new_args.get(1).and_then(Value::as_str).unwrap_or_default();
    let old_args = match existing.get("args") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(Value::as_str).collect(),
        Some(_) => None,
    };
    match old_args {
        Some(old) if !old.is_empty() => {
            let (args, replaced, extra) = merge_args(&old, root);
            if let Some(replaced) = replaced {
                notes.push(format!("changed --project from {replaced} to {root}"));
            }
            yours.extend(extra);
            let args = args.into_iter().map(Value::String).collect();
            merged.insert("args".to_string(), Value::Array(args));
        }
        other => {
            if other.is_none() {
                notes.push("replaced args, which were not a list of strings".to_string());
            }
            merged.insert("args".to_string(), Value::Array(new_args.to_vec()));
        }
    }

    let new_env = ours.get("env").and_then(Value::as_object);
    let mut env = match existing.get("env") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(env)) => env.clone(),
        Some(_) => {
            notes.push("replaced env, which was not an object".to_string());
            Map::new()
        }
    };
    for (key, value) in &env {
        let managed = match new_env.and_then(|new| new.get(key)) {
            // Turning the watcher off is the user's choice, and stays.
            Some(new) => key != "WATCH" || new == value,
            None => false,
        };
        if !managed {
            yours.push(match value.as_str() {
                // Only the settings of RepoQuiver are safe to print: other
                // variables may hold secrets.
                Some(value) if key == "WATCH" || key.starts_with("REPOQUIVER_") => {
                    format!("{key}={value}")
                }
                _ => key.clone(),
            });
        }
    }
    for (key, value) in new_env.into_iter().flatten() {
        match env.get(key) {
            Some(old) if old == value || key == "WATCH" => continue,
            Some(old) => {
                let old = old.as_str().unwrap_or("a value that is not a string");
                let new = value.as_str().unwrap_or_default();
                notes.push(format!("changed {key} from {old} to {new}"));
            }
            None => {}
        }
        env.insert(key.clone(), value.clone());
    }
    merged.insert("env".to_string(), Value::Object(env));

    let stdio = Value::from("stdio");
    yours.extend(
        existing
            .iter()
            .filter(|&(key, value)| match key.as_str() {
                "command" | "args" | "env" => false,
                "type" => *value != stdio,
                _ => true,
            })
            .map(|(key, _)| key.clone()),
    );
    if !yours.is_empty() {
        notes.push(format!("kept your settings: {}", yours.join(", ")));
    }
    (Some(merged), notes)
}
