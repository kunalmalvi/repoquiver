use std::sync::Arc;
use std::thread;

use chrono::SecondsFormat;

use super::*;

fn manager(root: &Path) -> SessionManager {
    SessionManager::new(root).unwrap()
}

/// Written by the Go server (v1.8.2), byte for byte.
const GO_SESSION: &str = r#"{
  "id": "1798404814-146b4d0b4716a2708ec7dfea",
  "project_id": "demo \u003c\u0026\u003e project",
  "messages": [
    {
      "role": "user",
      "content": "fix the \u003clogin\u003e bug \u0026 \u2028 café \"q\" \t\n done \u0007",
      "time": "2026-12-27T20:53:34.267060899Z"
    },
    {
      "role": "assistant",
      "content": "noted",
      "time": "2026-12-27T20:53:34.27098415Z"
    }
  ],
  "created_at": "2026-12-27T20:53:34.26003635Z",
  "updated_at": "2026-12-27T20:53:34.270984398Z",
  "metadata": {}
}"#;

const GO_EMPTY_SESSION: &str = r#"{
  "id": "1798404814-7bc79b71496ac1fc2f23c5f9",
  "project_id": "/projects/sandbox/.scratch/tmp/infra-gen/proj",
  "messages": [],
  "created_at": "2026-12-27T20:53:34.273449136Z",
  "updated_at": "2026-12-27T20:53:34.273449136Z",
  "metadata": {}
}"#;

#[test]
fn sessions_written_by_go_load_and_round_trip_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let dir = datadir::ensure(root.path(), &["sessions"]).unwrap();
    let ids = [
        "1798404814-146b4d0b4716a2708ec7dfea",
        "1798404814-7bc79b71496ac1fc2f23c5f9",
    ];
    for (id, text) in ids.iter().zip([GO_SESSION, GO_EMPTY_SESSION]) {
        fs::write(dir.join(format!("{id}.json")), text).unwrap();
    }
    let manager = manager(root.path());

    let listed = manager.list_sessions();
    assert_eq!(
        listed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        [ids[1], ids[0]]
    );
    let session = manager.get_session(ids[0]).unwrap();
    assert_eq!(session.project_id, "demo <&> project");
    assert_eq!(
        session.messages[0].content,
        "fix the <login> bug & \u{2028} café \"q\" \t\n done \u{7}"
    );
    assert_eq!(
        session
            .created_at
            .to_rfc3339_opts(SecondsFormat::Secs, true),
        "2026-12-27T20:53:34Z"
    );
    for (id, text) in ids.iter().zip([GO_SESSION, GO_EMPTY_SESSION]) {
        let session = manager.get_session(id).unwrap();
        manager.save_session(&session).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(format!("{id}.json"))).unwrap(),
            text
        );
    }
}

#[test]
fn offsets_nulls_and_missing_fields_are_accepted() {
    let root = tempfile::tempdir().unwrap();
    let dir = datadir::ensure(root.path(), &["sessions"]).unwrap();
    fs::write(
        dir.join("a.json"),
        r#"{"id":"a","messages":null,"metadata":{"z":1,"a":[1.50]},"extra":true,
            "created_at":"2024-03-01T09:00:00+05:30","updated_at":null}"#,
    )
    .unwrap();
    let session = manager(root.path()).get_session("a").unwrap();
    assert!(session.messages.is_empty() && session.project_id.is_empty());
    assert_eq!(
        session.created_at.format("%Y-%m-%d %H:%M").to_string(),
        "2024-03-01 09:00"
    );
    assert_eq!(session.updated_at, zero_time());
    let json = go_json(&session).unwrap();
    assert!(
        json.contains("\"created_at\": \"2024-03-01T09:00:00+05:30\""),
        "{json}"
    );
    assert!(
        json.contains("\"updated_at\": \"0001-01-01T00:00:00Z\""),
        "{json}"
    );
    assert!(
        json.contains("\"a\": [\n      1.50\n    ],\n    \"z\": 1"),
        "{json}"
    );
}

#[test]
fn sessions_persist_across_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let first = manager(root.path());
    let empty = first.create_session("project").unwrap();
    let with_messages = first.create_session("project").unwrap();
    first
        .add_message(&with_messages.id, "user", "remember the login bug")
        .unwrap();
    first
        .add_message(&with_messages.id, "assistant", "noted")
        .unwrap();

    let reloaded = manager(root.path());
    assert!(
        reloaded.get_session(&empty.id).is_some(),
        "an empty session must survive"
    );
    let messages = reloaded.get_messages(&with_messages.id);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].content, "remember the login bug");
    assert_eq!(messages[1].role, "assistant");
    let listed = reloaded.list_sessions();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, with_messages.id);
}

#[test]
fn new_sessions_have_go_style_ids_and_defaults() {
    let root = tempfile::tempdir().unwrap();
    let manager = manager(root.path());
    let session = manager.create_session("  ").unwrap();
    assert_eq!(session.project_id, "default");
    let (seconds, random) = session.id.split_once('-').unwrap();
    assert!(seconds.parse::<i64>().unwrap() > 0);
    assert_eq!(random.len(), 24);
    assert!(random.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(manager.create_session("p").unwrap().id, session.id);
}

#[test]
fn add_message_is_validated() {
    let root = tempfile::tempdir().unwrap();
    let manager = manager(root.path());
    let created = manager.create_session("p").unwrap();
    let error = |id: &str, role: &str, content: &str| {
        manager
            .add_message(id, role, content)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error(&created.id, "system", "x"),
        "role must be 'user' or 'assistant'"
    );
    assert_eq!(
        error(&created.id, "user", &"x".repeat(MAX_MESSAGE_BYTES + 1)),
        "message is 262145 bytes; the limit is 262144"
    );
    assert_eq!(error("missing", "user", "x"), "session not found: missing");
    assert_eq!(
        error("../escape", "user", "x"),
        "session not found: ../escape"
    );
}

#[test]
fn concurrent_messages_are_all_kept() {
    let root = tempfile::tempdir().unwrap();
    let shared = Arc::new(manager(root.path()));
    let id = shared.create_session("p").unwrap().id;
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let (manager, id) = (shared.clone(), id.clone());
            thread::spawn(move || {
                for _ in 0..10 {
                    manager.add_message(&id, "user", "message").unwrap();
                    manager.list_sessions();
                }
            })
        })
        .collect();
    workers.into_iter().for_each(|w| w.join().unwrap());
    assert_eq!(manager(root.path()).get_messages(&id).len(), 80);
}

/// Two managers on one directory stand in for two processes, such as a running
/// server and the `sync` hook.
#[test]
fn managers_sharing_a_directory_keep_every_message() {
    let root = tempfile::tempdir().unwrap();
    let server = Arc::new(manager(root.path()));
    let created = server.create_session("p").unwrap();
    let hook = Arc::new(manager(root.path()));
    hook.add_message(&created.id, "assistant", "hook note")
        .unwrap();
    assert_eq!(
        server.get_messages(&created.id).len(),
        1,
        "a read must see other writes"
    );
    hook.add_message(&created.id, "assistant", "second note")
        .unwrap();
    server.add_message(&created.id, "user", "reply").unwrap();
    let got = hook.get_messages(&created.id);
    assert_eq!(got.len(), 3);
    assert_eq!(got[1].content, "second note");

    let workers: Vec<_> = [server.clone(), hook.clone()]
        .into_iter()
        .map(|manager| {
            let id = created.id.clone();
            thread::spawn(move || {
                for _ in 0..40 {
                    manager.add_message(&id, "user", "concurrent").unwrap();
                }
            })
        })
        .collect();
    workers.into_iter().for_each(|w| w.join().unwrap());
    assert_eq!(server.get_messages(&created.id).len(), 83);

    let other = hook.create_session("p").unwrap();
    assert_eq!(server.list_sessions().len(), 2);
    hook.delete_session(&other.id).unwrap();
    assert!(server.get_session(&other.id).is_none());
    assert_eq!(server.list_sessions_by_project("p").len(), 1);
}

#[test]
fn corrupt_or_forged_session_files_are_ignored() {
    let root = tempfile::tempdir().unwrap();
    manager(root.path());
    let dir = root.path().join(datadir::NAME).join("sessions");
    fs::write(dir.join("broken.json"), "{not json").unwrap();
    fs::write(
        dir.join("forged.json"),
        r#"{"id":"../escape","messages":[]}"#,
    )
    .unwrap();
    fs::write(dir.join(".json"), "{}").unwrap();
    fs::write(dir.join("list.json"), "[]").unwrap();
    fs::create_dir(dir.join("folder.json")).unwrap();
    assert!(manager(root.path()).list_sessions().is_empty());
}

#[test]
fn a_damaged_file_keeps_the_cached_copy() {
    let root = tempfile::tempdir().unwrap();
    let manager = manager(root.path());
    let id = manager.create_session("p").unwrap().id;
    fs::write(manager.file_path(&id), "{half").unwrap();
    assert!(manager.get_session(&id).is_some());
    assert_eq!(manager.list_sessions().len(), 1);
    let error = manager
        .add_message(&id, "user", "x")
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(&format!("failed to read session {id}: failed to decode: ")));
}

#[test]
fn delete_session_removes_the_file() {
    let root = tempfile::tempdir().unwrap();
    let first = manager(root.path());
    let id = first.create_session("p").unwrap().id;
    first.delete_session(&id).unwrap();
    assert!(manager(root.path()).get_session(&id).is_none());
    let error = first.delete_session(&id).unwrap_err().to_string();
    assert_eq!(error, format!("session not found: {id}"));
}

#[test]
fn the_data_directory_is_gitignored() {
    let root = tempfile::tempdir().unwrap();
    manager(root.path());
    let ignore = fs::read_to_string(root.path().join(datadir::NAME).join(".gitignore")).unwrap();
    assert!(ignore.ends_with("\n*\n"));
}
