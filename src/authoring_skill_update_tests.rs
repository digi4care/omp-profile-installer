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
        before_obsolete_removal: None,
    });
    let result = super::run_at(&fixture.root(), Scope::Project, false, false);
    drop(guard);
    assert!(result.is_err(), "injected update must fail");
    assert_eq!(
        snapshot(&fixture.skill()),
        before,
        "failed update changed payload or manifest"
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
    let hook_path = obsolete.clone();
    let guard = install(UpdateHooks {
        after_first_payload_write: None,
        before_obsolete_removal: Some(Box::new(move || {
            fs::write(&hook_path, b"concurrent edit\n").expect("edit obsolete file in hook");
        })),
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
    assert_eq!(
        actual
            .keys()
            .filter(|path| path.contains("quarantine") || path.contains("stray"))
            .count(),
        0,
        "unexpected quarantine/stray files"
    );
    assert_eq!(
        actual.keys().cloned().collect::<Vec<_>>(),
        vec![
            ".omp-profile-installer.json",
            "SKILL.md",
            "VERSION",
            "obsolete.md",
        ]
    );
}
