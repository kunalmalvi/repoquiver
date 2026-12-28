use std::sync::Arc;

use super::*;

/// Written by the Go server (v1.8.2), byte for byte.
#[cfg(unix)]
const GO_HISTORY: &str = r#"{
  "version": 1,
  "projects": [
    {
      "path": "/projects/sandbox/.scratch/tmp/infra-gen/proj",
      "name": "proj",
      "language": "Go",
      "last_work": "ported \u003cx\u003e \u0026 y",
      "session_count": 2,
      "last_session": "2026-12-27T20:53:34.275803343Z",
      "last_indexed": "2026-12-27T20:53:34.259547818Z",
      "indexed_files": 1,
      "updated_at": "2026-12-27T20:53:34.279460931Z"
    }
  ]
}"#;

/// Also from Go: a project only registered has zero times, which are written
/// out, and no `last_work` or `indexed_files`.
#[cfg(unix)]
const GO_REGISTERED_ONLY: &str = r#"{
  "version": 1,
  "projects": [
    {
      "path": "/projects/sandbox/.scratch/tmp/infra-interop/work/proj/sub",
      "name": "sub",
      "language": "Unknown",
      "session_count": 0,
      "last_session": "0001-01-01T00:00:00Z",
      "last_indexed": "0001-01-01T00:00:00Z",
      "updated_at": "2026-12-27T21:10:48.061374444Z"
    }
  ]
}"#;

fn index(dir: &Path) -> Index {
    Index::new(dir).unwrap()
}

// The recorded history holds Unix paths.
#[cfg(unix)]
#[test]
fn history_written_by_go_loads_and_round_trips_unchanged() {
    for text in [GO_HISTORY, GO_REGISTERED_ONLY] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects.json");
        fs::write(&file, text).unwrap();
        let index = index(dir.path());
        index.write(&index.read().unwrap()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("projects.json"), GO_HISTORY).unwrap();
    let project = index(dir.path())
        .get_project("/projects/sandbox/.scratch/tmp/infra-gen/./x/../proj/")
        .unwrap();
    assert_eq!(project.last_work, "ported <x> & y");
    assert_eq!((project.session_count, project.indexed_files), (2, 1));
    assert!(project.last_session.is_some());
}

#[test]
fn two_processes_share_history() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (index(dir.path()), index(dir.path()));
    first
        .register_project("/work/alpha", "Go", "fixed login")
        .unwrap();
    second.record_session("/work/beta", "Python").unwrap();
    let projects = first.get_recent_projects(10);
    assert_eq!(
        projects.len(),
        2,
        "each instance must see the other's writes"
    );
    assert_eq!(projects[0].name, "beta");
    assert_eq!(first.get_recent_projects(1).len(), 1);
    assert!(first.get_recent_projects(0).is_empty());
    let found = second.search_projects("  LOGIN ");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "alpha");
    assert!(second.search_projects(" ").is_empty());
    assert!(second.get_project("/work/none").is_none());
}

#[test]
fn empty_arguments_keep_stored_values_and_work_is_shortened() {
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path());
    index
        .register_project("/work/a", "Go", &"é".repeat(600))
        .unwrap();
    index.register_project("/work/a", "", "").unwrap();
    let project = index.get_project("/work/a").unwrap();
    assert_eq!(project.language, "Go");
    assert_eq!(project.last_work.chars().count(), 500);
    assert_eq!(
        index
            .register_project(" ", "Go", "")
            .unwrap_err()
            .to_string(),
        "project path is required"
    );
}

#[test]
fn concurrent_updates_are_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let index = Arc::new(index(dir.path()));
            thread::spawn(move || {
                for _ in 0..10 {
                    index.record_session("/work/shared", "Go").unwrap();
                }
            })
        })
        .collect();
    workers.into_iter().for_each(|w| w.join().unwrap());
    assert_eq!(
        index(dir.path())
            .get_project("/work/shared")
            .unwrap()
            .session_count,
        40
    );
    assert!(!dir.path().join("projects.lock").exists());
}

#[test]
fn a_stale_lock_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path());
    let lock = dir.path().join("projects.lock");
    fs::write(&lock, "12345\n").unwrap();
    let old = SystemTime::now() - Duration::from_secs(60);
    fs::OpenOptions::new()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(old)
        .unwrap();
    index.record_index("/work/gamma", "Rust", 12).unwrap();
    let project = index.get_project("/work/gamma").unwrap();
    assert_eq!(project.indexed_files, 12);
    assert!(project.last_indexed.is_some() && project.last_session.is_none());
}

#[test]
fn a_held_lock_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path());
    let lock = dir.path().join("projects.lock");
    fs::write(&lock, "12345\n").unwrap();
    let error = index
        .record_session("/work/a", "Go")
        .unwrap_err()
        .to_string();
    let path = lock.display();
    let waiting = format!("timed out waiting for the project history lock {path}: open {path}: ");
    assert!(error.starts_with(&waiting), "{error}");
    assert!(cfg!(windows) || error.ends_with("file exists"), "{error}");
}

#[test]
fn a_stale_lock_that_cannot_be_removed_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let index = index(dir.path());
    // A directory cannot be removed as a file.
    let lock = dir.path().join("projects.lock");
    fs::create_dir(&lock).unwrap();
    let old = SystemTime::now() - Duration::from_secs(60);
    if fs::File::open(&lock)
        .and_then(|dir| dir.set_modified(old))
        .is_err()
    {
        return; // Windows does not open directories this way.
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(index.record_session("/work/a", "Go"));
    });
    let result = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("still waiting for the lock");
    let error = result.unwrap_err().to_string();
    assert!(
        error.starts_with("timed out waiting for the project history lock "),
        "{error}"
    );
}

#[test]
fn a_corrupt_history_is_reported_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("projects.json");
    for (content, message) in [
        ("{bad", "failed to decode project history "),
        (r#"{"version":2}"#, "unsupported project history version 2"),
        ("{}", "unsupported project history version 0"),
    ] {
        fs::write(&file, content).unwrap();
        let error = Index::new(dir.path()).err().unwrap().to_string();
        assert!(error.starts_with(message), "{error}");
    }
    for content in [
        "  \n",
        r#"{"version":1,"projects":null}"#,
        r#"{"version":1,"projects":[null]}"#,
    ] {
        fs::write(&file, content).unwrap();
        assert!(index(dir.path()).get_recent_projects(5).is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn default_dir_follows_go() {
    let dir = |xdg: &str, home: &str| {
        default_dir_from(|name| match name {
            "XDG_CONFIG_HOME" => Some(PathBuf::from(xdg)),
            "HOME" => Some(PathBuf::from(home)),
            _ => None,
        })
    };
    assert_eq!(dir("/x", "/h").unwrap(), PathBuf::from("/x/repoquiver"));
    assert_eq!(
        dir("", "/h").unwrap(),
        PathBuf::from("/h/.config/repoquiver")
    );
    assert_eq!(
        dir("relative", "/h").unwrap(),
        PathBuf::from("/h/.config/repoquiver")
    );
    assert!(dir("", "")
        .unwrap_err()
        .to_string()
        .starts_with("cannot determine a history directory"));
}
