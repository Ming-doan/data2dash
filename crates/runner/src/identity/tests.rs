use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Barrier};

use super::*;

/// A new folder that is removed at the end.
struct TestFolder(PathBuf);

impl TestFolder {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("data2dash-test-{}", Uuid::now_v7())))
    }

    fn files(&self) -> IdentityFiles {
        IdentityFiles::open(&self.0).unwrap()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.0.join(name), content).unwrap();
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: PathBuf) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_identity_is_the_same_after_a_restart_and_private() {
    let folder = TestFolder::new();
    let first = folder.files().identity().unwrap();
    let runner_id = Uuid::now_v7();
    assert_eq!(folder.files().runner_id(&first).unwrap(), None);
    folder.files().save_runner_id(&first, runner_id).unwrap();

    let second = folder.files().identity().unwrap();

    assert_eq!(second.public(), first.public());
    assert_eq!(second.sealing.as_bytes(), first.sealing.as_bytes());
    assert_eq!(folder.files().runner_id(&second).unwrap(), Some(runner_id));
    assert_eq!(folder.names(), [KEYS, PAIRED]);
    assert_eq!(mode(folder.0.clone()), 0o700);
    assert_eq!(mode(folder.0.join(KEYS)), 0o600);
}

#[test]
fn two_runners_never_have_the_same_keys() {
    let (one, two) = (Identity::generate(), Identity::generate());

    assert_ne!(one.public().signing_key, two.public().signing_key);
    assert_ne!(one.public().sealing_key, two.public().sealing_key);
    assert_ne!(one.public().signing_key, one.public().sealing_key);
}

#[test]
fn starts_at_the_same_moment_agree_on_one_identity() {
    let folder = TestFolder::new();
    let files = folder.files();
    let barrier = Barrier::new(8);

    let keys: Vec<_> = std::thread::scope(|scope| {
        let start = || {
            barrier.wait();
            files.identity().unwrap().public().signing_key
        };
        let threads: Vec<_> = (0..8).map(|_| scope.spawn(start)).collect();
        threads.into_iter().map(|it| it.join().unwrap()).collect()
    });

    assert!(keys.iter().all(|key| *key == keys[0]));
    assert_eq!(folder.names(), [KEYS]);
}

/// The error for a file with this content. The file must stay as it is.
fn error_with(name: &str, change: impl Fn(&str) -> String) -> String {
    let folder = TestFolder::new();
    let identity = folder.files().identity().unwrap();
    folder
        .files()
        .save_runner_id(&identity, Uuid::now_v7())
        .unwrap();
    let damaged = change(&folder.read(name));
    folder.write(name, &damaged);

    let files = folder.files();
    let error = files
        .identity()
        .and_then(|identity| files.runner_id(&identity))
        .unwrap_err()
        .to_string();

    assert_eq!(folder.read(name), damaged);
    assert!(error.contains(name), "{error}");
    for secret in [identity.signing.as_bytes(), identity.sealing.as_bytes()] {
        assert!(!error.contains(&Base64(*secret).encode()), "{error}");
    }
    error
}

#[test]
fn damaged_files_give_a_clear_error_and_are_not_replaced() {
    let other = Base64(Identity::generate().signing.to_bytes()).encode();
    let first_key = |content: &str| content.split('"').nth(3).unwrap().to_owned();

    for name in [KEYS, PAIRED] {
        for error in [
            error_with(name, |_| String::new()),
            error_with(name, |content| content[..content.len() / 2].to_owned()),
            error_with(name, |_| "\0".repeat(200)),
        ] {
            assert!(error.contains("is damaged"), "{error}");
        }
    }
    // Another key of the right form, and one that is too short.
    for wrong in [other.as_str(), "AAAA"] {
        let error = error_with(KEYS, |content| content.replace(&first_key(content), wrong));
        assert!(error.contains("do not fit the fingerprint"), "{error}");
    }
    let error = error_with(PAIRED, |content| content.replace("-", "0"));
    assert!(error.contains("is damaged"), "{error}");
}

#[test]
fn a_paired_runner_without_its_keys_makes_no_new_ones() {
    let folder = TestFolder::new();
    let identity = folder.files().identity().unwrap();
    folder
        .files()
        .save_runner_id(&identity, Uuid::now_v7())
        .unwrap();
    fs::remove_file(folder.0.join(KEYS)).unwrap();

    let error = folder.files().identity().unwrap_err().to_string();

    assert!(error.contains("it is missing"), "{error}");
    assert_eq!(folder.names(), [PAIRED]);
}

#[test]
fn a_pairing_is_never_replaced() {
    let folder = TestFolder::new();
    let files = folder.files();
    let identity = files.identity().unwrap();
    let runner_id = Uuid::now_v7();
    files.save_runner_id(&identity, runner_id).unwrap();

    files.save_runner_id(&identity, runner_id).unwrap();
    assert!(files.save_runner_id(&identity, Uuid::now_v7()).is_err());
    // The ID of other keys, for example from another folder.
    assert!(files.runner_id(&Identity::generate()).is_err());

    assert_eq!(files.runner_id(&identity).unwrap(), Some(runner_id));
}

#[test]
fn a_key_file_that_others_can_read_is_made_private() {
    let folder = TestFolder::new();
    folder.files().identity().unwrap();
    let path = folder.0.join(KEYS);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

    folder.files().identity().unwrap();

    assert_eq!(mode(path), 0o600);
}

#[test]
fn a_folder_that_cannot_be_written_is_an_error() {
    let folder = TestFolder::new();
    let files = folder.files();
    fs::remove_dir(&folder.0).unwrap();

    let error = files.identity().unwrap_err().to_string();

    assert!(error.starts_with("cannot use"), "{error}");
}

#[test]
fn debug_shows_no_private_key() {
    let identity = Identity::generate();
    let expected = format!("Identity({:?})", identity.public().fingerprint());

    assert_eq!(format!("{identity:?}"), expected);
}

#[test]
fn drafts_of_a_killed_start_are_removed_and_nothing_else() {
    let folder = TestFolder::new();
    folder.files();
    let draft = |name: &str| format!(".{name}.{}", Uuid::now_v7());
    let plant = || {
        for name in [draft(KEYS), draft(PAIRED), ".identity.json.copy".into()] {
            folder.write(&name, "half a key");
        }
    };
    let expected = [".identity.json.copy", KEYS, PAIRED];

    // Before the first complete file, and again when all files are there.
    for _ in 0..2 {
        plant();
        let identity = folder.files().identity().unwrap();
        let runner_id = Uuid::from_u128(1);
        folder.files().save_runner_id(&identity, runner_id).unwrap();
        folder.files().runner_id(&identity).unwrap();
        assert_eq!(folder.names(), expected);
    }
}
