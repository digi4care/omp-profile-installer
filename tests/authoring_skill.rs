use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::symlink;

struct TestDir(PathBuf);

fn remove_inherited_git_environment(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
}

impl TestDir {
    fn new() -> Self {
        Self::with_payload(source_payload())
    }

    fn with_payload(payload: BTreeMap<PathBuf, Vec<u8>>) -> Self {
        static NEXT_TEST_DIR_ID: AtomicUsize = AtomicUsize::new(0);

        let path = loop {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is before UNIX epoch")
                .as_nanos();
            let sequence = NEXT_TEST_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "omp-profile-authoring-skill-{}-{unique}-{sequence}",
                std::process::id()
            ));

            match fs::create_dir(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("failed to create isolated test directory: {error}"),
            }
        };
        fs::create_dir(path.join("home")).expect("failed to create isolated HOME");
        create_remote_fixture(&path, &payload);
        Self(path)
    }

    fn command(&self, cwd: &Path) -> Command {
        let bare_remote = self.0.join("remote.git");
        let bare_remote_path = bare_remote
            .to_str()
            .expect("temporary bare remote path is not UTF-8");
        let mut command = Command::new(env!("CARGO_BIN_EXE_omp-profile"));
        remove_inherited_git_environment(&mut command);

        command
            .current_dir(cwd)
            .env_remove("OMP_HOME")
            .env_remove("OMP_PROFILE")
            .env("HOME", self.0.join("home"))
            .env("XDG_CONFIG_HOME", self.0.join("xdg-config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", cwd.parent().unwrap_or(cwd))
            .env("GIT_CONFIG_COUNT", "1")
            .env(
                "GIT_CONFIG_KEY_0",
                format!("url.file://{bare_remote_path}.insteadOf"),
            )
            .env(
                "GIT_CONFIG_VALUE_0",
                "https://github.com/digi4care/omp-profile-installer.git",
            );
        command
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install_authoring_skill(temp: &TestDir, cwd: &Path, scope: &str, dry_run: bool) -> Output {
    let mut command = temp.command(cwd);
    command.args(["install", "--authoring-skill", "--scope", scope]);
    if dry_run {
        command.arg("--dry-run");
    }
    command.output().expect("failed to execute omp-profile")
}

fn collect_files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let mut children = fs::read_dir(directory)
            .expect("failed to read skill directory")
            .map(|entry| entry.expect("failed to read skill entry").path())
            .collect::<Vec<_>>();
        children.sort();
        for path in children {
            let metadata = fs::symlink_metadata(&path).expect("failed to inspect skill entry");
            assert!(
                !metadata.file_type().is_symlink(),
                "skill payload unexpectedly contains a symlink: {}",
                path.display()
            );
            if metadata.is_dir() {
                visit(root, &path, files);
            } else if metadata.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .expect("skill file escaped its root")
                    .to_path_buf();
                files.insert(
                    relative,
                    fs::read(&path).expect("failed to read skill file"),
                );
            } else {
                panic!(
                    "skill payload contains a non-file entry: {}",
                    path.display()
                );
            }
        }
    }

    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn source_payload() -> BTreeMap<PathBuf, Vec<u8>> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(".agents/skills/omp-profiles");
    let mut files = collect_files(&source);
    files.remove(Path::new(".omp-profile-installer.json"));
    assert!(!files.is_empty(), "source authoring skill payload is empty");
    files
}

fn assert_installed_payload(target: &Path) {
    let source = source_payload();
    let version = std::str::from_utf8(
        source
            .get(Path::new("VERSION"))
            .expect("source skill payload has no VERSION"),
    )
    .expect("source skill VERSION is not UTF-8")
    .trim();
    assert_installed_payload_matches(target, &source, version);
}

fn assert_installed_payload_matches(
    target: &Path,
    expected_payload: &BTreeMap<PathBuf, Vec<u8>>,
    expected_version: &str,
) {
    let mut installed = collect_files(target);
    let manifest = installed
        .remove(Path::new(".omp-profile-installer.json"))
        .expect("installed authoring skill has no installer manifest");
    let manifest: serde_json::Value =
        serde_json::from_slice(&manifest).expect("installer manifest is not valid JSON");
    assert_eq!(manifest["version"], expected_version);
    assert_eq!(
        installed, *expected_payload,
        "installed authoring-skill payload differs from the expected source payload"
    );
}

fn snapshot_tree(root: &Path) -> Option<Vec<(PathBuf, u8, Vec<u8>)>> {
    fn visit(root: &Path, directory: &Path, entries: &mut Vec<(PathBuf, u8, Vec<u8>)>) {
        let mut children = fs::read_dir(directory)
            .expect("failed to read filesystem snapshot directory")
            .map(|entry| {
                entry
                    .expect("failed to read filesystem snapshot entry")
                    .path()
            })
            .collect::<Vec<_>>();
        children.sort();
        for path in children {
            let relative = path
                .strip_prefix(root)
                .expect("filesystem snapshot entry escaped its root")
                .to_path_buf();
            let metadata = fs::symlink_metadata(&path).expect("failed to inspect snapshot entry");
            if metadata.file_type().is_symlink() {
                entries.push((
                    relative,
                    2,
                    fs::read_link(path)
                        .expect("failed to read snapshot symlink")
                        .to_string_lossy()
                        .as_bytes()
                        .to_vec(),
                ));
            } else if metadata.is_dir() {
                entries.push((relative, 1, Vec::new()));
                visit(root, &path, entries);
            } else {
                entries.push((
                    relative,
                    3,
                    fs::read(path).expect("failed to read snapshot file"),
                ));
            }
        }
    }

    if fs::symlink_metadata(root).is_err() {
        return None;
    }
    let mut entries = Vec::new();
    visit(root, root, &mut entries);
    Some(entries)
}

fn create_git_directory(project: &Path) {
    fs::create_dir_all(project.join(".git")).expect("failed to create Git root marker");
}

fn create_worktree_git_file(temp: &TestDir, project: &Path) {
    let git_dir = temp.0.join("git-metadata/worktrees/authoring-skill");
    fs::create_dir_all(&git_dir).expect("failed to create worktree Git metadata");
    fs::write(
        project.join(".git"),
        format!("gitdir: {}\n", git_dir.display()),
    )
    .expect("failed to create worktree .git file");
}
fn run_git(cwd: &Path, args: &[&str]) {
    let empty_config = cwd.join(".omp-profile-empty-gitconfig");
    fs::write(&empty_config, []).expect("failed to create isolated Git config");

    let mut command = Command::new("git");
    command
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", &empty_config)
        .env("GIT_CONFIG_GLOBAL", &empty_config)
        .env("GIT_CEILING_DIRECTORIES", cwd.parent().unwrap_or(cwd))
        .current_dir(cwd)
        .args(["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
        .args(args);
    for key in ["PATH", "SystemRoot", "WINDIR", "TMP", "TEMP"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }

    let result = command.output();
    fs::remove_file(&empty_config).expect("failed to remove isolated Git config");
    let output =
        result.unwrap_or_else(|error| panic!("failed to execute git {}: {error}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed:\nstdout:\n{}\nstderr:\n{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn managed_update_refuses_empty_directory_at_new_payload_file_path_in_normal_and_dry_run() {
    let mut violations = Vec::new();
    for dry_run in [false, true] {
        let initial_payload = skill_payload("1.0.0", "# Managed empty-directory fixture\n");
        let temp = TestDir::with_payload(initial_payload.clone());
        let project = temp.0.join("project");
        fs::create_dir_all(&project).expect("failed to create isolated project");
        run_git(&project, &["init"]);

        let initial_output = install_authoring_skill(&temp, &project, "project", false);
        assert!(
            initial_output.status.success(),
            "initial empty-directory fixture install failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&initial_output.stdout),
            String::from_utf8_lossy(&initial_output.stderr)
        );
        let installed_skill = project.join(".agents/skills/omp-profiles");
        let new_path = PathBuf::from("new-payload-file.txt");
        let updated_payload = BTreeMap::from([
            (PathBuf::from("VERSION"), b"1.1.0\n".to_vec()),
            (
                PathBuf::from("SKILL.md"),
                b"# Managed empty-directory fixture, updated\n".to_vec(),
            ),
            (new_path.clone(), b"new payload file\n".to_vec()),
        ]);
        fs::create_dir(installed_skill.join(&new_path))
            .expect("failed to create empty directory at new payload path");
        publish_remote_skill_payload(&temp, &updated_payload);
        let before = snapshot_tree(&temp.0);

        let output = install_authoring_skill(&temp, &project, "project", dry_run);
        let diagnostic = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let mode = if dry_run { "dry-run" } else { "normal update" };
        if output.status.success() {
            violations.push(format!(
                "{mode} unexpectedly accepted the empty directory at new-payload-file.txt:\n{diagnostic}"
            ));
        }
        if !diagnostic.contains("new-payload-file.txt") {
            violations.push(format!(
                "{mode} refusal did not identify new-payload-file.txt:\n{diagnostic}"
            ));
        }
        if snapshot_tree(&temp.0) != before {
            violations.push(format!(
                "{mode} refusal changed the managed tree or other fixture data"
            ));
        }
        if !installed_skill.join(&new_path).is_dir() {
            violations.push(format!(
                "{mode} refusal changed the empty directory at new-payload-file.txt"
            ));
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn fresh_install_rejects_payload_child_beneath_reserved_manifest_before_writes() {
    let manifest_path = ".omp-profile-installer.json";
    let payload = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.0.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Reserved manifest path fixture\n".to_vec(),
        ),
        (
            PathBuf::from(format!("{manifest_path}/child")),
            b"reserved child payload\n".to_vec(),
        ),
    ]);
    let temp = TestDir::with_payload(payload);
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    create_git_directory(&project);
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", false);
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "fresh install unexpectedly accepted payload beneath reserved manifest path:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains(manifest_path),
        "reserved manifest path refusal did not identify {manifest_path}:\n{diagnostic}"
    );
    assert!(
        !project.join(".agents/skills/omp-profiles").exists(),
        "fresh install wrote a skill directory before refusing reserved manifest child"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "reserved manifest child refusal changed filesystem data"
    );
}

#[test]
fn refuses_to_adopt_unmanaged_skill_directory_with_matching_payload_subset() {
    let payload = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.0.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Unmanaged subset fixture\n".to_vec(),
        ),
        (
            PathBuf::from("extra.md"),
            b"additional payload file\n".to_vec(),
        ),
    ]);
    let temp = TestDir::with_payload(payload.clone());
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    create_git_directory(&project);

    let installed_skill = project.join(".agents/skills/omp-profiles");
    let existing_files = BTreeMap::from([
        (
            PathBuf::from("VERSION"),
            payload[Path::new("VERSION")].clone(),
        ),
        (
            PathBuf::from("SKILL.md"),
            payload[Path::new("SKILL.md")].clone(),
        ),
    ]);
    for (relative, bytes) in &existing_files {
        let path = installed_skill.join(relative);
        fs::create_dir_all(path.parent().expect("existing skill file has no parent"))
            .expect("failed to create unmanaged skill directory");
        fs::write(path, bytes).expect("failed to write unmanaged skill file");
    }
    assert_ne!(
        existing_files, payload,
        "unmanaged fixture must contain only a proper subset of the payload"
    );
    assert_eq!(
        collect_files(&installed_skill),
        existing_files,
        "unmanaged fixture files must match the corresponding payload bytes"
    );
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", false);
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "installer unexpectedly adopted an unmanaged skill directory containing a matching payload subset:\n{diagnostic}"
    );
    assert_eq!(
        collect_files(&installed_skill),
        existing_files,
        "refusing unmanaged skill adoption changed its existing files"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "refusing unmanaged skill adoption changed filesystem data"
    );
}

fn skill_payload(version: &str, skill_md: &str) -> BTreeMap<PathBuf, Vec<u8>> {
    BTreeMap::from([
        (
            PathBuf::from("VERSION"),
            format!("{version}\n").into_bytes(),
        ),
        (PathBuf::from("SKILL.md"), skill_md.as_bytes().to_vec()),
    ])
}

fn create_remote_fixture(root: &Path, payload: &BTreeMap<PathBuf, Vec<u8>>) {
    let source = root.join("remote-source");
    let skill = source.join(".agents/skills/omp-profiles");
    for (relative, bytes) in payload {
        let path = skill.join(relative);
        fs::create_dir_all(path.parent().expect("skill payload file has no parent"))
            .expect("failed to create remote skill payload directory");
        fs::write(path, bytes).expect("failed to write remote skill payload file");
    }

    run_git(&source, &["init"]);
    run_git(&source, &["config", "user.name", "Authoring Skill Test"]);
    run_git(
        &source,
        &[
            "config",
            "user.email",
            "authoring-skill-test@example.invalid",
        ],
    );
    run_git(&source, &["add", ".agents/skills/omp-profiles"]);
    run_git(&source, &["commit", "-m", "add remote authoring skill"]);
    run_git(&source, &["branch", "-M", "main"]);

    let bare_remote = root.join("remote.git");
    fs::create_dir_all(&bare_remote).expect("failed to create bare remote directory");
    run_git(&bare_remote, &["init", "--bare"]);
    let bare_remote_path = bare_remote
        .to_str()
        .expect("temporary bare remote path is not UTF-8");
    run_git(&source, &["remote", "add", "origin", bare_remote_path]);
    run_git(&source, &["push", "origin", "main"]);
    run_git(&bare_remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
}

fn publish_remote_skill_version(temp: &TestDir, version: &str, skill_md: &str) {
    let source = temp.0.join("remote-source");
    let skill = source.join(".agents/skills/omp-profiles");
    fs::write(skill.join("VERSION"), format!("{version}\n"))
        .expect("failed to update remote skill VERSION");
    fs::write(skill.join("SKILL.md"), skill_md).expect("failed to update remote skill SKILL.md");
    run_git(&source, &["add", ".agents/skills/omp-profiles"]);
    run_git(
        &source,
        &["commit", "-m", "publish updated authoring skill"],
    );
    run_git(&source, &["push", "origin", "main"]);
}

#[test]
fn installs_missing_authoring_skill_from_remote_snapshot() {
    let expected_payload = skill_payload(
        "1.0.0",
        "# Remote fixture skill\n\nDistinctive content from the remote snapshot.\n",
    );
    let temp = TestDir::with_payload(expected_payload.clone());
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    run_git(&project, &["init"]);

    let output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        output.status.success(),
        "remote authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let installed_skill = project.join(".agents/skills/omp-profiles");
    assert!(
        installed_skill.is_dir(),
        "remote authoring skill was not installed at {}",
        installed_skill.display()
    );
    assert_installed_payload_matches(&installed_skill, &expected_payload, "1.0.0");
}

#[test]
fn updates_older_managed_authoring_skill_from_new_remote_version() {
    let initial_payload = skill_payload(
        "1.0.0",
        "# Remote fixture skill\n\nOriginal managed content.\n",
    );
    let temp = TestDir::with_payload(initial_payload);
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    run_git(&project, &["init"]);

    let initial_output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        initial_output.status.success(),
        "initial authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&initial_output.stdout),
        String::from_utf8_lossy(&initial_output.stderr)
    );

    let updated_content = "# Remote fixture skill\n\nDistinctive content from version 1.1.0.\n";
    publish_remote_skill_version(&temp, "1.1.0", updated_content);

    let update_output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        update_output.status.success(),
        "updated authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&update_output.stdout),
        String::from_utf8_lossy(&update_output.stderr)
    );

    let installed_skill = project.join(".agents/skills/omp-profiles");
    assert_eq!(
        fs::read_to_string(installed_skill.join("VERSION"))
            .expect("failed to read updated skill VERSION"),
        "1.1.0\n"
    );
    assert_eq!(
        fs::read_to_string(installed_skill.join("SKILL.md"))
            .expect("failed to read updated skill SKILL.md"),
        updated_content
    );
}

#[test]
fn refuses_downgrade_of_managed_authoring_skill_without_changes() {
    let initial_payload = skill_payload(
        "1.1.0",
        "# Remote fixture skill\n\nManaged content from version 1.1.0.\n",
    );
    let temp = TestDir::with_payload(initial_payload);
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    run_git(&project, &["init"]);

    let initial_output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        initial_output.status.success(),
        "initial authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&initial_output.stdout),
        String::from_utf8_lossy(&initial_output.stderr)
    );

    let installed_skill = project.join(".agents/skills/omp-profiles");
    let installed_snapshot =
        snapshot_tree(&installed_skill).expect("initially installed skill is missing");
    publish_remote_skill_version(
        &temp,
        "1.0.0",
        "# Remote fixture skill\n\nDifferent content from downgraded version 1.0.0.\n",
    );

    let downgrade_output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        !downgrade_output.status.success(),
        "downgrade unexpectedly succeeded:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&downgrade_output.stdout),
        String::from_utf8_lossy(&downgrade_output.stderr)
    );
    assert_eq!(
        snapshot_tree(&installed_skill).expect("installed skill disappeared after refusal"),
        installed_snapshot,
        "installed authoring-skill changed after downgrade was refused"
    );
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&downgrade_output.stdout),
        String::from_utf8_lossy(&downgrade_output.stderr)
    );
    assert!(
        diagnostic.to_lowercase().contains("downgrade")
            && diagnostic.contains("1.1.0")
            && diagnostic.contains("1.0.0"),
        "downgrade error did not identify the downgrade and both versions:\n{diagnostic}"
    );
}

#[test]
fn project_scope_installs_authoring_skill_under_omp_profiles_name() {
    let temp = TestDir::new();
    let project = temp.0.join("project");
    create_git_directory(&project);

    let output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        output.status.success(),
        "project authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let installed_skill = project.join(".agents/skills/omp-profiles");
    assert!(
        installed_skill.is_dir(),
        "renamed authoring skill was not installed at {}",
        installed_skill.display()
    );
    let skill_md = fs::read_to_string(installed_skill.join("SKILL.md"))
        .expect("failed to read installed SKILL.md");
    let frontmatter = skill_md
        .strip_prefix("---\n")
        .and_then(|remaining| remaining.split_once("\n---"))
        .map(|(frontmatter, _)| frontmatter)
        .expect("installed SKILL.md has no YAML frontmatter");
    assert!(
        frontmatter
            .lines()
            .any(|line| line.trim() == "name: omp-profiles"),
        "installed SKILL.md frontmatter does not declare name: omp-profiles:\n{frontmatter}"
    );
    assert!(
        !project.join(".agents/skills/omp-profiles-skill").exists(),
        "old authoring-skill destination still exists"
    );
}
#[test]
fn project_install_preserves_preexisting_legacy_authoring_skill() {
    let temp = TestDir::new();
    let project = temp.0.join("project");
    create_git_directory(&project);

    let legacy_skill = project.join(".agents/skills/omp-profiles-skill");
    let legacy_files = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.0.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Legacy authoring skill\n\nKeep these bytes unchanged.\n".to_vec(),
        ),
        (
            PathBuf::from(".omp-profile-installer.json"),
            b"{\n  \"version\": \"1.0.0\",\n  \"files\": {}\n}\n".to_vec(),
        ),
        (
            PathBuf::from("legacy-resource.txt"),
            b"legacy-only content\n".to_vec(),
        ),
    ]);
    for (relative, bytes) in &legacy_files {
        let path = legacy_skill.join(relative);
        fs::create_dir_all(path.parent().expect("legacy file has no parent"))
            .expect("failed to create legacy skill directory");
        fs::write(path, bytes).expect("failed to write legacy skill file");
    }

    let legacy_before = collect_files(&legacy_skill);
    let output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        output.status.success(),
        "project authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(
        collect_files(&legacy_skill),
        legacy_before,
        "installing the renamed authoring skill changed the legacy skill files or manifest"
    );
    assert_installed_payload(&project.join(".agents/skills/omp-profiles"));
}

#[test]
fn project_scope_installs_source_payload_at_git_root_from_nested_directory() {
    let temp = TestDir::new();
    let project = temp.0.join("project");
    create_git_directory(&project);
    let nested = project.join("nested/package/subdirectory");
    fs::create_dir_all(&nested).expect("failed to create nested project directory");

    let output = install_authoring_skill(&temp, &nested, "project", false);
    assert!(
        output.status.success(),
        "project authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_installed_payload(&project.join(".agents/skills/omp-profiles"));
}

#[test]
fn project_scope_accepts_worktree_dot_git_file() {
    let temp = TestDir::new();
    let project = temp.0.join("worktree");
    fs::create_dir_all(&project).expect("failed to create worktree root");
    create_worktree_git_file(&temp, &project);
    let nested = project.join("packages/example");
    fs::create_dir_all(&nested).expect("failed to create nested worktree directory");

    let output = install_authoring_skill(&temp, &nested, "project", false);
    assert!(
        output.status.success(),
        "project authoring-skill install failed for a worktree .git file:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_installed_payload(&project.join(".agents/skills/omp-profiles"));
}

#[test]
fn project_scope_rejects_non_repository_without_mutating_filesystem() {
    let temp = TestDir::new();
    let cwd = temp.0.join("outside-git");
    fs::create_dir_all(&cwd).expect("failed to create non-repository working directory");
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &cwd, "project", false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("unexpected argument '--authoring-skill'"),
        "authoring-skill mode was rejected as an unsupported option instead of checking Git scope:\n{stderr}"
    );
    assert!(
        !output.status.success(),
        "project scope unexpectedly installed outside a Git repository:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "project scope without a Git root changed the filesystem"
    );
}

#[test]
fn global_scope_installs_source_payload_under_isolated_home() {
    let temp = TestDir::new();
    let cwd = temp.0.join("outside-git");
    fs::create_dir_all(&cwd).expect("failed to create non-repository working directory");

    let output = install_authoring_skill(&temp, &cwd, "global", false);
    assert!(
        output.status.success(),
        "global authoring-skill install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_installed_payload(&temp.0.join("home/.agents/skills/omp-profiles"));
}

#[test]
fn global_scope_requires_home_and_leaves_filesystem_unchanged() {
    let temp = TestDir::new();
    let cwd = temp.0.join("outside-git");
    fs::create_dir_all(&cwd).expect("failed to create non-repository working directory");
    let before = snapshot_tree(&temp.0);

    let mut command = temp.command(&cwd);
    command
        .env_remove("HOME")
        .args(["install", "--authoring-skill", "--scope", "global"]);
    let output = command.output().expect("failed to execute omp-profile");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "global authoring-skill install unexpectedly succeeded without HOME:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("HOME is not set"),
        "global authoring-skill install did not report the missing HOME clearly:\n{stderr}"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "global authoring-skill install without HOME changed the filesystem"
    );
}

#[test]
fn dry_run_leaves_project_and_global_filesystems_unchanged() {
    for scope in ["project", "global"] {
        let temp = TestDir::new();
        let cwd = if scope == "project" {
            let project = temp.0.join("project");
            create_git_directory(&project);
            let nested = project.join("nested");
            fs::create_dir_all(&nested).expect("failed to create nested project directory");
            nested
        } else {
            let cwd = temp.0.join("outside-git");
            fs::create_dir_all(&cwd).expect("failed to create non-repository working directory");
            cwd
        };
        let before = snapshot_tree(&temp.0);

        let output = install_authoring_skill(&temp, &cwd, scope, true);
        assert!(
            output.status.success(),
            "{scope} authoring-skill dry-run failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            snapshot_tree(&temp.0),
            before,
            "{scope} authoring-skill dry-run changed the filesystem"
        );
    }
}

#[test]
fn conflicting_skill_file_is_refused_without_overwriting_existing_data() {
    let temp = TestDir::new();
    let project = temp.0.join("project");
    create_git_directory(&project);
    let target = project.join(".agents/skills/omp-profiles");
    fs::create_dir_all(&target).expect("failed to seed conflicting skill directory");
    let conflict_path = target.join("SKILL.md");
    let conflict = b"user-owned conflicting skill\n";
    fs::write(&conflict_path, conflict).expect("failed to seed conflicting skill file");
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("unexpected argument '--authoring-skill'"),
        "authoring-skill mode was rejected as an unsupported option instead of reaching conflict handling:\n{stderr}"
    );
    assert!(
        !output.status.success(),
        "authoring-skill install unexpectedly accepted a conflicting user file:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert_eq!(fs::read(conflict_path).unwrap(), conflict);
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "conflict refusal changed other filesystem data"
    );
}

#[cfg(unix)]
#[test]
fn symlinked_skill_target_is_refused_without_writing_through_link() {
    let temp = TestDir::new();
    let project = temp.0.join("project");
    create_git_directory(&project);
    let skills_dir = project.join(".agents/skills");
    fs::create_dir_all(&skills_dir).expect("failed to create skill parent directory");
    let outside = temp.0.join("outside-target");
    fs::create_dir_all(&outside).expect("failed to create symlink destination");
    let target = skills_dir.join("omp-profiles");
    symlink(&outside, &target).expect("failed to create symlinked skill target");
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("unexpected argument '--authoring-skill'"),
        "authoring-skill mode was rejected as an unsupported option instead of reaching symlink handling:\n{stderr}"
    );
    assert!(
        !output.status.success(),
        "authoring-skill install unexpectedly accepted a symlinked target:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert_eq!(fs::read_link(&target).unwrap(), outside);
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "symlink refusal changed filesystem data"
    );
}
fn publish_remote_skill_payload(temp: &TestDir, payload: &BTreeMap<PathBuf, Vec<u8>>) {
    let source = temp.0.join("remote-source");
    let skill = source.join(".agents/skills/omp-profiles");
    fs::remove_dir_all(&skill).expect("failed to remove prior remote skill payload");
    for (relative, bytes) in payload {
        let path = skill.join(relative);
        fs::create_dir_all(path.parent().expect("skill payload file has no parent"))
            .expect("failed to create updated remote skill directory");
        fs::write(path, bytes).expect("failed to write updated remote skill payload");
    }
    run_git(&source, &["add", "-A", ".agents/skills/omp-profiles"]);
    run_git(
        &source,
        &["commit", "-m", "publish transitioned skill payload"],
    );
    run_git(&source, &["push", "origin", "main"]);
}

fn prepare_managed_file_to_directory_transition() -> (TestDir, PathBuf) {
    let initial_payload = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.0.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Managed transition fixture\n".to_vec(),
        ),
        (
            PathBuf::from("settings"),
            b"managed file before transition\n".to_vec(),
        ),
    ]);
    let temp = TestDir::with_payload(initial_payload.clone());
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    run_git(&project, &["init"]);

    let initial_output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        initial_output.status.success(),
        "initial transition fixture install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&initial_output.stdout),
        String::from_utf8_lossy(&initial_output.stderr)
    );
    assert_installed_payload_matches(
        &project.join(".agents/skills/omp-profiles"),
        &initial_payload,
        "1.0.0",
    );

    let updated_payload = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.1.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Managed transition fixture, updated\n".to_vec(),
        ),
        (
            PathBuf::from("settings/nested.yaml"),
            b"managed nested file after transition\n".to_vec(),
        ),
    ]);
    publish_remote_skill_payload(&temp, &updated_payload);
    (temp, project)
}
fn prepare_managed_directory_to_file_transition() -> (TestDir, PathBuf) {
    let initial_payload = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.0.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Managed transition fixture\n".to_vec(),
        ),
        (
            PathBuf::from("settings/nested.yaml"),
            b"managed nested file before transition\n".to_vec(),
        ),
    ]);
    let temp = TestDir::with_payload(initial_payload.clone());
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    run_git(&project, &["init"]);

    let initial_output = install_authoring_skill(&temp, &project, "project", false);
    assert!(
        initial_output.status.success(),
        "initial transition fixture install failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&initial_output.stdout),
        String::from_utf8_lossy(&initial_output.stderr)
    );
    assert_installed_payload_matches(
        &project.join(".agents/skills/omp-profiles"),
        &initial_payload,
        "1.0.0",
    );

    let updated_payload = BTreeMap::from([
        (PathBuf::from("VERSION"), b"1.1.0\n".to_vec()),
        (
            PathBuf::from("SKILL.md"),
            b"# Managed transition fixture, updated\n".to_vec(),
        ),
        (
            PathBuf::from("settings"),
            b"managed file after transition\n".to_vec(),
        ),
    ]);
    publish_remote_skill_payload(&temp, &updated_payload);
    (temp, project)
}

#[test]
fn managed_update_rejects_nested_directory_to_file_transition_without_mutation() {
    let (temp, project) = prepare_managed_directory_to_file_transition();
    let installed_skill = project.join(".agents/skills/omp-profiles");
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", false);
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "managed directory-to-file transition unexpectedly succeeded:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains("settings"),
        "transition refusal did not identify the conflicting settings path:\n{diagnostic}"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "directory-to-file transition refusal changed the managed tree or other fixture data"
    );
    assert!(
        installed_skill.join("settings/nested.yaml").is_file(),
        "the old managed nested file path was changed during transition refusal"
    );
}

#[test]
fn managed_update_rejects_file_to_nested_directory_transition_without_mutation() {
    let (temp, project) = prepare_managed_file_to_directory_transition();
    let installed_skill = project.join(".agents/skills/omp-profiles");
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", false);
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "managed file-to-directory transition unexpectedly succeeded:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains("settings"),
        "transition refusal did not identify the conflicting settings path:\n{diagnostic}"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "file-to-directory transition refusal changed the managed tree or other fixture data"
    );
    assert!(
        installed_skill.join("settings").is_file(),
        "the old managed file path was changed during transition refusal"
    );
}

#[test]
fn managed_update_dry_run_rejects_file_to_nested_directory_transition() {
    let (temp, project) = prepare_managed_file_to_directory_transition();
    let before = snapshot_tree(&temp.0);

    let output = install_authoring_skill(&temp, &project, "project", true);
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "managed file-to-directory transition dry-run unexpectedly reported success:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains("settings"),
        "transition dry-run refusal did not identify the conflicting settings path:\n{diagnostic}"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "file-to-directory transition dry-run changed the filesystem"
    );
}

#[cfg(unix)]
#[test]
fn intermediate_symlink_in_cloned_skill_payload_is_refused_without_reading_outside_snapshot() {
    let payload = skill_payload(
        "1.0.0",
        "# Outside snapshot\n\nThis payload is reached only through a symlink.\n",
    );
    let temp = TestDir::with_payload(payload.clone());
    let project = temp.0.join("project");
    fs::create_dir_all(&project).expect("failed to create isolated project");
    create_git_directory(&project);

    let outside = temp.0.join("outside-snapshot");
    let outside_agents = outside.join(".agents");
    let outside_skill = outside_agents.join("skills/omp-profiles");
    for (relative, bytes) in &payload {
        let path = outside_skill.join(relative);
        fs::create_dir_all(path.parent().expect("skill payload file has no parent"))
            .expect("failed to create outside-snapshot payload directory");
        fs::write(path, bytes).expect("failed to write outside-snapshot payload");
    }

    let remote_source = temp.0.join("remote-source");
    fs::remove_dir_all(remote_source.join(".agents"))
        .expect("failed to remove regular remote skill directory");
    symlink(&outside_agents, remote_source.join(".agents"))
        .expect("failed to create intermediate source-payload symlink");
    run_git(&remote_source, &["add", "-A"]);
    run_git(
        &remote_source,
        &["commit", "-m", "replace source payload parent with symlink"],
    );
    run_git(&remote_source, &["push", "origin", "main"]);

    let before = snapshot_tree(&temp.0);
    let output = install_authoring_skill(&temp, &project, "project", false);
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "authoring-skill install followed an intermediate symlink outside the pinned snapshot:\n{diagnostic}"
    );
    assert!(
        diagnostic.to_lowercase().contains("symlink"),
        "source-payload symlink refusal was not identified clearly:\n{diagnostic}"
    );
    assert!(
        !project.join(".agents/skills/omp-profiles").exists(),
        "payload reached through the intermediate symlink was installed"
    );
    assert_eq!(
        snapshot_tree(&temp.0),
        before,
        "refusing an intermediate source-payload symlink changed filesystem data"
    );
}
