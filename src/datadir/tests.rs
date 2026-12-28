use super::*;

#[test]
fn ensure_creates_an_ignored_directory() {
    let root = tempfile::tempdir().unwrap();
    let dir = ensure(root.path(), &["index"]).unwrap();
    assert_eq!(dir, root.path().join(NAME).join("index"));
    let ignore = fs::read_to_string(root.path().join(NAME).join(".gitignore")).unwrap();
    assert_eq!(
        ignore,
        "# Created by repoquiver. Holds the local index and session\n\
         # history, which include copies of source code and conversation text.\n*\n"
    );
}

#[cfg(unix)]
#[test]
fn ensure_uses_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dir = ensure(root.path(), &["sessions"]).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&root.path().join(NAME)), 0o700);
    assert_eq!(mode(&root.path().join(NAME).join(".gitignore")), 0o600);
}

#[test]
fn legacy_directory_is_moved() {
    for legacy_name in LEGACY_NAMES {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join(legacy_name);
        fs::create_dir_all(legacy.join("sessions")).unwrap();
        fs::write(legacy.join("sessions").join("s.json"), "{}").unwrap();
        let dir = ensure(root.path(), &["sessions"]).unwrap();
        assert_eq!(dir, root.path().join(NAME).join("sessions"));
        assert!(
            dir.join("s.json").exists(),
            "existing data was not carried over"
        );
        assert!(!legacy.exists(), "legacy directory should be gone");
    }
}

#[test]
fn current_directory_wins_over_legacy() {
    let root = tempfile::tempdir().unwrap();
    for name in [NAME, LEGACY_NAMES[0]] {
        fs::create_dir_all(root.path().join(name)).unwrap();
    }
    assert_eq!(path(root.path()), root.path().join(NAME));
    assert!(
        root.path().join(LEGACY_NAMES[0]).exists(),
        "an unrelated directory stays"
    );
}

/// A Go server holds a lock on the Badger directory; this one on its lock file.
#[cfg(unix)]
#[test]
fn legacy_directory_in_use_is_not_moved() {
    for (held, is_dir) in [("index", true), ("index.lock", false)] {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join(LEGACY_NAMES[0]);
        fs::create_dir_all(&legacy).unwrap();
        let target = legacy.join(held);
        if is_dir {
            fs::create_dir(&target).unwrap();
        } else {
            fs::write(&target, "").unwrap();
        }
        let server = File::open(&target).unwrap();
        server.try_lock().unwrap();
        assert_eq!(
            path(root.path()),
            legacy,
            "a folder in use must be used in place"
        );
        assert!(target.exists());
        server.unlock().unwrap();
        assert_eq!(path(root.path()), root.path().join(NAME));
    }
}

#[cfg(unix)]
#[test]
fn ensure_refuses_symlinks_outside_the_project() {
    let cases = [
        (NAME.to_string(), "sessions"),
        (format!("{NAME}/index"), "index"),
        (format!("{NAME}/index/MANIFEST"), "index"),
        (LEGACY_NAMES[0].to_string(), "sessions"),
    ];
    for (at, sub) in cases {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = root.path().join(&at);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(
            ensure(root.path(), &[sub]).is_err(),
            "expected a refusal for {at}"
        );
        assert_eq!(
            fs::read_dir(outside.path()).unwrap().count(),
            0,
            "{at} wrote outside"
        );
    }
}

#[cfg(unix)]
#[test]
fn ensure_does_not_write_through_a_gitignore_link() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim");
    fs::create_dir(root.path().join(NAME)).unwrap();
    std::os::unix::fs::symlink(&victim, root.path().join(NAME).join(".gitignore")).unwrap();
    let error = ensure(root.path(), &[]).unwrap_err().to_string();
    assert!(error.contains("broken symlink"), "{error}");
    assert!(
        !victim.exists(),
        "a dangling .gitignore link must not create its target"
    );
}

#[cfg(unix)]
#[test]
fn ensure_allows_links_within_the_project() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("data")).unwrap();
    std::os::unix::fs::symlink(root.path().join("data"), root.path().join(NAME)).unwrap();
    ensure(root.path(), &["sessions"]).unwrap();
    assert!(root.path().join("data/sessions").is_dir());
}

#[test]
fn lock_excludes_other_holders() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lock");
    let held = lock(&file).unwrap();
    let error = lock_within(&file, Duration::from_millis(50))
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.ends_with("another process has held it for 50ms"),
        "{error}"
    );

    let (sender, receiver) = std::sync::mpsc::channel();
    let second = {
        let file = file.clone();
        thread::spawn(move || sender.send(lock(&file).map(drop)))
    };
    assert!(
        receiver.recv_timeout(Duration::from_millis(100)).is_err(),
        "granted twice"
    );
    drop(held);
    receiver
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    second.join().unwrap().unwrap();
}
