use super::*;

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("timetracker-token-test-{}", uuid::Uuid::new_v4())))
    }
    fn file(&self) -> PathBuf {
        self.0.join("token")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn persists_canonical_token_and_rotates_with_notification() {
    let directory = Directory::new();
    let store = PairingTokenStore::load_at(directory.file()).unwrap();
    let old = store.current();
    assert_eq!(old.len(), 43);
    assert!(verify_token(&old, &old));
    assert!(!verify_token(&old, ""));
    assert!(!verify_token("x", "x"));
    assert_eq!(
        PairingTokenStore::load_at(directory.file())
            .unwrap()
            .current(),
        old
    );
    let mut updates = store.subscribe();
    let new = store.regenerate().unwrap();
    assert_ne!(old, new);
    assert!(updates.has_changed().unwrap());
    assert_eq!(*updates.borrow_and_update(), new);
    assert_eq!(
        PairingTokenStore::load_at(directory.file())
            .unwrap()
            .current(),
        new
    );
}

#[cfg(unix)]
#[test]
fn repairs_existing_permissions_and_keeps_rotation_private() {
    use std::os::unix::fs::PermissionsExt;
    let directory = Directory::new();
    PairingTokenStore::load_at(directory.file()).unwrap();
    assert_eq!(
        fs::metadata(directory.file()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::set_permissions(directory.file(), fs::Permissions::from_mode(0o644)).unwrap();
    let store = PairingTokenStore::load_at(directory.file()).unwrap();
    assert_eq!(
        fs::metadata(directory.file()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    store.regenerate().unwrap();
    assert_eq!(
        fs::metadata(directory.file()).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[cfg(unix)]
#[test]
fn refuses_token_symlinks_without_modifying_the_target() {
    let directory = Directory::new();
    fs::create_dir_all(&directory.0).unwrap();
    let target = directory.0.join("other");
    fs::write(&target, "leave me alone").unwrap();
    std::os::unix::fs::symlink(&target, directory.file()).unwrap();
    assert!(PairingTokenStore::load_at(directory.file()).is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), "leave me alone");
}

#[test]
fn simultaneous_loads_do_not_overwrite_each_others_credentials() {
    let directory = Directory::new();
    let paths = vec![directory.file(); 8];
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(paths.len()));
    let threads: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                PairingTokenStore::load_at(path).unwrap().current()
            })
        })
        .collect();
    let tokens: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert!(tokens.iter().all(|token| *token == tokens[0]));
}
