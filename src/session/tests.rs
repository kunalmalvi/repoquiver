use std::sync::Arc;
use std::thread;

use chrono::SecondsFormat;

use super::*;

fn manager(root: &Path) -> SessionManager {
    SessionManager::new(root).unwrap()
}

fn stored(root: &Path, id: &str) -> PathBuf {
    root.join(datadir::NAME)
        .join("sessions")
        .join(format!("{id}.json"))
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
    fs::write(stored(root.path(), &id), "{half").unwrap();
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

fn small(root: &Path, limit: u64) -> SessionManager {
    let mut manager = manager(root);
    manager.set_limit(limit);
    manager
}

#[test]
fn a_message_past_the_limit_is_refused_and_the_session_stays_readable() {
    let root = tempfile::tempdir().unwrap();
    let first = small(root.path(), 4096);
    let id = first.create_session("p").unwrap().id;
    // Escaped as six bytes each, which the limit has to count.
    let content = "<".repeat(200);
    let mut kept = 0;
    let error = loop {
        match first.add_message(&id, "user", &content) {
            Ok(()) => kept += 1,
            Err(error) => break error,
        }
        assert!(kept < 10, "the limit is not applied");
    };
    assert!(error.is::<SessionFull>(), "{error}");
    assert!(error.to_string().contains("is full"), "{error}");
    assert!(kept > 0);
    let size = fs::metadata(stored(root.path(), &id)).unwrap().len();
    assert!(size <= 4096, "{size}");

    let reloaded = small(root.path(), 4096);
    assert_eq!(reloaded.get_messages(&id).len(), kept);
    assert_eq!(reloaded.list_sessions().len(), 1);
}

#[test]
fn an_oversized_file_is_still_shown() {
    let root = tempfile::tempdir().unwrap();
    let id = {
        let manager = manager(root.path());
        let id = manager.create_session("p").unwrap().id;
        for _ in 0..7 {
            let content = "x".repeat(MAX_MESSAGE_BYTES);
            manager.add_message(&id, "user", &content).unwrap();
        }
        id
    };
    let size = fs::metadata(stored(root.path(), &id)).unwrap().len();

    // Larger than may be written, as earlier releases left them.
    let oversized = small(root.path(), size - 100);
    assert_eq!(oversized.list_sessions().len(), 1);
    assert_eq!(oversized.get_messages(&id).len(), 7);
    assert!(oversized.unreadable_sessions().is_empty());
    let error = oversized.add_message(&id, "user", "more").unwrap_err();
    assert!(error.is::<SessionFull>(), "{error}");
    assert_eq!(
        fs::metadata(stored(root.path(), &id)).unwrap().len(),
        size,
        "a refused message leaves the file alone"
    );

    // Too large even to read: said, not passed over.
    let file = stored(root.path(), &id);
    let aside = file.with_extension("aside");
    fs::rename(&file, &aside).unwrap();
    let far = small(root.path(), 1000);
    fs::rename(&aside, &file).unwrap();
    assert!(size > 1000 + READ_SLACK_BYTES);
    assert!(far.list_sessions().is_empty());
    let listed = far.unreadable_sessions();
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].contains("larger than") && listed[0].contains(&id),
        "{listed:?}"
    );
    assert!(far.load_error(&id).unwrap().contains("larger than"));
    assert!(far.load_error("missing").is_none());
}

#[test]
fn files_of_killed_saves_are_removed() {
    let root = tempfile::tempdir().unwrap();
    let id = manager(root.path()).create_session("p").unwrap().id;
    let dir = root.path().join(datadir::NAME).join("sessions");
    let abandoned = dir.join(".session-123.tmp");
    let other = dir.join("notes.tmp");
    fs::write(&abandoned, "{half").unwrap();
    fs::write(&other, "kept").unwrap();

    // While another process writes, its file is left alone.
    let writing = datadir::lock(&dir.join(LOCK_FILE)).unwrap();
    manager(root.path());
    assert!(abandoned.exists());
    drop(writing);

    let reloaded = SessionManager::open(root.path());
    assert!(!abandoned.exists());
    assert!(other.exists());
    assert!(reloaded.get_session(&id).is_some());
}

/// Everything works, for as long as the process does.
fn works_in_memory(manager: &SessionManager) {
    let id = manager.create_session("p").unwrap().id;
    manager.add_message(&id, "user", "remember").unwrap();
    assert_eq!(manager.get_messages(&id)[0].content, "remember");
    assert!(manager.list_sessions().iter().any(|s| s.id == id));
    assert!(manager.unreadable_sessions().is_empty());
    assert!(manager.load_error(&id).is_none());
    manager.delete_session(&id).unwrap();
    assert!(manager.get_session(&id).is_none());
    assert!(manager.add_message(&id, "user", "x").is_err());
    assert!(manager.delete_session(&id).is_err());
}

#[test]
fn a_data_directory_that_cannot_be_made_leaves_sessions_in_memory() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join(datadir::NAME), "stray").unwrap();
    assert!(SessionManager::new(root.path()).is_err());
    let manager = SessionManager::open(root.path());
    let reason = manager.persist_reason().unwrap();
    assert!(reason.contains("sessions dir"), "{reason}");
    works_in_memory(&manager);
    assert_eq!(
        fs::read_to_string(root.path().join(datadir::NAME)).unwrap(),
        "stray"
    );
}

#[test]
fn stored_sessions_are_shown_when_nothing_can_be_written() {
    let root = tempfile::tempdir().unwrap();
    let id = {
        let manager = manager(root.path());
        let id = manager.create_session("p").unwrap().id;
        manager.add_message(&id, "user", "before").unwrap();
        id
    };
    // Stands in for a read-only mount, which the superuser cannot be shown
    // with permissions.
    let dir = root.path().join(datadir::NAME).join("sessions");
    fs::remove_file(dir.join(LOCK_FILE)).unwrap();
    fs::create_dir(dir.join(LOCK_FILE)).unwrap();
    let stored_before = fs::read(stored(root.path(), &id)).unwrap();

    let manager = SessionManager::open(root.path());
    assert!(manager
        .persist_reason()
        .unwrap()
        .contains("cannot write to"));
    assert_eq!(manager.get_messages(&id)[0].content, "before");
    manager.add_message(&id, "assistant", "after").unwrap();
    assert_eq!(manager.get_messages(&id).len(), 2);
    assert_eq!(fs::read(stored(root.path(), &id)).unwrap(), stored_before);
    works_in_memory(&manager);
}

#[cfg(unix)]
#[test]
fn a_linked_sessions_directory_is_not_written_through() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join(".session-1.tmp"), "theirs").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join(datadir::NAME)).unwrap();
    let manager = SessionManager::open(root.path());
    assert!(manager.persist_reason().unwrap().contains("symlink"));
    works_in_memory(&manager);
    let names: Vec<_> = fs::read_dir(outside.path()).unwrap().collect();
    assert_eq!(names.len(), 1);
}
