use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use super::Scope;
use super::update_test_seam::{UpdateHooks, install};

const CHILD_TEST: &str = "authoring_skill::authoring_skill_update_tests::";
const CHILD_ENV: &str = "OMP_AUTHORING_UPDATE_TEST_CHILD";
const SKILL: &str = ".agents/skills/omp-profiles-skill";

struct Fixture(PathBuf);

impl Fixture {
    #[allow(unsafe_code)]
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before UNIX epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "omp-authoring-update-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create fixture root");
        let project = root.join("project");
        fs::create_dir_all(&project).expect("create project root");
        git(&project, &["init"]);

        let remote_source = root.join("remote-source");
        fs::create_dir_all(&remote_source).expect("create source root");
        git(&remote_source, &["init"]);
        git(&remote_source, &["config", "user.name", "Update test"]);
        git(
            &remote_source,
            &["config", "user.email", "update-test@example.invalid"],
        );
        git(&remote_source, &["branch", "-M", "main"]);
        let remote = root.join("remote.git");
        fs::create_dir_all(&remote).expect("create bare remote root");
        git(&remote, &["init", "--bare"]);
        let remote_text = remote.to_str().expect("remote path must be UTF-8");
        git(&remote_source, &["remote", "add", "origin", remote_text]);
        git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

        let url_override = format!("url.file://{remote_text}.insteadOf");
        // The helper runs in a dedicated one-test child process, so these
        // process-wide Git overrides cannot race with another test thread.
        unsafe {
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            std::env::set_var("GIT_CONFIG_COUNT", "1");
            std::env::set_var("GIT_CONFIG_KEY_0", url_override);
            std::env::set_var(
                "GIT_CONFIG_VALUE_0",
                "https://github.com/digi4care/omp-profile-installer.git",
            );
        }
        Self(root)
    }

    fn root(&self) -> PathBuf {
        self.0.join("project")
    }

    fn source(&self) -> PathBuf {
        self.0.join("remote-source")
    }

    fn publish(&self, files: &[(&str, &[u8])]) {
        let skill = self.source().join(SKILL);
        let _ = fs::remove_dir_all(&skill);
        for (rel, bytes) in files {
            let path = skill.join(rel);
            fs::create_dir_all(path.parent().expect("payload parent"))
                .expect("create payload parent");
            fs::write(path, bytes).expect("write remote payload");
        }
        git(&self.source(), &["add", "-A", SKILL]);
        git(&self.source(), &["commit", "-m", "publish payload"]);
        git(&self.source(), &["push", "origin", "main"]);
    }

    fn skill(&self) -> PathBuf {
        self.root().join(SKILL)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.current_dir(cwd).args(args);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let output = command.output().expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn payload(files: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
    files
        .iter()
        .map(|(path, bytes)| ((*path).to_owned(), bytes.to_vec()))
        .collect()
}

fn snapshot(skill: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("read skill directory") {
            let entry = entry.expect("read skill entry");
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, found);
            } else {
                found.insert(
                    path.strip_prefix(base)
                        .expect("entry beneath skill root")
                        .to_string_lossy()
                        .replace('\\', "/"),
                    fs::read(path).expect("read skill file"),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(skill, skill, &mut found);
    found
}
fn tree_diff(expected: &BTreeMap<String, Vec<u8>>, actual: &BTreeMap<String, Vec<u8>>) -> String {
    let paths = expected
        .keys()
        .chain(actual.keys())
        .collect::<std::collections::BTreeSet<_>>();
    let changes = paths
        .into_iter()
        .filter_map(|path| match (expected.get(path), actual.get(path)) {
            (None, Some(bytes)) => Some(format!("{path}: added ({} bytes)", bytes.len())),
            (Some(bytes), None) => Some(format!("{path}: removed ({} bytes)", bytes.len())),
            (Some(before), Some(after)) if before != after => {
                let offset = before
                    .iter()
                    .zip(after)
                    .position(|(before, after)| before != after)
                    .unwrap_or(before.len().min(after.len()));
                Some(format!(
                    "{path}: bytes differ ({} -> {} bytes, first difference at byte {offset})",
                    before.len(),
                    after.len()
                ))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    if changes.is_empty() {
        "no byte/path differences".to_owned()
    } else {
        changes.join("; ")
    }
}

fn tree_paths(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).expect("read tree directory") {
            let entry = entry.expect("read tree entry");
            let path = entry.path();
            found.push(
                path.strip_prefix(root)
                    .expect("entry beneath tree root")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            if path.is_dir() {
                walk(root, &path, found);
            }
        }
    }

    let mut found = Vec::new();
    walk(root, root, &mut found);
    found.sort();
    found
}

fn run_child(test_name: &str) {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before UNIX epoch")
        .as_nanos();
    let env_root = std::env::temp_dir().join(format!(
        "omp-authoring-update-env-{}-{nonce}",
        std::process::id()
    ));
    let home = env_root.join("home");
    let xdg_cache = env_root.join("cache");
    let xdg_config = env_root.join("config");
    let xdg_state = env_root.join("state");
    for path in [&home, &xdg_cache, &xdg_config, &xdg_state] {
        fs::create_dir_all(path).expect("create isolated child environment directory");
    }

    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            &format!("{CHILD_TEST}{test_name}"),
            "--nocapture",
        ])
        .env(CHILD_ENV, test_name)
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .env("XDG_CONFIG_HOME", &xdg_config)
        .env("XDG_STATE_HOME", &xdg_state)
        .stdin(Stdio::null())
        .output()
        .expect("spawn isolated child test process");
    let _ = fs::remove_dir_all(&env_root);
    assert!(
        output.status.success(),
        "isolated {test_name} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn child_or_spawn(test_name: &str) -> bool {
    if std::env::var(CHILD_ENV).as_deref() == Ok(test_name) {
        true
    } else {
        run_child(test_name);
        false
    }
}

#[test]
fn update_write_failure_preserves_previous_payload_and_manifest() {
    if !child_or_spawn("update_write_failure_preserves_previous_payload_and_manifest") {
        return;
    }
    let fixture = Fixture::new();
    let v1 = [
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("extra.md", b"stay\n".as_slice()),
    ];
    fixture.publish(&v1);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let before = snapshot(&fixture.skill());

    let v2 = [
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
        ("extra.md", b"changed\n".as_slice()),
    ];
    fixture.publish(&v2);
    let guard = install(UpdateHooks {
        after_first_payload_write: Some(Box::new(|| {
            Err(std::io::Error::other("injected payload write failure"))
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    assert!(result.is_err(), "injected update must fail");
    let actual = snapshot(&fixture.skill());
    assert!(
        actual == before,
        "failed update changed payload or manifest: {}",
        tree_diff(&before, &actual)
    );
    super::run_at(&fixture.root(), Scope::Project, false, false)
        .expect("retry update without hook");
    let updated = snapshot(&fixture.skill());
    for (path, bytes) in payload(&v2) {
        assert_eq!(
            updated.get(&path),
            Some(&bytes),
            "retry did not update {path}"
        );
    }
    assert!(updated.contains_key(".omp-profile-installer.json"));
}

#[test]
fn update_preserves_obsolete_file_changed_after_preflight() {
    if !child_or_spawn("update_preserves_obsolete_file_changed_after_preflight") {
        return;
    }
    let fixture = Fixture::new();
    let v1 = [
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("obsolete.md", b"managed\n".as_slice()),
    ];
    fixture.publish(&v1);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let v2 = [
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ];
    fixture.publish(&v2);

    let obsolete = fixture.skill().join("obsolete.md");
    let mut expected = snapshot(&fixture.skill());
    expected.insert("obsolete.md".to_owned(), b"concurrent edit\n".to_vec());
    let hook_path = obsolete.clone();
    let guard = install(UpdateHooks {
        before_obsolete_removal: Some(Box::new(move || {
            fs::write(&hook_path, b"concurrent edit\n").expect("edit obsolete file in hook");
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    assert!(
        result.is_err(),
        "changed obsolete managed file must refuse update"
    );
    assert_eq!(
        fs::read(&obsolete).expect("obsolete file retained"),
        b"concurrent edit\n"
    );
    let actual = snapshot(&fixture.skill());
    assert!(
        actual == expected,
        "post-preflight edit must be the only tree change: {}",
        tree_diff(&expected, &actual)
    );
    assert_eq!(
        actual
            .keys()
            .filter(|path| path.contains("quarantine") || path.contains("stray"))
            .count(),
        0,
        "unexpected quarantine/stray files"
    );
}

#[test]
fn update_rollback_preserves_concurrent_payload_edit() {
    if !child_or_spawn("update_rollback_preserves_concurrent_payload_edit") {
        return;
    }
    let fixture = Fixture::new();
    let v1 = [
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
    ];
    fixture.publish(&v1);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");

    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ]);
    let skill = fixture.skill();
    let before = snapshot(&skill);
    let concurrent_path = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let hook_path = std::sync::Arc::clone(&concurrent_path);
    let hook_skill = skill.clone();
    let guard = install(UpdateHooks {
        after_first_payload_write: Some(Box::new(|| {
            Err(std::io::Error::other("injected payload write failure"))
        })),
        after_rollback_match: Some(Box::new(move |rel| {
            *hook_path.lock().expect("lock callback path") = Some(rel.to_owned());
            fs::write(hook_skill.join(rel), b"concurrent payload edit\n")?;
            Ok(())
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    let error = result.expect_err("injected update must fail").to_string();
    let rel = concurrent_path
        .lock()
        .expect("lock callback path")
        .clone()
        .expect("after_rollback_match hook must execute");
    assert!(
        ["VERSION", "SKILL.md"].contains(&rel.as_str()),
        "rollback hook targeted unexpected path {rel}"
    );
    let recovery_path = error
        .split_once("remain quarantined at ")
        .map(|(_, path)| {
            path.split_whitespace()
                .next()
                .expect("reported recovery path")
        })
        .expect("rollback error must report the quarantined recovery path");
    let recovery_rel = recovery_path
        .strip_prefix(&format!("{SKILL}/"))
        .expect("reported recovery path must be inside the installed skill");
    let written = match rel.as_str() {
        "VERSION" => b"2.0.0\n".as_slice(),
        "SKILL.md" => b"new\n".as_slice(),
        _ => unreachable!("rollback hook path was checked above"),
    };
    let mut expected = before;
    expected.insert(rel, b"concurrent payload edit\n".to_vec());
    expected.insert(recovery_rel.to_owned(), written.to_vec());
    let actual = snapshot(&skill);
    assert!(
        actual == expected,
        "rollback must preserve the concurrent edit and exactly one reported recovery copy: {}",
        tree_diff(&expected, &actual)
    );
    assert!(
        error.contains(recovery_path),
        "rollback error must report the expected recovery path: {error}"
    );
}

#[test]
fn update_rollback_preserves_executable_payload_mode() {
    use std::os::unix::fs::PermissionsExt;

    if !child_or_spawn("update_rollback_preserves_executable_payload_mode") {
        return;
    }
    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    for path in ["VERSION", "SKILL.md"] {
        let file = skill.join(path);
        let mut permissions = fs::metadata(&file)
            .expect("read payload metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(file, permissions).expect("make payload executable");
    }

    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ]);
    let expected_modes = ["VERSION", "SKILL.md"].map(|path| {
        let mode = fs::metadata(skill.join(path))
            .expect("read executable payload metadata")
            .permissions()
            .mode()
            & 0o7777;
        (path, mode)
    });
    let guard = install(UpdateHooks {
        after_first_payload_write: Some(Box::new(|| {
            Err(std::io::Error::other("injected payload write failure"))
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    assert!(result.is_err(), "injected update must fail");
    let mode_changes = expected_modes
        .into_iter()
        .filter_map(|(path, expected)| {
            let actual = fs::metadata(skill.join(path))
                .expect("read restored payload metadata")
                .permissions()
                .mode()
                & 0o7777;
            (actual != expected).then(|| format!("{path}: mode {expected:04o} -> {actual:04o}"))
        })
        .collect::<Vec<_>>();
    assert!(
        mode_changes.is_empty(),
        "rollback changed executable payload modes: {}",
        mode_changes.join("; ")
    );
}

#[test]
fn update_rollback_restores_quarantined_file_when_parent_disappears() {
    if !child_or_spawn("update_rollback_restores_quarantined_file_when_parent_disappears") {
        return;
    }
    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("nested/obsolete.md", b"managed\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    let before = snapshot(&skill);

    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ]);
    let parent = skill.join("nested");
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_ran_in_callback = std::sync::Arc::clone(&hook_ran);
    let hook_parent = parent.clone();
    let guard = install(UpdateHooks {
        after_first_obsolete_quarantined: Some(Box::new(move || {
            fs::remove_dir_all(&hook_parent)?;
            assert!(
                !hook_parent.exists(),
                "original parent must be absent after quarantining its only managed file"
            );
            hook_ran_in_callback.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(std::io::Error::other("injected failure after quarantine"))
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    assert!(result.is_err(), "injected update must fail");
    drop(guard);
    assert!(
        hook_ran.load(std::sync::atomic::Ordering::SeqCst),
        "parent-removal hook must execute against {}",
        parent.display()
    );

    let paths = tree_paths(&skill);
    assert_eq!(
        paths,
        [
            ".omp-profile-installer.json",
            "SKILL.md",
            "VERSION",
            "nested",
            "nested/obsolete.md",
        ],
        "rollback should restore the removed parent and quarantined file, without residue; actual paths: {paths:?}"
    );

    let actual = snapshot(&skill);

    assert!(
        actual == before,
        "rollback did not restore the exact old tree: {}",
        tree_diff(&before, &actual)
    );
    assert_eq!(
        actual
            .keys()
            .filter(|path| path.contains("quarantine") || path.contains("stray"))
            .count(),
        0,
        "unexpected duplicate/quarantine files"
    );
}
#[test]
fn update_rollback_recreates_destination_when_empty_quarantine_disappears() {
    if !child_or_spawn("update_rollback_recreates_destination_when_empty_quarantine_disappears") {
        return;
    }
    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("extra.md", b"old extra\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    let before = snapshot(&skill);
    let before_modes = {
        use std::os::unix::fs::PermissionsExt;

        before
            .keys()
            .map(|path| {
                let mode = fs::metadata(skill.join(path))
                    .expect("read old payload mode")
                    .permissions()
                    .mode()
                    & 0o7777;
                (path.clone(), mode)
            })
            .collect::<BTreeMap<_, _>>()
    };

    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
        ("extra.md", b"new extra\n".as_slice()),
    ]);
    let quarantine_path = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let hook_path = std::sync::Arc::clone(&quarantine_path);
    let hook_root = fixture.root();
    let guard = install(UpdateHooks {
        after_first_payload_write: Some(Box::new(|| {
            Err(std::io::Error::other("injected payload write failure"))
        })),
        before_rollback_rename: Some(Box::new(move |rel| {
            *hook_path.lock().expect("lock quarantine path") = Some(rel.to_owned());
            fs::remove_dir(hook_root.join(rel))
                .expect("remove newly-created empty quarantine directory");
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    assert!(result.is_err(), "injected update must fail");

    let rel = quarantine_path
        .lock()
        .expect("lock quarantine path")
        .clone()
        .expect("rollback rename hook must execute");
    assert!(
        rel.starts_with(".agents/skills/omp-profiles-skill/"),
        "expected pin-root-relative quarantine path, got {rel}"
    );
    let actual = snapshot(&skill);
    assert!(
        actual == before,
        "rollback must recreate the destination and restore the exact old bytes: {}",
        tree_diff(&before, &actual)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let actual_modes = before_modes
            .keys()
            .map(|path| {
                let mode = fs::metadata(skill.join(path))
                    .expect("restored destination must exist")
                    .permissions()
                    .mode()
                    & 0o7777;
                (path.clone(), mode)
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(actual_modes, before_modes, "rollback changed file modes");
    }
    assert_eq!(
        actual
            .keys()
            .filter(|path| path.contains("quarantine") || path.contains("stray"))
            .count(),
        0,
        "unexpected quarantine/stray files"
    );
}

#[test]
fn update_aborts_when_obsolete_quarantined_mode_lookup_fails() {
    if !child_or_spawn("update_aborts_when_obsolete_quarantined_mode_lookup_fails") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("obsolete.sh", b"#!/bin/sh\nexit 0\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    let obsolete = skill.join("obsolete.sh");
    let mut permissions = fs::metadata(&obsolete)
        .expect("read obsolete file mode")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&obsolete, permissions).expect("set obsolete file mode");
    let before = snapshot(&skill);
    let before_modes = before
        .keys()
        .map(|path| {
            let mode = fs::metadata(skill.join(path))
                .expect("read old file mode")
                .permissions()
                .mode()
                & 0o7777;
            (path.clone(), mode)
        })
        .collect::<BTreeMap<_, _>>();

    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ]);
    let after_quarantine = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let after_quarantine_callback = std::sync::Arc::clone(&after_quarantine);
    let guard = install(UpdateHooks {
        before_quarantined_mode_lookup: Some(Box::new(|| {
            Err(std::io::Error::other(
                "injected quarantined mode lookup failure",
            ))
        })),
        after_first_obsolete_quarantined: Some(Box::new(move || {
            after_quarantine_callback.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    let error = result
        .expect_err("mode lookup failure must abort update")
        .to_string();
    assert!(
        error.contains("injected quarantined mode lookup failure"),
        "update must return the injected lookup error, got: {error}"
    );
    assert!(
        !after_quarantine.load(std::sync::atomic::Ordering::SeqCst),
        "update must not proceed to after_first_obsolete_quarantined"
    );

    let actual = snapshot(&skill);
    assert!(
        actual == before,
        "aborted update must restore the exact old bytes: {}",
        tree_diff(&before, &actual)
    );
    let actual_modes = before_modes
        .keys()
        .map(|path| {
            let mode = fs::metadata(skill.join(path))
                .expect("restored old file must exist")
                .permissions()
                .mode()
                & 0o7777;
            (path.clone(), mode)
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(actual_modes, before_modes, "abort changed file modes");
    assert_eq!(
        actual
            .keys()
            .filter(|path| path.contains("quarantine") || path.contains("stray"))
            .count(),
        0,
        "unexpected quarantine/stray files"
    );
}

#[test]
fn update_restores_verified_quarantine_bytes_when_mode_lookup_fails_and_entry_vanishes() {
    if !child_or_spawn(
        "update_restores_verified_quarantine_bytes_when_mode_lookup_fails_and_entry_vanishes",
    ) {
        return;
    }
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("obsolete.sh", b"#!/bin/sh\nexit 0\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    let obsolete = skill.join("obsolete.sh");
    let mut permissions = fs::metadata(&obsolete)
        .expect("read obsolete file mode")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&obsolete, permissions).expect("set obsolete file mode");
    let before = snapshot(&skill);
    let before_mode = fs::metadata(&obsolete)
        .expect("read executable mode")
        .permissions()
        .mode()
        & 0o7777;

    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ]);
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback_ran = std::sync::Arc::clone(&hook_ran);
    let root = fixture.root();
    let guard = install(UpdateHooks {
        before_quarantined_mode_lookup: Some(Box::new(|| {
            Err(std::io::Error::other(
                "injected quarantined mode lookup failure",
            ))
        })),
        after_quarantined_mode_lookup_failure: Some(Box::new(move |entry, _path| {
            fs::remove_file(root.join(entry)).expect("remove verified quarantined entry");
            callback_ran.store(true, std::sync::atomic::Ordering::SeqCst);
        })),
        ..Default::default()
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    let error = result
        .expect_err("mode lookup failure must abort update")
        .to_string();
    assert!(error.contains("injected quarantined mode lookup failure"));
    assert!(hook_ran.load(std::sync::atomic::Ordering::SeqCst));

    let actual = snapshot(&skill);
    assert_eq!(
        actual,
        before,
        "verified bytes must restore the exact old tree after the quarantine entry disappears: {}",
        tree_diff(&before, &actual)
    );
    assert_eq!(
        fs::metadata(obsolete)
            .expect("restored executable must exist")
            .permissions()
            .mode()
            & 0o7777,
        before_mode,
        "restoration must preserve the old executable mode"
    );
    assert!(
        tree_paths(&skill)
            .iter()
            .all(|path| !path.contains("quarantine") && !path.contains("stray")),
        "no quarantine or stray residue should remain"
    );
}

#[test]
fn update_mode_lookup_failure_does_not_overwrite_concurrent_recreation() {
    if !child_or_spawn("update_mode_lookup_failure_does_not_overwrite_concurrent_recreation") {
        return;
    }
    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old\n".as_slice()),
        ("obsolete.txt", b"managed old bytes\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new\n".as_slice()),
    ]);

    let recreated = b"concurrent untrusted bytes\n";
    let root = fixture.root();
    let callback_root = root.clone();
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback_ran = std::sync::Arc::clone(&hook_ran);
    let guard = install(UpdateHooks {
        before_quarantined_mode_lookup: Some(Box::new(|| {
            Err(std::io::Error::other(
                "injected quarantined mode lookup failure",
            ))
        })),
        after_quarantined_mode_lookup_failure: Some(Box::new(move |_entry, path| {
            let original = callback_root.join(path);
            fs::write(&original, recreated).expect("recreate original path concurrently");
            callback_ran.store(true, std::sync::atomic::Ordering::SeqCst);
        })),
        ..Default::default()
    });
    let result = super::run_at(&root, Scope::Project, false, false);
    drop(guard);
    let error = result
        .expect_err("mode lookup failure must abort update")
        .to_string();
    assert!(hook_ran.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        error.contains("refusing to clobber it"),
        "unexpected error: {error}"
    );
    assert_eq!(
        fs::read(skill.join("obsolete.txt")).expect("concurrent file must remain"),
        recreated,
        "rollback must never overwrite a concurrent recreation"
    );
    let residue = tree_paths(&skill)
        .into_iter()
        .filter(|path| path.contains("quarantine") || path.contains("stray"))
        .collect::<Vec<_>>();
    assert_eq!(
        residue.len(),
        2,
        "only the intentional quarantine directory and verified old entry should remain: {residue:?}"
    );
    let quarantined = residue
        .iter()
        .find(|path| path.ends_with("/0"))
        .expect("verified old entry should remain quarantined");
    assert_eq!(
        fs::read(skill.join(quarantined)).expect("read intentional quarantine entry"),
        b"managed old bytes\n",
        "the old verified bytes should remain available without overwriting the concurrent file"
    );
}

#[test]
fn update_retains_verified_bytes_when_original_is_recreated_after_quarantine_vanishes() {
    if !child_or_spawn(
        "update_retains_verified_bytes_when_original_is_recreated_after_quarantine_vanishes",
    ) {
        return;
    }
    let fixture = Fixture::new();
    fixture.publish(&[
        ("VERSION", b"1.0.0\n".as_slice()),
        ("SKILL.md", b"old skill bytes\n".as_slice()),
        ("obsolete.txt", b"old verified bytes\n".as_slice()),
    ]);
    super::run_at(&fixture.root(), Scope::Project, false, false).expect("install v1");
    let skill = fixture.skill();
    let sentinel = skill.join("untracked.txt");
    fs::write(&sentinel, b"unrelated bytes\n").expect("write unrelated sentinel");
    fixture.publish(&[
        ("VERSION", b"2.0.0\n".as_slice()),
        ("SKILL.md", b"new skill bytes\n".as_slice()),
    ]);

    let concurrent = b"concurrent replacement bytes\n";
    let old = b"old verified bytes\n";
    let root = fixture.root();
    let remove_root = root.clone();
    let recreate_root = root.clone();
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback_ran = std::sync::Arc::clone(&hook_ran);
    let guard = install(UpdateHooks {
        before_quarantined_mode_lookup: Some(Box::new(|| {
            Err(std::io::Error::other(
                "injected quarantined mode lookup failure",
            ))
        })),
        after_quarantined_mode_lookup_failure: Some(Box::new(move |entry, _path| {
            fs::remove_file(remove_root.join(entry)).expect("remove verified quarantine entry");
        })),
        before_missing_quarantine_restore: Some(Box::new(move |_entry, path| {
            fs::write(recreate_root.join(path), concurrent)
                .expect("recreate original path concurrently");
            callback_ran.store(true, std::sync::atomic::Ordering::SeqCst);
        })),
        ..Default::default()
    });
    let result = super::run_at(&root, Scope::Project, false, false);
    drop(guard);
    let error = result
        .expect_err("mode lookup failure must abort update")
        .to_string();
    assert!(error.contains("injected quarantined mode lookup failure"));
    assert!(
        hook_ran.load(std::sync::atomic::Ordering::SeqCst),
        "the concurrent recreation hook must run"
    );

    assert_eq!(
        fs::read(skill.join("obsolete.txt")).expect("concurrent original must remain"),
        concurrent,
        "rollback must preserve concurrent bytes byte-for-byte"
    );
    let actual = snapshot(&skill);
    assert!(
        actual.values().any(|bytes| bytes == old),
        "old verified bytes must remain available under quarantine or recovery"
    );
    assert_eq!(
        fs::read(skill.join("SKILL.md")).expect("old managed file must be restored"),
        b"old skill bytes\n"
    );
    assert_eq!(
        fs::read(sentinel).expect("unrelated file must remain"),
        b"unrelated bytes\n"
    );
}
