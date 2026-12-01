use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::symlink;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before UNIX epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "omp-profile-authoring-skill-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(path.join("home")).expect("failed to create isolated HOME");
        Self(path)
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_omp-profile"));
        command
            .current_dir(cwd)
            .env_remove("OMP_HOME")
            .env_remove("OMP_PROFILE")
            .env("HOME", self.0.join("home"))
            .env("XDG_CONFIG_HOME", self.0.join("xdg-config"))
            .env("XDG_STATE_HOME", self.0.join("state"));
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
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(".agents/skills/omp-profile-authoring");
    let files = collect_files(&source);
    assert!(!files.is_empty(), "source authoring skill payload is empty");
    files
}

fn assert_installed_payload(target: &Path) {
    assert_eq!(
        collect_files(target),
        source_payload(),
        "installed authoring-skill files or bytes differ from the source-tree payload"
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
    assert_installed_payload(&project.join(".agents/skills/omp-profile-authoring"));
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
    assert_installed_payload(&project.join(".agents/skills/omp-profile-authoring"));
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
    assert_installed_payload(&temp.0.join("home/.agents/skills/omp-profile-authoring"));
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
    let target = project.join(".agents/skills/omp-profile-authoring");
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
    let target = skills_dir.join("omp-profile-authoring");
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
