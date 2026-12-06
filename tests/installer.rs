#[cfg(unix)]
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};

const PROFILE: &str = "digital-product-studio";
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before UNIX epoch")
            .as_nanos();
        Self::create_with_timestamp(unique)
    }

    fn create_with_timestamp(unique: u128) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "omp-profile-installer-{}-{unique}-{id}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("failed to create isolated test directory");
        Self(path)
    }

    fn state_home(&self) -> PathBuf {
        self.0.join("state")
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn resolve_test_path(path: &Path) -> String {
    let resolved = if let Ok(canonical) = fs::canonicalize(path) {
        canonical
    } else {
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let mut missing = Vec::new();
        let mut base = absolute.as_path();
        let mut resolved = None;
        while let Some(parent) = base.parent() {
            let Some(name) = base.file_name() else {
                break;
            };
            missing.push(name.to_os_string());
            base = parent;
            if let Ok(canonical) = fs::canonicalize(base) {
                let mut path = canonical;
                for part in missing.iter().rev() {
                    path.push(part);
                }
                resolved = Some(normalize_test_path(&path));
                break;
            }
        }
        resolved.unwrap_or_else(|| normalize_test_path(&absolute))
    };
    resolved
        .to_str()
        .expect("test path is not UTF-8")
        .to_owned()
}

fn normalize_test_path(path: &Path) -> PathBuf {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::RootDir => parts.clear(),
            std::path::Component::Normal(segment) => parts.push(segment.to_os_string()),
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::CurDir => {}
            std::path::Component::Prefix(prefix) => {
                parts.push(prefix.as_os_str().to_os_string());
            }
        }
    }
    let mut normalized = PathBuf::from("/");
    for part in parts {
        normalized.push(part);
    }
    normalized
}

#[test]
fn test_dir_creation_is_collision_resistant_under_concurrency() {
    const THREADS: usize = 16;
    let start = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
    let workers = (0..THREADS)
        .map(|_| {
            let start = std::sync::Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                TestDir::create_with_timestamp(42)
            })
        })
        .collect::<Vec<_>>();
    let results = workers
        .into_iter()
        .map(|worker| worker.join())
        .collect::<Vec<_>>();

    assert!(
        results.iter().all(Result::is_ok),
        "concurrent TestDir creation failed"
    );
    let dirs = results.into_iter().map(Result::unwrap).collect::<Vec<_>>();
    let paths = dirs.iter().map(|dir| dir.0.clone()).collect::<Vec<_>>();
    for (index, path) in paths.iter().enumerate() {
        assert!(
            path.is_dir(),
            "created test directory is missing: {}",
            path.display()
        );
        assert!(
            !paths[..index].contains(path),
            "concurrent TestDir instances share a path: {}",
            path.display()
        );
    }
    drop(dirs);
    for path in paths {
        assert!(
            !path.exists(),
            "TestDir did not clean up: {}",
            path.display()
        );
    }
}

fn cli_command(temp: &TestDir, cwd: &Path) -> Command {
    let home = temp.0.join("home");
    let xdg_config = temp.0.join("xdg-config");
    fs::create_dir_all(&home).expect("failed to create isolated HOME");
    fs::create_dir_all(&xdg_config).expect("failed to create isolated XDG_CONFIG_HOME");

    let mut command = Command::new(env!("CARGO_BIN_EXE_omp-profile"));
    command
        .current_dir(cwd)
        .env_remove("OMP_HOME")
        .env_remove("OMP_PROFILE")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg_config)
        .env("XDG_STATE_HOME", temp.state_home());
    command
}

fn run_cli_at(temp: &TestDir, agent_dir: &Path, cwd: &Path, args: &[&str]) -> Output {
    let mut command = cli_command(temp, cwd);
    command.args(args);
    if args.first() == Some(&"install") && !args.contains(&"--source") {
        let source = default_profile_source(temp);
        command.arg("--source").arg(source);
    }
    command
        .arg("--agent-dir")
        .arg(agent_dir)
        .output()
        .expect("failed to execute omp-profile")
}

fn run_cli(temp: &TestDir, agent_dir: &Path, args: &[&str]) -> Output {
    run_cli_at(temp, agent_dir, Path::new(env!("CARGO_MANIFEST_DIR")), args)
}

fn run_cli_with_skills(
    temp: &TestDir,
    agent_dir: &Path,
    skills_dir: &Path,
    args: &[&str],
) -> Output {
    let mut command = cli_command(temp, Path::new(env!("CARGO_MANIFEST_DIR")));
    command.args(args);
    if args.first() == Some(&"install") && !args.contains(&"--source") {
        let source = default_profile_source(temp);
        command.arg("--source").arg(source);
    }
    command
        .arg("--skills-dir")
        .arg(skills_dir)
        .arg("--agent-dir")
        .arg(agent_dir)
        .output()
        .expect("failed to execute omp-profile")
}

fn default_profile_source(temp: &TestDir) -> PathBuf {
    local_profile_source(
        temp,
        "task:\n  eager: always\n  autoParallel: on\n  maxConcurrency: 4\n  maxRecursionDepth: 2\ntool:\n  web:\n    enabled: true\n    merge: patch\n",
        &[
            ("RULES.md", b"# Installer fixture rules\n"),
            (
                "skills/marketing-charter/SKILL.md",
                b"# Marketing charter fixture\n",
            ),
            (
                "agents/marketing.md",
                b"---\nname: marketing\n---\nInstaller test fixture.\n",
            ),
        ],
    )
}

fn local_profile_source(temp: &TestDir, config: &str, files: &[(&str, &[u8])]) -> PathBuf {
    local_named_profile_source(temp, "source", PROFILE, config, files)
}

fn local_named_profile_source(
    temp: &TestDir,
    source_name: &str,
    profile_name: &str,
    config: &str,
    files: &[(&str, &[u8])],
) -> PathBuf {
    let source = temp.0.join(source_name);
    let profile = source.join("profiles").join(profile_name);
    let agent = profile.join("agent");
    fs::create_dir_all(&agent).expect("failed to create local profile fixture");
    fs::write(
        profile.join("config.yml"),
        format!(
            "name: {profile_name}\nversion: 1.0.0\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to write local profile metadata");
    fs::write(agent.join("config.yml"), config).expect("failed to write local profile config");
    for (relative, contents) in files {
        let path = agent.join(relative);
        fs::create_dir_all(path.parent().expect("profile file has no parent"))
            .expect("failed to create local profile file parent");
        fs::write(path, contents).expect("failed to write local profile file");
    }
    source
}

#[cfg(unix)]
fn run_cli_with_fake_omp(
    temp: &TestDir,
    default_agent_dir: &Path,
    profile_name: &str,
    profile_agent_dir: &Path,
    args: &[&str],
) -> Output {
    let bin_dir = temp.0.join("fake-omp-bin");
    fs::create_dir_all(&bin_dir).expect("failed to create fake PATH");
    let fake_omp = bin_dir.join("omp");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         if [ \"$1\" = \"--profile\" ]; then\n\
         \t[ \"$2\" = \"$OMP_TEST_PROFILE\" ] || exit 64\n\
         \tshift 2\n\
         \tif [ \"$1\" = \"config\" ] && [ \"$2\" = \"path\" ]; then\n\
         \t\tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \t\texit 0\n\
         \tfi\n\
         \texit 64\n\
         fi\n\
         if [ \"$1\" = \"config\" ] && [ \"$2\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(bin_dir).chain(std::env::split_paths(&inherited_path)),
    )
    .expect("failed to build isolated PATH");

    cli_command(temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args(args)
        .env("PATH", path)
        .env("OMP_TEST_AGENT_DIR", default_agent_dir)
        .env("OMP_TEST_PROFILE", profile_name)
        .env("OMP_TEST_PROFILE_AGENT_DIR", profile_agent_dir)
        .output()
        .expect("failed to execute omp-profile")
}

fn install_from_source(
    temp: &TestDir,
    agent_dir: &Path,
    source: &Path,
    extra_args: &[&str],
) -> Output {
    let source = source.to_str().expect("local source path is not UTF-8");
    let mut args = vec!["install", "--profile", PROFILE, "--source", source];
    args.extend_from_slice(extra_args);
    run_cli(temp, agent_dir, &args)
}
#[cfg(unix)]
fn run_install_from_source_with_path(
    temp: &TestDir,
    agent_dir: &Path,
    source: &Path,
    alias: &str,
    dry_run: bool,
    path: &Path,
) -> Output {
    let source = source.to_str().expect("local source path is not UTF-8");
    let profile = "path-preflight";
    let omp_log = temp.0.join("omp-invocations.log");
    let alias_marker = temp.0.join("omp-alias-created");
    let fake_omp = path.join("omp");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"--alias\" ]; then\n\
         \t: > \"$OMP_TEST_ALIAS_MARKER\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let mut command = cli_command(temp, Path::new(env!("CARGO_MANIFEST_DIR")));
    command
        .args([
            "install",
            "--profile",
            PROFILE,
            "--source",
            source,
            "--target-profile",
            profile,
            "--alias",
            alias,
        ])
        .env("PATH", path)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_PROFILE_AGENT_DIR", agent_dir)
        .env("OMP_TEST_OMP_LOG", omp_log)
        .env("OMP_TEST_ALIAS_MARKER", alias_marker);
    if dry_run {
        command.arg("--dry-run");
    }
    command.output().expect("failed to execute omp-profile")
}

#[cfg(unix)]
fn create_path_dir(temp: &TestDir) -> PathBuf {
    let path = temp.0.join("path");
    fs::create_dir(&path).expect("failed to create isolated PATH directory");
    path
}

#[cfg(unix)]
fn add_path_executable(path_dir: &Path, name: &str) -> PathBuf {
    let executable = path_dir.join(name);
    fs::write(&executable, b"#!/bin/sh\nexit 0\n")
        .expect("failed to create PATH executable fixture");
    let mut permissions = fs::metadata(&executable)
        .expect("failed to inspect PATH executable fixture")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&executable, permissions)
        .expect("failed to mark PATH executable fixture executable");
    executable
}

#[cfg(unix)]
fn assert_choose_another_alias_hint(stderr: &str) {
    let lower = stderr.to_ascii_lowercase();
    assert!(
        lower.contains("--alias")
            && (lower.contains("choose another")
                || lower.contains("choose a different")
                || lower.contains("use another")
                || lower.contains("use a different")),
        "error did not direct the user to choose another --alias:\n{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn installer_alias_preflight_refuses_path_executable_before_mutation() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    let executable = add_path_executable(&path_dir, "teddy");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let agent_dir = temp.0.join("agent");
    assert!(!agent_dir.exists(), "test target must begin absent");
    assert!(
        !temp.state_home().exists(),
        "test state home must begin absent"
    );

    let output =
        run_install_from_source_with_path(&temp, &agent_dir, &source, "teddy", false, &path_dir);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "install unexpectedly succeeded despite PATH executable collision; target_exists={}, state_home_exists={}, registry_exists={}\nstdout:\n{}\nstderr:\n{}",
        agent_dir.exists(),
        temp.state_home().exists(),
        temp.state_home().join("omp-profile/registry.json").exists(),
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("teddy"),
        "error did not name the colliding alias:\n{stderr}"
    );
    assert!(
        stderr.contains(executable.to_str().expect("executable path is not UTF-8")),
        "error did not include the full colliding executable path {}:\n{stderr}",
        executable.display()
    );
    assert_choose_another_alias_hint(&stderr);
    assert!(
        !agent_dir.exists(),
        "collision refusal created the install target"
    );
    assert!(
        !temp.state_home().exists(),
        "collision refusal created installer state"
    );
    assert!(
        !temp.0.join("omp-invocations.log").exists(),
        "PATH collision preflight invoked OMP before refusing the shell alias"
    );
}

#[cfg(unix)]
#[test]
fn installer_alias_preflight_refuses_path_executable_during_dry_run() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    let executable = add_path_executable(&path_dir, "teddy");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let agent_dir = temp.0.join("agent");

    let output =
        run_install_from_source_with_path(&temp, &agent_dir, &source, "teddy", true, &path_dir);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "dry-run unexpectedly succeeded despite PATH executable collision; target_exists={}, state_home_exists={}, registry_exists={}\nstdout:\n{}\nstderr:\n{}",
        agent_dir.exists(),
        temp.state_home().exists(),
        temp.state_home().join("omp-profile/registry.json").exists(),
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(stderr.contains("teddy"), "error omitted alias:\n{stderr}");
    assert!(
        stderr.contains(executable.to_str().expect("executable path is not UTF-8")),
        "error omitted full colliding executable path {}:\n{stderr}",
        executable.display()
    );
    assert_choose_another_alias_hint(&stderr);
    assert!(
        !agent_dir.exists(),
        "dry-run collision refusal created the install target"
    );
    assert!(
        !temp.state_home().exists(),
        "dry-run collision refusal created installer state"
    );
    assert!(
        !temp.0.join("omp-invocations.log").exists(),
        "PATH collision dry-run preflight invoked OMP before refusing the shell alias"
    );
}

#[cfg(unix)]
#[test]
fn installer_alias_preflight_allows_non_executable_path_file() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    let same_named_file = path_dir.join("teddy");
    fs::write(&same_named_file, b"not executable").expect("failed to create non-executable file");
    let mut permissions = fs::metadata(&same_named_file)
        .expect("failed to inspect non-executable file")
        .permissions();
    permissions.set_mode(0o644);
    fs::set_permissions(&same_named_file, permissions)
        .expect("failed to mark PATH fixture non-executable");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let agent_dir = temp.0.join("agent");

    let output =
        run_install_from_source_with_path(&temp, &agent_dir, &source, "teddy", false, &path_dir);
    assert_success(&output);
    assert_eq!(
        fs::read(agent_dir.join("payload.txt")).expect("install did not write its payload"),
        b"payload"
    );
    let registry: serde_json::Value = serde_json::from_slice(
        &fs::read(temp.state_home().join("omp-profile/registry.json"))
            .expect("successful install did not register its profile install ID"),
    )
    .expect("registry is not valid JSON");
    assert!(
        registry["aliases"]["path-preflight"].is_object(),
        "successful install did not register its profile install ID"
    );
}

#[cfg(unix)]
#[test]
fn installer_alias_preflight_allows_distinct_alias_when_other_executable_exists() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    add_path_executable(&path_dir, "teddy");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let agent_dir = temp.0.join("agent");

    let output = run_install_from_source_with_path(
        &temp,
        &agent_dir,
        &source,
        "omp-teddy",
        false,
        &path_dir,
    );
    assert_success(&output);
    assert_eq!(
        fs::read(agent_dir.join("payload.txt")).expect("install did not write its payload"),
        b"payload"
    );
    let registry: serde_json::Value = serde_json::from_slice(
        &fs::read(temp.state_home().join("omp-profile/registry.json"))
            .expect("successful install did not register its profile install ID"),
    )
    .expect("registry is not valid JSON");
    assert!(
        registry["aliases"]["path-preflight"].is_object(),
        "successful install did not register the profile install ID"
    );
    assert!(
        registry["aliases"]["teddy"].is_null(),
        "install registered the unrelated executable name instead of the profile install ID"
    );
}

#[cfg(unix)]
#[test]
fn installer_same_install_id_upsert_allows_alias_matching_path_executable() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    let profile = "path-install-id";
    let agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile)
        .join("agent");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let source = source.to_str().expect("source path is not UTF-8");
    let omp_log = temp.0.join("omp-invocations.log");
    let alias_marker = temp.0.join("omp-alias-created");
    let fake_omp = path_dir.join("omp");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"--alias\" ]; then\n\
         \t: > \"$OMP_TEST_ALIAS_MARKER\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");

    let first = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            PROFILE,
            "--source",
            source,
            "--target-profile",
            profile,
            "--install-id",
            "teddy",
        ])
        .env("PATH", &path_dir)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_PROFILE_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_OMP_LOG", &omp_log)
        .env("OMP_TEST_ALIAS_MARKER", &alias_marker)
        .output()
        .expect("failed to create the existing install ID");
    assert_success(&first);
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());
    add_path_executable(&path_dir, "teddy");

    let second = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            PROFILE,
            "--source",
            source,
            "--target-profile",
            profile,
            "--install-id",
            "teddy",
            "--alias",
            "teddy",
            "--dry-run",
        ])
        .env("PATH", &path_dir)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_PROFILE_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_OMP_LOG", &omp_log)
        .env("OMP_TEST_ALIAS_MARKER", &alias_marker)
        .output()
        .expect("failed to dry-run the same-install-ID upsert");
    assert_success(&second);
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "dry-run re-upsert changed target files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "dry-run re-upsert changed installer state"
    );
    let invocations = fs::read_to_string(&omp_log).expect("OMP invocation log is missing");
    let expected_config_path = format!("--profile {profile} config path");
    assert!(
        !invocations.is_empty()
            && invocations
                .lines()
                .all(|invocation| invocation == expected_config_path),
        "re-upsert invoked OMP shell-alias creation or another unexpected command:\n{invocations}"
    );
    assert!(
        !alias_marker.exists(),
        "dry-run re-upsert created the shell alias"
    );
}
#[cfg(unix)]
#[test]
fn installer_install_id_collision_refuses_another_target_without_mutation() {
    let temp = TestDir::new();
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let existing_agent_dir = temp.0.join("existing-agent");
    let requested_agent_dir = temp.0.join("requested-agent");
    let install_id = "registered-teddy";

    let initial = install_from_source(
        &temp,
        &existing_agent_dir,
        &source,
        &["--install-id", install_id],
    );
    assert_success(&initial);
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry_before = fs::read(&registry_path).expect("initial install omitted registry");
    let state_before = file_snapshot(&temp.state_home());
    let target_before = file_snapshot(&existing_agent_dir);

    let output = install_from_source(
        &temp,
        &requested_agent_dir,
        &source,
        &["--install-id", install_id],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "install reused an ID already mapped to another target\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains(install_id) && stderr.to_ascii_lowercase().contains("already registered"),
        "registry collision error did not identify the install ID:\n{stderr}"
    );
    assert_eq!(
        fs::read(&registry_path).expect("registry disappeared after collision refusal"),
        registry_before,
        "registry collision refusal changed the registry"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "registry collision refusal changed installer state"
    );
    assert_eq!(
        file_snapshot(&existing_agent_dir),
        target_before,
        "registry collision refusal changed the existing target"
    );
    assert!(
        !requested_agent_dir.exists(),
        "registry collision refusal created the requested target"
    );
    let lower = stderr.to_ascii_lowercase();
    assert!(
        (lower.contains("update") && lower.contains("existing install"))
            || lower.contains("choose another")
            || lower.contains("choose a different")
            || lower.contains("use another")
            || lower.contains("use a different"),
        "registry collision error did not direct the user to update the existing install or choose another:\n{stderr}"
    );
}
#[cfg(unix)]
#[test]
fn installer_alias_preflight_refuses_before_named_profile_resolution() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let profile = "new-profile";
    let omp_root = home.join(".omp");
    let profiles_root = omp_root.join("profiles");
    let agent_dir = profiles_root.join(profile).join("agent");
    let path_dir = create_path_dir(&temp);
    let executable = add_path_executable(&path_dir, "teddy");
    let fake_omp = path_dir.join("omp");
    let omp_log = temp.0.join("omp-invocations.log");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tmkdir -p \"$OMP_TEST_AGENT_DIR\"\n\
         \tprintf '%s\\n' \"$OMP_TEST_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    let mut permissions = fs::metadata(&fake_omp)
        .expect("failed to inspect fake omp")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake_omp, permissions).expect("failed to make fake omp executable");
    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(path_dir).chain(std::env::split_paths(&inherited_path)),
    )
    .expect("failed to build isolated PATH");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let source = source.to_str().expect("local source path is not UTF-8");

    let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            PROFILE,
            "--source",
            source,
            "--target-profile",
            profile,
            "--alias",
            "teddy",
        ])
        .env("PATH", path)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_OMP_LOG", &omp_log)
        .output()
        .expect("failed to execute installer with named profile");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let omp_invoked = omp_log.exists();
    let omp_log_contents = fs::read_to_string(&omp_log).unwrap_or_default();
    let state_home = temp.state_home();
    let registry_path = state_home.join("omp-profile/registry.json");
    assert!(
        !output.status.success(),
        "install unexpectedly proceeded despite PATH executable collision; omp_invoked={omp_invoked}, omp_log={omp_log_contents:?}, profile_root_exists={}, target_exists={}, state_home_exists={}, registry_exists={}\nstdout:\n{}\nstderr:\n{}",
        profiles_root.exists(),
        agent_dir.exists(),
        state_home.exists(),
        registry_path.exists(),
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("teddy"),
        "collision error did not name alias 'teddy':\n{stderr}"
    );
    assert!(
        stderr.contains(executable.to_str().expect("executable path is not UTF-8")),
        "collision error did not include full executable path {}:\n{stderr}",
        executable.display()
    );
    assert_choose_another_alias_hint(&stderr);
    let omp_root_exists = omp_root.exists();
    let profiles_root_exists = profiles_root.exists();
    let target_exists = agent_dir.exists();
    let state_home_exists = state_home.exists();
    let registry_exists = registry_path.exists();
    assert!(
        !omp_invoked
            && !omp_root_exists
            && !profiles_root_exists
            && !target_exists
            && !state_home_exists
            && !registry_exists,
        "collision preflight had side effects: omp_invoked={omp_invoked}, omp_log={omp_log_contents:?}, omp_root_exists={omp_root_exists}, profiles_root_exists={profiles_root_exists}, target_exists={target_exists}, state_home_exists={state_home_exists}, registry_exists={registry_exists}"
    );
}

#[cfg(unix)]
#[test]
fn install_alias_invokes_omp_after_registering_profile() {
    let temp = TestDir::new();
    let profile = "demo";
    let agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile)
        .join("agent");
    let source = local_named_profile_source(
        &temp,
        "source",
        "alpha",
        "fixture: true\n",
        &[("payload.txt", b"installed alpha")],
    );
    let source = source.to_str().expect("local source path is not UTF-8");
    let bin_dir = temp.0.join("fake-omp-bin");
    fs::create_dir_all(&bin_dir).expect("failed to create fake PATH");
    let fake_omp = bin_dir.join("omp");
    let invocation_log = temp.0.join("omp-invocations.log");
    let alias_marker = temp.0.join("omp-alias-created");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf 'call' >> \"$OMP_TEST_OMP_LOG\"\n\
         for arg in \"$@\"; do printf '\\t<%s>' \"$arg\" >> \"$OMP_TEST_OMP_LOG\"; done\n\
         printf '\\n' >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"--alias\" ] && [ \"$4\" = \"omp-demo\" ]; then\n\
         \t[ -f \"$OMP_TEST_INSTALLED_FILE\" ] || exit 65\n\
         \t: > \"$OMP_TEST_ALIAS_MARKER\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            "alpha",
            "--source",
            source,
            "--target-profile",
            profile,
            "--alias",
            "omp-demo",
        ])
        .env("PATH", &bin_dir)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_PROFILE_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_INSTALLED_FILE", agent_dir.join("payload.txt"))
        .env("OMP_TEST_ALIAS_MARKER", &alias_marker)
        .env("OMP_TEST_OMP_LOG", &invocation_log)
        .output()
        .expect("failed to execute installer with named profile");
    assert_success(&output);
    assert_eq!(
        fs::read(agent_dir.join("payload.txt")).expect("profile payload was not installed"),
        b"installed alpha"
    );

    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("registry is missing"))
            .expect("registry is not valid JSON");
    assert_eq!(
        registry["aliases"]["demo"]["profile"], "alpha",
        "registry did not retain the install under its profile-derived install ID"
    );
    assert_eq!(
        registry["aliases"]["demo"]["agent_dir"],
        fs::canonicalize(&agent_dir)
            .expect("installed profile target is missing")
            .display()
            .to_string(),
        "registry did not point to the selected profile target"
    );

    let invocations = fs::read_to_string(&invocation_log)
        .expect("fake OMP was not invoked")
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(
        invocations,
        [
            "call\t<--profile>\t<demo>\t<config>\t<path>",
            "call\t<--profile>\t<demo>\t<--alias>\t<omp-demo>",
        ],
        "OMP argv/order did not resolve the profile and then create its shell alias"
    );
    assert!(
        alias_marker.is_file(),
        "fake OMP did not create its marker for the alias invocation"
    );
}

#[cfg(unix)]
#[test]
fn install_id_and_shell_alias_have_independent_roles() {
    let temp = TestDir::new();
    let profile = "demo";
    let agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile)
        .join("agent");
    let source = local_named_profile_source(
        &temp,
        "source",
        "alpha",
        "fixture: true\n",
        &[("payload.txt", b"installed alpha")],
    );
    let source = source.to_str().expect("local source path is not UTF-8");
    let bin_dir = temp.0.join("fake-omp-bin");
    fs::create_dir_all(&bin_dir).expect("failed to create fake PATH");
    let fake_omp = bin_dir.join("omp");
    let invocation_log = temp.0.join("omp-invocations.log");
    let alias_marker = temp.0.join("omp-alias-created");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf 'call' >> \"$OMP_TEST_OMP_LOG\"\n\
         for arg in \"$@\"; do printf '\\t<%s>' \"$arg\" >> \"$OMP_TEST_OMP_LOG\"; done\n\
         printf '\\n' >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"--alias\" ] && [ \"$4\" = \"omp-demo\" ]; then\n\
         \t[ -f \"$OMP_TEST_INSTALLED_FILE\" ] || exit 65\n\
         \t: > \"$OMP_TEST_ALIAS_MARKER\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            "alpha",
            "--source",
            source,
            "--target-profile",
            profile,
            "--install-id",
            "internal-demo",
            "--alias",
            "omp-demo",
        ])
        .env("PATH", &bin_dir)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_PROFILE_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_INSTALLED_FILE", agent_dir.join("payload.txt"))
        .env("OMP_TEST_ALIAS_MARKER", &alias_marker)
        .env("OMP_TEST_OMP_LOG", &invocation_log)
        .output()
        .expect("failed to execute installer with named profile");
    assert_success(&output);
    assert_eq!(
        fs::read(agent_dir.join("payload.txt")).expect("profile payload was not installed"),
        b"installed alpha"
    );

    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("registry is missing"))
            .expect("registry is not valid JSON");
    assert!(
        registry["aliases"]["internal-demo"].is_object(),
        "registry did not retain the install under its install ID"
    );
    assert!(
        registry["aliases"].get("omp-demo").is_none(),
        "shell alias was incorrectly used as a registry key"
    );

    let invocations = fs::read_to_string(&invocation_log)
        .expect("fake OMP was not invoked")
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(
        invocations,
        [
            "call\t<--profile>\t<demo>\t<config>\t<path>",
            "call\t<--profile>\t<demo>\t<--alias>\t<omp-demo>",
        ],
        "OMP argv/order did not resolve the profile and then create its shell alias"
    );
    assert!(
        alias_marker.is_file(),
        "fake OMP did not create its marker for the alias invocation"
    );
    let human_output = output_text(&output);
    assert!(
        human_output.contains("recorded install ID 'internal-demo'"),
        "human output did not identify the recorded install ID:\n{human_output}"
    );
    assert!(
        !human_output.contains("recorded alias 'omp-demo'"),
        "human output identified the shell alias as the recorded install ID:\n{human_output}"
    );
}

#[test]
fn installer_regression_dry_run_file_update_tracks_manifest() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(
        &temp,
        "task:\n  eager: always\n",
        &[("rules.md", b"source v1\n")],
    );
    let installed = install_from_source(&temp, &agent_dir, &source, &[]);
    assert_success(&installed);
    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");
    let target_file = agent_dir.join("rules.md");
    assert_eq!(fs::read(&target_file).unwrap(), b"source v1\n");

    fs::write(
        source.join("profiles").join(PROFILE).join("agent/rules.md"),
        b"source v2\n",
    )
    .expect("failed to update local profile source file");
    let dry_run = install_from_source(&temp, &agent_dir, &source, &["--dry-run"]);
    assert_success(&dry_run);
    let report = output_text(&dry_run);
    assert!(
        report.contains("would write: rules.md"),
        "dry-run omitted the file-only source update:\n{report}"
    );
    assert!(
        report.contains("would update: ownership manifest"),
        "dry-run omitted the manifest change for the file-only update:\n{report}"
    );
    assert_eq!(
        fs::read(&target_file).unwrap(),
        b"source v1\n",
        "dry-run changed the installed file"
    );
    assert_eq!(
        fs::read(&manifest).unwrap(),
        manifest_before,
        "dry-run changed the ownership manifest"
    );
}

#[test]
fn installer_regression_relative_target_path_installs() {
    let temp = TestDir::new();
    let cwd = temp.0.join("caller");
    fs::create_dir_all(&cwd).expect("failed to create caller working directory");
    let relative_agent = Path::new("relative-agent");
    let source = local_profile_source(
        &temp,
        "task:\n  eager: always\n",
        &[("relative.md", b"relative target fixture\n")],
    );
    let source_arg = source.to_str().expect("local source path is not UTF-8");
    let output = run_cli_at(
        &temp,
        relative_agent,
        &cwd,
        &["install", "--profile", PROFILE, "--source", source_arg],
    );
    assert_success(&output);
    assert!(
        cwd.join(relative_agent).join("relative.md").is_file(),
        "install did not resolve the relative target from its working directory"
    );
}

#[test]
fn installer_regression_boolean_value_survives_install_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let source = local_profile_source(&temp, "task:\n  eager: always\n", &[]);
    let config = agent_dir.join("config.yml");
    fs::write(&config, "task:\n  eager: TRUE\n").expect("failed to seed config");

    let installed = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert_success(&installed);

    let removed = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&removed);

    let restored = fs::read_to_string(&config).expect("remove deleted config.yml");
    assert!(
        restored.lines().any(|line| line.trim() == "eager: true"),
        "preexisting TRUE was not restored as YAML true:\n{restored}"
    );
}

#[test]
fn installer_regression_numeric_nested_mapping_refuses_ambiguous_key() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(
        &temp,
        "task:\n  \"123\":\n    owned: true\n",
        &[("RULES.md", b"fixture source file\n")],
    );
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    let original = b"task:\n  123:\n    local: retained\n";
    fs::write(&config, original).expect("failed to seed numeric-key config");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert!(
        !output.status.success(),
        "installer guessed that a numeric key matched the profile's string key"
    );
    let report = output_text(&output);
    assert!(
        report.contains("could not be matched exactly"),
        "installer did not report the ambiguous numeric-key refusal:\n{report}"
    );
    assert_eq!(
        fs::read(&config).expect("numeric-key config disappeared"),
        original,
        "installer mutated config after an ambiguous numeric-key match"
    );
    assert!(
        !agent_dir.join("RULES.md").exists(),
        "installer wrote profile files before refusing the ambiguous key"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "installer created ownership state before refusing the ambiguous key"
    );
}
#[cfg(unix)]
#[test]
fn installer_regression_rollback_restores_dropped_file_mode() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let skills_dir = temp.0.join("skills");
    let source = local_profile_source(
        &temp,
        "task:\n  eager: always\n",
        &[("retired.md", b"retired source file\n")],
    );
    let skills_arg = skills_dir.to_str().expect("skills path is not UTF-8");
    let extra_args = ["--skills-dir", skills_arg];
    let installed = install_from_source(&temp, &agent_dir, &source, &extra_args);
    assert_success(&installed);

    let retired = agent_dir.join("retired.md");
    fs::set_permissions(&retired, fs::Permissions::from_mode(0o640))
        .expect("failed to set dropped file mode");
    let blocked_parent = skills_dir.join("blocked");
    fs::create_dir_all(&skills_dir).expect("failed to create skills root");
    fs::write(&blocked_parent, b"not a directory\n").expect("failed to block later skills write");
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    fs::remove_file(source_agent.join("retired.md")).expect("failed to drop source file");
    let blocked_skill = source_agent.join("skills/blocked/child.md");
    fs::create_dir_all(blocked_skill.parent().unwrap())
        .expect("failed to create source skill parent");
    fs::write(&blocked_skill, b"skill source\n").expect("failed to write source skill");

    let failed_update = install_from_source(&temp, &agent_dir, &source, &extra_args);
    assert!(
        !failed_update.status.success(),
        "install unexpectedly succeeded despite an uncreatable skills target"
    );
    let report = output_text(&failed_update);
    assert!(
        report.contains("install failed and changes were rolled back"),
        "install did not fail after beginning its transaction:\n{report}"
    );
    assert_eq!(
        fs::read(&retired).expect("rollback did not restore dropped file"),
        b"retired source file\n",
        "rollback did not restore dropped file bytes"
    );
    assert_eq!(
        fs::metadata(&retired)
            .expect("rollback did not restore dropped file")
            .permissions()
            .mode()
            & 0o7777,
        0o640,
        "rollback did not restore the dropped file's original mode"
    );
}

#[test]
fn installer_regression_empty_maps_survive_config_merge() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "task:\n  eager: always\nsourceEmpty: {}\n", &[]);
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "localEmpty: {}\ntask:\n  eager: always\n")
        .expect("failed to seed config with an empty map");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert_success(&output);
    let merged = fs::read_to_string(config).expect("merged config disappeared");
    for key in ["localEmpty: {}", "sourceEmpty: {}"] {
        assert!(
            merged.contains(key),
            "config merge dropped empty mapping {key:?}:\n{merged}"
        );
    }
}

#[test]
fn installer_regression_exact_empty_map_preserves_live_entries() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "foo: {}\n", &[]);
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "foo:\n  bar: baz\n").expect("failed to seed live config");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert_success(&output);
    let merged = fs::read_to_string(config).expect("merged config disappeared");
    assert!(
        merged.contains("foo:\n  bar: baz"),
        "profile empty map replaced the live nonempty map:\n{merged}"
    );
}

#[test]
fn installer_regression_exact_numeric_key_collision() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "foo:\n  1: true\n", &[]);
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    let original = b"foo:\n  1: false\n";
    fs::write(&config, original).expect("failed to seed numeric-key config");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    if !output.status.success() {
        assert_eq!(
            fs::read(&config).expect("numeric-key config disappeared"),
            original,
            "installer mutated config while refusing the numeric-key merge"
        );
        return;
    }

    let merged = fs::read_to_string(config).expect("merged config disappeared");
    let keys: Vec<_> = merged
        .lines()
        .filter_map(|line| {
            let key = line.trim().split_once(':')?.0.trim();
            matches!(key, "1" | "\"1\"" | "'1'").then_some(key)
        })
        .collect();
    assert_eq!(
        keys,
        ["1"],
        "numeric key was changed to a string or emitted as a colliding duplicate:\n{merged}"
    );
}

#[test]
fn installer_regression_numeric_keys_are_preserved_during_merge() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "task:\n  eager: always\n", &[]);
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    fs::write(
        &config,
        "task:\n  eager: always\nlocal:\n  123: preserved\n",
    )
    .expect("failed to seed config with a numeric key");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert_success(&output);
    let merged = fs::read_to_string(config).expect("merged config disappeared");
    assert!(
        merged.contains("  123: preserved"),
        "config merge dropped or changed the numeric-keyed user entry:\n{merged}"
    );
}

#[test]
fn installer_regression_explicit_null_root_accepts_profile_merge() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "task:\n  eager: always\n", &[]);
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "null\n").expect("failed to seed explicit-null config");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert_success(&output);
    let merged = fs::read_to_string(config).expect("merged config disappeared");
    assert!(
        merged.contains("task:") && merged.contains("eager: always"),
        "explicit-null config root was not replaced with the profile mapping:\n{merged}"
    );
}

#[test]
fn installer_regression_tagged_mapping_survives_config_merge() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "task:\n  eager: always\n  enabled: true\n", &[]);
    fs::create_dir_all(&agent_dir).expect("failed to create config target");
    let config = agent_dir.join("config.yml");
    fs::write(
        &config,
        "task: !custom { eager: always, local: retained }\n",
    )
    .expect("failed to seed tagged mapping config");

    let output = install_from_source(&temp, &agent_dir, &source, &["--config-merge"]);
    assert_success(&output);
    let merged = fs::read_to_string(config).expect("merged config disappeared");
    for expected in ["!custom", "local: retained", "enabled: true"] {
        assert!(
            merged.contains(expected),
            "config merge did not preserve tagged mapping content {expected:?}:\n{merged}"
        );
    }
}

fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "CLI failed with {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    fn visit(directory: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(directory).expect("failed to read test directory") {
            let entry = entry.expect("failed to read test directory entry");
            let file_type = entry
                .file_type()
                .expect("failed to inspect test directory entry");
            if file_type.is_dir() {
                visit(&entry.path(), files);
            } else if file_type.is_file() {
                files.push(entry.path());
            }
        }
    }

    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    visit(root, &mut files);
    files.sort();
    files
}
fn file_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    files_under(root)
        .into_iter()
        .map(|path| {
            (
                path.strip_prefix(root)
                    .expect("file escaped snapshot root")
                    .to_path_buf(),
                fs::read(path).expect("failed to read snapshot file"),
            )
        })
        .collect()
}

fn state_snapshot_without_manifest(state_home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let root = state_home.join("omp-profile");
    files_under(&root)
        .into_iter()
        .filter(|path| path.file_name().is_none_or(|name| name != "manifest.json"))
        .map(|path| {
            (
                path.strip_prefix(&root)
                    .expect("state file escaped isolated state directory")
                    .to_path_buf(),
                fs::read(path).expect("failed to read state snapshot"),
            )
        })
        .collect()
}
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FilesystemEntrySnapshot {
    Directory(PathBuf),
    File(PathBuf, Vec<u8>),
    Symlink(PathBuf, PathBuf),
    Other(PathBuf),
}

fn filesystem_entry_snapshot(root: &Path) -> Vec<FilesystemEntrySnapshot> {
    fn visit(root: &Path, directory: &Path, entries: &mut Vec<FilesystemEntrySnapshot>) {
        for entry in fs::read_dir(directory).expect("failed to read filesystem snapshot directory")
        {
            let entry = entry.expect("failed to read filesystem snapshot entry");
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .expect("filesystem snapshot entry escaped root")
                .to_path_buf();
            let file_type = entry
                .file_type()
                .expect("failed to inspect filesystem snapshot entry");
            if file_type.is_dir() {
                entries.push(FilesystemEntrySnapshot::Directory(relative));
                visit(root, &path, entries);
            } else if file_type.is_file() {
                entries.push(FilesystemEntrySnapshot::File(
                    relative,
                    fs::read(&path).expect("failed to read filesystem snapshot file"),
                ));
            } else if file_type.is_symlink() {
                entries.push(FilesystemEntrySnapshot::Symlink(
                    relative,
                    fs::read_link(&path).expect("failed to read filesystem snapshot symlink"),
                ));
            } else {
                entries.push(FilesystemEntrySnapshot::Other(relative));
            }
        }
    }

    if !root.is_dir() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    visit(root, root, &mut entries);
    entries.sort();
    entries
}

fn percent_encode_path(path: &Path) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let text = path.display().to_string();
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

fn manifest_path(temp: &TestDir, agent_dir: &Path) -> PathBuf {
    let resolved_agent = fs::canonicalize(agent_dir).expect("failed to resolve agent directory");
    temp.state_home()
        .join("omp-profile")
        .join(percent_encode_path(&resolved_agent))
        .join("manifest.json")
}

fn block_manifest_write(temp: &TestDir, agent_dir: &Path) {
    let manifest = manifest_path(temp, agent_dir);
    fs::create_dir_all(manifest.parent().expect("manifest has no parent"))
        .expect("failed to create isolated manifest directory");
    fs::create_dir(&manifest).expect("failed to block manifest file creation");
}

#[test]
fn install_merges_profile_config_preserving_user_content() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");

    let config = agent_dir.join("config.yml");
    fs::write(
        &config,
        r#"# local config comment
task:
  eager: never # keep this comment
  localNested:
    enabled: true
unrelated:
  keep: value

# tail comment stays
"#,
    )
    .expect("failed to seed config.yml");

    let output = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--config-merge",
            "--config-precedence=profile",
        ],
    );
    assert_success(&output);

    let merged = fs::read_to_string(&config).expect("failed to read merged config.yml");
    for preserved in [
        "# local config comment",
        "# keep this comment",
        "localNested:",
        "    enabled: true",
        "unrelated:",
        "  keep: value",
        "# tail comment stays",
    ] {
        assert!(
            merged.contains(preserved),
            "merged config omitted {preserved:?}:\n{merged}"
        );
    }
    for installed in [
        "  eager: always",
        "  autoParallel: true",
        "  maxConcurrency: 4",
        "  maxRecursionDepth: 2",
        "    enabled: true",
        "    merge: patch",
    ] {
        assert!(
            merged.contains(installed),
            "merged config omitted {installed:?}:\n{merged}"
        );
    }
    assert!(
        agent_dir.join("agents/marketing.md").is_file(),
        "install did not create agents/marketing.md"
    );
    let config_before_reinstall = fs::read(&config).expect("failed to reread merged config");
    let agent_file = agent_dir.join("agents/marketing.md");
    let agent_before_reinstall = fs::read(&agent_file).expect("installed agent file is missing");
    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before_reinstall = fs::read(&manifest).expect("ownership manifest is missing");
    let state_before_reinstall = state_snapshot_without_manifest(&temp.state_home());
    let reinstall = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--config-merge",
            "--config-precedence=profile",
        ],
    );
    assert_success(&reinstall);
    assert_eq!(
        fs::read(&config).expect("failed to reread merged config"),
        config_before_reinstall,
        "reinstall changed an existing merged config"
    );
    assert_eq!(
        fs::read(&agent_file).expect("installed agent file disappeared"),
        agent_before_reinstall,
        "reinstall changed owned agent bytes"
    );
    assert_eq!(
        fs::read(&manifest).expect("ownership manifest disappeared"),
        manifest_before_reinstall,
        "reinstall changed the ownership manifest"
    );
    assert_eq!(
        state_snapshot_without_manifest(&temp.state_home()),
        state_before_reinstall,
        "reinstall created new backup state for an unchanged config"
    );
}

#[test]
fn fresh_install_migrates_auto_parallel_and_reinstall_is_a_noop() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    assert!(!config.exists(), "test requires an initially absent config");

    let first = run_cli(&temp, &agent_dir, &["install", "--profile", PROFILE]);
    assert_success(&first);
    let first_config = fs::read(&config).expect("fresh install did not write config.yml");
    let first_text = String::from_utf8_lossy(&first_config);
    assert!(
        first_text.contains("autoParallel: true"),
        "fresh config did not migrate autoParallel to true:\n{first_text}"
    );
    assert!(
        !first_text.contains("autoParallel: on"),
        "fresh config retained the YAML 1.1 spelling:\n{first_text}"
    );
    let install_snapshot = files_under(&temp.state_home().join("omp-profile"))
        .into_iter()
        .find(|path| path.file_name().is_some_and(|name| name == "snapshot.json"))
        .expect("fresh install omitted transaction snapshot");
    let snapshot_text =
        fs::read_to_string(&install_snapshot).expect("failed to read install snapshot");
    assert!(
        snapshot_text.contains("\"config.yml\"") && snapshot_text.contains("\"absent\": true"),
        "install snapshot did not record the initially absent config:\n{snapshot_text}"
    );
    assert!(
        install_snapshot
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.to_string_lossy().starts_with("install-")),
        "install snapshot was not placed in a timestamped transaction directory"
    );
    let first_backups = state_snapshot_without_manifest(&temp.state_home());

    let second = run_cli(&temp, &agent_dir, &["install", "--profile", PROFILE]);
    assert_success(&second);
    assert_eq!(
        fs::read(&config).expect("failed to reread config.yml"),
        first_config,
        "second install changed config bytes"
    );
    assert_eq!(
        state_snapshot_without_manifest(&temp.state_home()),
        first_backups,
        "second install created or changed backup state"
    );
}

#[test]
fn failed_manifest_write_rolls_back_a_new_config_to_absent() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    block_manifest_write(&temp, &agent_dir);

    let output = run_cli(&temp, &agent_dir, &["install", "--profile", PROFILE]);
    assert!(
        !output.status.success(),
        "install unexpectedly succeeded despite blocked manifest write"
    );
    assert!(
        !agent_dir.join("config.yml").exists(),
        "rollback left a config that was absent before install"
    );
    assert!(
        !agent_dir.join("RULES.md").exists(),
        "rollback left an installed file behind"
    );
    assert!(
        !agent_dir.join("agents/marketing.md").exists(),
        "rollback left an installed agent file behind"
    );
}

#[cfg(unix)]
#[test]
fn failed_manifest_write_preserves_existing_config_mode_during_rollback() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original = b"task:\n  eager: never\nlocal: preserved\n";
    fs::write(&config, original).expect("failed to seed config.yml");
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600))
        .expect("failed to set config mode");
    block_manifest_write(&temp, &agent_dir);

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install unexpectedly succeeded despite blocked manifest write"
    );
    assert_eq!(
        fs::read(&config).expect("rollback removed existing config"),
        original,
        "rollback did not restore the original config bytes"
    );
    assert_eq!(
        fs::metadata(&config)
            .expect("rollback removed existing config")
            .permissions()
            .mode()
            & 0o7777,
        0o600,
        "rollback did not preserve the original config mode"
    );
}

#[test]
fn malformed_manifest_hash_fails_closed_without_overwriting_an_edited_file() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let first = run_cli(&temp, &agent_dir, &["install", "--profile", PROFILE]);
    assert_success(&first);

    let owned_file = agent_dir.join("agents/marketing.md");
    let edit = b"user edit that must not be overwritten\n";
    fs::write(&owned_file, edit).expect("failed to edit owned file");
    let manifest = manifest_path(&temp, &agent_dir);
    let mut manifest_text =
        fs::read_to_string(&manifest).expect("failed to read ownership manifest");
    let entry = "\"agents/marketing.md\": \"";
    let value_start = manifest_text
        .find(entry)
        .expect("manifest omitted owned agent hash")
        + entry.len()
        - 1;
    let value_end = value_start
        + manifest_text[value_start + 1..]
            .find('"')
            .expect("manifest hash was not terminated")
        + 2;
    manifest_text.replace_range(value_start..value_end, "null");
    fs::write(&manifest, manifest_text).expect("failed to corrupt manifest hash");
    let config_before = fs::read(agent_dir.join("config.yml")).expect("missing installed config");

    let second = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !second.status.success(),
        "install accepted a non-string ownership hash"
    );
    assert!(
        fs::read(&owned_file)
            .expect("edited owned file disappeared")
            .as_slice()
            == edit,
        "install overwrote the edited owned file"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml")).expect("installed config disappeared"),
        config_before,
        "failed install mutated config"
    );
}

#[cfg(unix)]
#[test]
fn remove_does_not_prune_an_external_directory_through_a_symlinked_parent() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let installed = run_cli(&temp, &agent_dir, &["install", "--profile", PROFILE]);
    assert_success(&installed);

    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");
    let config = agent_dir.join("config.yml");
    let config_before = fs::read(&config).expect("installed config is missing");

    let skills_link = agent_dir.join("skills");
    fs::remove_dir_all(&skills_link).expect("failed to clear installed skills tree");
    let outside = temp.0.join("outside");
    let external_child = outside.join("marketing-charter");
    fs::create_dir_all(&external_child).expect("failed to create external directory");
    symlink(&outside, &skills_link).expect("failed to link agent skills path outside");

    let removed = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert!(
        !removed.status.success(),
        "remove accepted a symlinked skills parent resolving outside ~/.omp:\n{}",
        output_text(&removed)
    );
    assert_eq!(
        fs::read(&manifest).expect("remove deleted the ownership manifest"),
        manifest_before,
        "remove changed the ownership manifest before rejecting the external link"
    );
    assert_eq!(
        fs::read(&config).expect("remove deleted the installed config"),
        config_before,
        "remove changed config before rejecting the external link"
    );
    assert!(
        skills_link.is_symlink(),
        "remove replaced the symlinked parent"
    );
    assert!(
        external_child.is_dir(),
        "remove pruned an external directory through the symlinked parent"
    );
}

#[test]
fn list_and_install_resolve_explicit_profile_source_outside_the_caller_directory() {
    let temp = TestDir::new();

    let outside_cwd = temp.0.join("outside-cwd");
    let source = local_named_profile_source(
        &temp,
        "explicit-source",
        PROFILE,
        "task:\n  eager: always\n  autoParallel: true\n",
        &[("catalog.md", b"explicit profile source payload\n")],
    );
    let decoy_profile = outside_cwd.join("profiles").join(PROFILE);
    fs::create_dir_all(decoy_profile.join("agent")).expect("failed to create decoy profile");
    fs::write(
        decoy_profile.join("config.yml"),
        "name: digital-product-studio\n\
         version: 9.9.9\n\
         description: unrelated current-directory profile\n\
         installable: true\n",
    )
    .expect("failed to seed decoy profile metadata");
    fs::write(decoy_profile.join("agent/config.yml"), "decoy: true\n")
        .expect("failed to seed decoy profile config");
    fs::write(
        decoy_profile.join("agent/decoy.md"),
        "wrong profile source\n",
    )
    .expect("failed to seed decoy profile file");
    let source_arg = source.to_str().expect("fixture source path is not UTF-8");

    let listing = cli_command(&temp, &outside_cwd)
        .args(["list", "--source", source_arg])
        .output()
        .expect("failed to execute omp-profile list");
    assert_success(&listing);
    let listing_text = String::from_utf8_lossy(&listing.stdout);
    assert!(
        listing_text.contains("digital-product-studio 1.0.0"),
        "list did not use the supplied profile source:\n{listing_text}"
    );
    assert!(
        !listing_text.contains("9.9.9"),
        "list selected the unrelated current-directory profile:\n{listing_text}"
    );

    let agent_dir = temp.0.join("agent");
    let installed = run_cli_at(
        &temp,
        &agent_dir,
        &outside_cwd,
        &["install", "--profile", PROFILE, "--source", source_arg],
    );
    assert_success(&installed);
    assert!(
        agent_dir.join("catalog.md").is_file(),
        "install did not use files from the supplied profile source"
    );
    assert!(
        !agent_dir.join("decoy.md").exists(),
        "install used profile files from the caller's working directory"
    );
    let config = fs::read_to_string(agent_dir.join("config.yml"))
        .expect("install did not create config from the supplied profile source");
    assert!(
        config.contains("autoParallel: true"),
        "install did not use config from the supplied profile source:\n{config}"
    );
    assert!(
        !config.contains("decoy: true"),
        "install used profile config from the caller's working directory:\n{config}"
    );
}

#[test]
fn example_profile_package_lists_and_installs_from_nested_source() {
    let temp = TestDir::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("omp-profile-example/profile");
    let source_arg = source.to_str().expect("example source path is not UTF-8");

    let listing = run_cli_without_agent_dir(&temp, &["list", "--source", source_arg, "--json"]);
    assert_success(&listing);
    let listing: serde_json::Value =
        serde_json::from_slice(&listing.stdout).expect("list output is not valid JSON");
    let packages = listing["profiles"]
        .as_array()
        .expect("list output omitted the package array");
    assert_eq!(
        packages.len(),
        1,
        "list should expose only the example package"
    );
    assert_eq!(packages[0]["name"], "omp-profile-example");
    assert_eq!(packages[0]["version"], "1.1.1");
    assert_eq!(
        packages[0]["description"],
        "Minimal standalone OMP profile package used to demonstrate the installer."
    );

    let agent_dir = temp.0.join("fresh-agent");
    assert!(!agent_dir.exists(), "test target unexpectedly exists");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "omp-profile-example",
            "--source",
            source_arg,
        ],
    );
    assert_success(&installed);
    assert_eq!(
        fs::read_to_string(agent_dir.join("RULES.md"))
            .expect("install did not copy the example profile payload"),
        fs::read_to_string(source.join("agent/RULES.md"))
            .expect("example profile payload is missing")
    );
}

#[test]
fn list_and_install_resolve_root_level_profile_source() {
    let temp = TestDir::new();
    let source = temp.0.join("root-package");
    let agent = source.join("agent");
    fs::create_dir_all(&agent).expect("failed to create root-level package agent directory");
    fs::write(
        source.join("config.yml"),
        "name: root-package-contract\n\
         version: 1.0.0\n\
         description: root-level source fixture\n\
         installable: true\n",
    )
    .expect("failed to write root-level package metadata");
    fs::write(agent.join("config.yml"), "rootPackageContract: true\n")
        .expect("failed to write root-level package config");
    fs::write(agent.join("contract.md"), "root-level package payload\n")
        .expect("failed to write root-level package payload");

    let source_arg = source.to_str().expect("local source path is not UTF-8");
    let listing = run_cli_without_agent_dir(&temp, &["list", "--source", source_arg, "--json"]);
    assert_success(&listing);
    let listing: serde_json::Value =
        serde_json::from_slice(&listing.stdout).expect("list output is not valid JSON");
    let packages = listing["profiles"]
        .as_array()
        .expect("list output omitted the package array");
    assert_eq!(
        packages.len(),
        1,
        "list should expose only the root package"
    );
    assert_eq!(packages[0]["name"], "root-package-contract");
    assert_eq!(packages[0]["version"], "1.0.0");

    let agent_dir = temp.0.join("installed-agent");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "root-package-contract",
            "--source",
            source_arg,
        ],
    );
    assert_success(&installed);
    assert_eq!(
        fs::read_to_string(agent_dir.join("contract.md"))
            .expect("install did not copy the root-level package payload"),
        "root-level package payload\n"
    );
    let config = fs::read_to_string(agent_dir.join("config.yml"))
        .expect("install did not create config from the root-level package");
    assert!(config.contains("rootPackageContract: true"), "{config}");
}

// Spelled via constants so the old layout cannot be confused with the
// current fixture layout used everywhere else in this file.
const RETIRED_MANIFEST: &str = "topology.yml";
const RETIRED_CATALOG: &str = "topologies";

#[test]
fn list_rejects_retired_topologies_catalog_layout() {
    let temp = TestDir::new();
    let source = temp.0.join("retired-catalog");
    let package = source.join(RETIRED_CATALOG).join(PROFILE);
    let agent = package.join("agent");
    fs::create_dir_all(&agent).expect("failed to create retired catalog fixture");
    fs::write(
        package.join(RETIRED_MANIFEST),
        format!(
            "name: {PROFILE}\nversion: 1.0.0\ndescription: retired catalog fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to write retired catalog manifest");
    fs::write(agent.join("config.yml"), "retiredCatalog: true\n")
        .expect("failed to write retired catalog overlay");
    let source_arg = source.to_str().expect("local source path is not UTF-8");

    let listing = run_cli_without_agent_dir(&temp, &["list", "--source", source_arg, "--json"]);
    let text = output_text(&listing);
    assert!(
        !listing.status.success(),
        "list accepted the retired topologies/ catalog layout:\n{text}"
    );
    assert!(
        text.contains("retired") && text.contains("config.yml") && text.contains("profiles/"),
        "list rejection did not explain the v0.4 source layout rename:\n{text}"
    );
}

#[test]
fn install_rejects_retired_root_topology_yml_manifest() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = temp.0.join("retired-root-package");
    let agent = source.join("agent");
    fs::create_dir_all(&agent).expect("failed to create retired root package fixture");
    fs::write(
        source.join(RETIRED_MANIFEST),
        "name: retired-root\nversion: 1.0.0\ndescription: retired root fixture\ninstallable: true\n",
    )
    .expect("failed to write retired root package manifest");
    fs::write(agent.join("config.yml"), "retiredRoot: true\n")
        .expect("failed to write retired root package overlay");
    let source_arg = source.to_str().expect("local source path is not UTF-8");

    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "retired-root",
            "--source",
            source_arg,
        ],
    );
    let text = output_text(&installed);
    assert!(
        !installed.status.success(),
        "install accepted the retired topology.yml manifest:\n{text}"
    );
    assert!(
        text.contains("retired") && text.contains("config.yml") && text.contains("profiles/"),
        "install rejection did not explain the v0.4 source layout rename:\n{text}"
    );
    assert!(
        !agent_dir.exists(),
        "install mutated the target while rejecting the retired manifest"
    );
}

#[test]
fn list_and_install_without_source_require_explicit_source_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create target agent directory");
    fs::write(agent_dir.join("existing.md"), "preserve this file\n")
        .expect("failed to seed target agent directory");
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    for args in [
        &["list", "--json"][..],
        &["install", "--profile", PROFILE][..],
    ] {
        let mut command = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")));
        command.args(args);
        if args[0] == "install" {
            command.arg("--agent-dir").arg(&agent_dir);
        }
        let output = command.output().expect("failed to execute omp-profile");
        let text = output_text(&output);

        assert!(
            !output.status.success(),
            "{} without --source unexpectedly succeeded:\n{text}",
            args[0]
        );
        assert!(
            text.contains("--source"),
            "{} rejection did not explain how to provide --source:\n{text}",
            args[0]
        );
        assert_eq!(
            file_snapshot(&agent_dir),
            target_before,
            "{} without --source mutated the target directory",
            args[0]
        );
        assert_eq!(
            file_snapshot(&temp.state_home()),
            state_before,
            "{} without --source mutated installer state",
            args[0]
        );
    }
}

#[test]
fn dry_run_creates_no_target_or_state_files() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    assert!(!agent_dir.exists(), "test target unexpectedly exists");

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--dry-run"],
    );
    assert_success(&output);
    assert!(
        !agent_dir.exists(),
        "dry-run created the target agent directory"
    );
    assert!(
        !temp.state_home().exists(),
        "dry-run created XDG state files or directories"
    );
}

#[test]
fn unowned_collision_refusal_does_not_partially_mutate_target() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(agent_dir.join("agents")).expect("failed to create collision directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"local: unchanged\n";
    fs::write(&config, original_config).expect("failed to seed config.yml");
    let collision = agent_dir.join("agents/marketing.md");
    let collision_bytes = b"user-owned collision\n";
    fs::write(&collision, collision_bytes).expect("failed to seed unowned collision");

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install unexpectedly accepted an unowned file collision"
    );
    assert!(
        output_text(&output).to_lowercase().contains("collision")
            || output_text(&output).to_lowercase().contains("unowned"),
        "install failure did not identify the collision:\n{}",
        output_text(&output)
    );
    assert_eq!(
        fs::read(config).expect("config disappeared").as_slice(),
        original_config
    );
    assert_eq!(
        fs::read(collision)
            .expect("collision disappeared")
            .as_slice(),
        collision_bytes
    );
    assert!(!agent_dir.join("RULES.md").exists());
    assert!(!agent_dir.join("skills").exists());
    assert!(
        !temp.state_home().exists(),
        "collision refusal created state before mutation"
    );
}

#[test]
fn split_skills_root_is_recorded_and_used_for_removal() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let skills_dir = temp.0.join("shared-skills");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");

    let installed = run_cli_with_skills(
        &temp,
        &agent_dir,
        &skills_dir,
        &["install", "--profile", PROFILE],
    );
    assert_success(&installed);
    let skill = skills_dir.join("marketing-charter/SKILL.md");
    assert!(
        skill.is_file(),
        "skill was not installed under the split root"
    );
    assert!(agent_dir.join("RULES.md").is_file());
    assert!(agent_dir.join("agents/marketing.md").is_file());
    assert!(
        !agent_dir.join("skills").exists(),
        "split-root install also wrote into the agent skills directory"
    );
    let manifest = fs::read_to_string(manifest_path(&temp, &agent_dir))
        .expect("split-root install did not write ownership manifest");
    assert!(
        manifest.contains(&skills_dir.display().to_string()),
        "manifest did not record the split skills root"
    );

    let removed = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&removed);
    assert!(
        !skill.exists(),
        "remove ignored the skills root recorded in manifest"
    );
    assert!(!agent_dir.join("RULES.md").exists());
    assert!(!agent_dir.join("agents/marketing.md").exists());
    assert!(!agent_dir.join("skills").exists());
}

#[test]
fn install_dry_run_accepts_legacy_config_file_existed_boolean() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, b"task:\n  eager: always\n").expect("failed to seed config.yml");

    let installed = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert_success(&installed);

    let manifest = manifest_path(&temp, &agent_dir);
    let ownership: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("ownership manifest is missing"))
            .expect("ownership manifest is not valid JSON");
    assert_eq!(ownership["profile_version"], "1.0.0");
    assert_eq!(
        ownership["config"]["prior"]["[\"task\", \"eager\"]"]["value"], "always",
        "fixture lacks valid prior config ownership"
    );
    assert_eq!(
        ownership["config"]["installed"]["[\"task\", \"eager\"]"]["value"], "always",
        "fixture lacks valid installed config ownership"
    );

    let installed_config =
        fs::read_to_string(&config).expect("failed to read installed config.yml");
    assert!(
        installed_config.contains("eager: always"),
        "initial install did not merge the profile-owned key:\n{installed_config}"
    );
    let edited_config = installed_config.replacen("eager: always", "eager: locally-edited", 1);
    assert_ne!(
        edited_config, installed_config,
        "failed to create an edited config fixture"
    );
    fs::write(&config, edited_config.as_bytes()).expect("failed to edit config.yml");

    // Match the legacy single-root manifest shape while retaining the
    // complete current file ownership inventory from the setup install.
    let legacy_manifest = serde_json::json!({
        "version": 1,
        "topology": PROFILE,
        "topology_version": "2.0.1",
        "files": ownership["files"].clone(),
        "created_dirs": ownership["created_dirs"].clone(),
        "config": {
            "file_existed": true,
            "prior": ownership["config"]["prior"].clone(),
            "installed": ownership["config"]["installed"].clone(),
        }
    });
    let legacy_manifest_bytes = serde_json::to_vec_pretty(&legacy_manifest)
        .expect("failed to serialize legacy ownership manifest");
    fs::write(&manifest, &legacy_manifest_bytes).expect("failed to write legacy manifest");

    let manifest_before = fs::read(&manifest).expect("failed to read legacy manifest");
    let agent_files_before: Vec<_> = files_under(&agent_dir)
        .into_iter()
        .map(|path| {
            let bytes = fs::read(&path).expect("failed to snapshot installed agent file");
            (path, bytes)
        })
        .collect();
    let candidate = agent_dir.join("config.yml.new");
    assert!(
        !candidate.exists(),
        "test fixture unexpectedly contains a config candidate"
    );

    let dry_run = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--dry-run",
            "--config-merge",
        ],
    );
    assert_success(&dry_run);
    assert_eq!(
        fs::read(&config).expect("config.yml disappeared during dry-run"),
        edited_config.as_bytes(),
        "dry-run changed the user-edited config"
    );
    assert!(!candidate.exists(), "dry-run published a config candidate");
    assert_eq!(
        fs::read(&manifest).expect("legacy manifest disappeared during dry-run"),
        manifest_before,
        "dry-run changed the legacy ownership manifest"
    );
    let agent_files_after: Vec<_> = files_under(&agent_dir)
        .into_iter()
        .map(|path| {
            let bytes = fs::read(&path).expect("failed to read installed agent file");
            (path, bytes)
        })
        .collect();
    assert_eq!(
        agent_files_after, agent_files_before,
        "dry-run changed an installed agent file"
    );
}

#[test]
fn remove_accepts_legacy_single_root_manifest() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let skill = agent_dir.join("skills/marketing-charter/SKILL.md");
    let rules = agent_dir.join("RULES.md");
    let config = agent_dir.join("config.yml");
    fs::create_dir_all(skill.parent().expect("skill has no parent"))
        .expect("failed to create legacy skill directory");
    fs::write(&skill, b"").expect("failed to seed legacy skill");
    fs::write(&rules, b"").expect("failed to seed legacy rules");
    fs::write(&config, "task:\n  eager: always\n").expect("failed to seed legacy config");

    let manifest = manifest_path(&temp, &agent_dir);
    fs::create_dir_all(manifest.parent().expect("manifest has no parent"))
        .expect("failed to create legacy state directory");
    fs::write(
        &manifest,
        format!(
            r#"{{
  "version": 1,
  "topology": "{PROFILE}",
  "topology_version": "1.0.0",
  "files": {{
    "RULES.md": "{EMPTY_SHA256}",
    "skills/marketing-charter/SKILL.md": "{EMPTY_SHA256}"
  }},
  "created_dirs": ["skills", "skills/marketing-charter"],
  "config": {{
    "prior": {{ "[\"task\",\"eager\"]": {{ "value": "never" }} }},
    "installed": {{ "[\"task\",\"eager\"]": {{ "value": "always" }} }}
  }}
}}
"#
        ),
    )
    .expect("failed to write legacy manifest");

    let removed = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&removed);
    assert!(!skill.exists(), "legacy skill was not removed");
    assert!(!rules.exists(), "legacy rules file was not removed");
    let restored_config = fs::read_to_string(config).expect("legacy config was removed");
    assert!(
        restored_config.contains("eager: never"),
        "legacy manifest did not restore the prior config value:\n{restored_config}"
    );
    assert!(
        !manifest.exists(),
        "successful legacy removal left an ownership manifest"
    );
}

#[test]
fn remove_preserves_edited_files_and_config_until_retry() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "task:\n  eager: never\n").expect("failed to seed user config");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--config-merge",
            "--config-precedence=profile",
        ],
    );
    assert_success(&installed);

    let edited_file = agent_dir.join("agents/marketing.md");
    let installed_file_bytes = fs::read(&edited_file).expect("installed agent file is missing");
    let edited_file_bytes = b"user's later agent edit\n";
    fs::write(&edited_file, edited_file_bytes).expect("failed to edit installed agent file");
    let installed_config = fs::read_to_string(&config).expect("installed config is missing");
    assert!(
        installed_config.contains("eager: always"),
        "install did not set the config value needed for edit-preservation test:\n{installed_config}"
    );
    let edited_config = installed_config.replace("eager: always", "eager: false");
    assert_ne!(
        edited_config, installed_config,
        "config edit was not applied"
    );
    fs::write(&config, &edited_config).expect("failed to edit installed config");

    let first_remove = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&first_remove);
    let report = output_text(&first_remove);
    assert!(report.contains("marketing.md"));
    assert!(report.contains("config.yml"));
    assert_eq!(
        fs::read(&edited_file).expect("remove deleted the edited agent file"),
        edited_file_bytes,
        "remove overwrote an edited owned file"
    );
    let partially_removed_config =
        fs::read_to_string(&config).expect("remove deleted the user config");
    assert!(
        partially_removed_config.contains("eager: false"),
        "remove overwrote the type-edited config value:\n{partially_removed_config}"
    );
    let manifest = manifest_path(&temp, &agent_dir);
    assert!(
        manifest.is_file(),
        "remove discarded ownership state needed to retry preserved edits"
    );

    fs::write(&edited_file, installed_file_bytes).expect("failed to restore owned file bytes");
    fs::write(
        &config,
        partially_removed_config.replace("eager: false", "eager: always"),
    )
    .expect("failed to restore installed config value");
    let retry = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&retry);
    assert!(
        !edited_file.exists(),
        "retry did not remove the restored owned file"
    );
    assert!(
        fs::read_to_string(config)
            .expect("retry removed config.yml")
            .contains("eager: never"),
        "retry did not restore the original config value"
    );
    assert!(
        !manifest.exists(),
        "retry completed removal but left the ownership manifest"
    );
}
#[test]
fn install_and_remove_help_expose_target_skills_and_dry_run_flags() {
    let temp = TestDir::new();
    let cwd = Path::new(env!("CARGO_MANIFEST_DIR"));
    for command_name in ["install", "remove"] {
        let output = cli_command(&temp, cwd)
            .args([command_name, "--help"])
            .output()
            .expect("failed to read subcommand help");
        assert_success(&output);
        let help = String::from_utf8_lossy(&output.stdout);
        for flag in ["--agent-dir", "--skills-dir", "--dry-run"] {
            assert!(
                help.contains(flag),
                "{command_name} help omitted {flag}:\n{help}"
            );
        }
        if command_name == "install" {
            assert!(
                help.contains("--extra-skills-dir") && help.contains("repeatable"),
                "install help omitted the repeatable --extra-skills-dir option:\n{help}"
            );
        }
    }
}

#[test]
fn install_rejects_an_identical_but_unowned_profile_file() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let config = agent_dir.join("config.yml");
    let original_config = b"unrelated: unchanged\n";
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    fs::write(&config, original_config).expect("failed to seed config.yml");

    let source = default_profile_source(&temp)
        .join("profiles")
        .join(PROFILE)
        .join("agent/agents/marketing.md");
    let source_bytes = fs::read(source).expect("failed to read fixture profile source file");
    let collision = agent_dir.join("agents/marketing.md");
    fs::create_dir_all(collision.parent().expect("collision has no parent"))
        .expect("failed to create collision directory");
    fs::write(&collision, &source_bytes).expect("failed to seed identical unowned file");

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install accepted a byte-identical but unowned file"
    );
    assert!(
        output_text(&output).to_lowercase().contains("collision")
            || output_text(&output).to_lowercase().contains("unowned"),
        "install did not report the unowned file collision:\n{}",
        output_text(&output)
    );
    assert_eq!(fs::read(&config).unwrap().as_slice(), original_config);
    assert_eq!(fs::read(&collision).unwrap(), source_bytes);
    assert_eq!(files_under(collision.parent().unwrap()), vec![collision]);
    assert!(!temp.state_home().exists());
}

#[test]
fn install_rejects_config_scalar_type_conflicts_without_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original = b"task: user-value\nunrelated: unchanged\n";
    fs::write(&config, original).expect("failed to seed scalar config");

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install accepted a scalar where the profile requires a map"
    );
    let message = output_text(&output).to_lowercase();
    assert!(
        message.contains("task")
            && (message.contains("map")
                || message.contains("mapping")
                || message.contains("scalar")
                || message.contains("type")),
        "install did not identify the incompatible config type:\n{message}"
    );
    assert_eq!(fs::read(&config).unwrap().as_slice(), original);
    assert_eq!(files_under(&agent_dir), vec![config]);
    assert!(!temp.state_home().exists());
}

#[test]
fn split_install_dry_run_leaves_agent_skills_and_state_untouched() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let skills_dir = temp.0.join("shared-skills");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"task:\n  eager: never\n";
    fs::write(&config, original_config).expect("failed to seed config.yml");

    let output = run_cli_with_skills(
        &temp,
        &agent_dir,
        &skills_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--config-merge",
            "--dry-run",
        ],
    );
    assert_success(&output);
    assert_eq!(fs::read(&config).unwrap().as_slice(), original_config);
    assert_eq!(files_under(&agent_dir), vec![config]);
    assert!(!skills_dir.exists());
    assert!(!temp.state_home().exists());
}

#[test]
fn split_skill_collision_does_not_partially_mutate_agent_or_config() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let skills_dir = temp.0.join("shared-skills");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"unrelated: unchanged\n";
    fs::write(&config, original_config).expect("failed to seed config.yml");
    let collision = skills_dir.join("marketing-charter/SKILL.md");
    fs::create_dir_all(collision.parent().unwrap()).expect("failed to create skill collision");
    let user_skill = b"user-owned skill\n";
    fs::write(&collision, user_skill).expect("failed to seed skill collision");

    let output = run_cli_with_skills(
        &temp,
        &agent_dir,
        &skills_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install accepted an unowned skill"
    );
    assert!(
        output_text(&output).to_lowercase().contains("collision")
            || output_text(&output).to_lowercase().contains("unowned"),
        "install did not report the split-skill collision:\n{}",
        output_text(&output)
    );
    assert_eq!(fs::read(&config).unwrap().as_slice(), original_config);
    assert_eq!(fs::read(&collision).unwrap().as_slice(), user_skill);
    assert!(!agent_dir.join("RULES.md").exists());
    assert!(!agent_dir.join("agents").exists());
    assert!(!temp.state_home().exists());
}

#[cfg(unix)]
#[test]
fn split_install_rejects_a_symlinked_skills_root_without_writing_outside() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"unrelated: unchanged\n";
    fs::write(&config, original_config).expect("failed to seed config.yml");
    let outside = temp.0.join("outside-skills");
    fs::create_dir(&outside).expect("failed to create external skills directory");
    let skills_link = temp.0.join("skills-link");
    symlink(&outside, &skills_link).expect("failed to create skills-root symlink");

    let output = run_cli_with_skills(
        &temp,
        &agent_dir,
        &skills_link,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install accepted a symlinked skills root"
    );
    assert!(
        output_text(&output).to_lowercase().contains("symlink"),
        "install did not report the symlinked skills root:\n{}",
        output_text(&output)
    );
    assert_eq!(fs::read(&config).unwrap().as_slice(), original_config);
    assert!(!agent_dir.join("RULES.md").exists());
    assert!(skills_link.is_symlink());
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    assert!(!temp.state_home().exists());
}

#[test]
fn remove_refuses_a_different_split_skills_root_without_deleting_files() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let recorded_root = temp.0.join("recorded-skills");
    let other_root = temp.0.join("other-skills");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let installed = run_cli_with_skills(
        &temp,
        &agent_dir,
        &recorded_root,
        &["install", "--profile", PROFILE],
    );
    assert_success(&installed);
    let skill = recorded_root.join("marketing-charter/SKILL.md");
    let agent_file = agent_dir.join("agents/marketing.md");

    let output = run_cli_with_skills(
        &temp,
        &agent_dir,
        &other_root,
        &["remove", "--profile", PROFILE],
    );
    assert!(
        !output.status.success(),
        "remove accepted a skills root different from the recorded root"
    );
    assert!(skill.is_file(), "remove deleted the recorded split skill");
    assert!(agent_file.is_file(), "remove partially deleted agent files");
    assert!(
        !other_root.exists(),
        "remove created the unrecorded skills root"
    );
    assert!(manifest_path(&temp, &agent_dir).is_file());
}

#[test]
fn remove_preserves_an_edited_split_skill_until_retry() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let skills_dir = temp.0.join("shared-skills");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let installed = run_cli_with_skills(
        &temp,
        &agent_dir,
        &skills_dir,
        &["install", "--profile", PROFILE],
    );
    assert_success(&installed);
    let skill = skills_dir.join("marketing-charter/SKILL.md");
    let edit = b"user's skill edit\n";
    fs::write(&skill, edit).expect("failed to edit split skill");

    let first_remove = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&first_remove);
    assert!(output_text(&first_remove).contains("marketing-charter"));
    assert_eq!(fs::read(&skill).unwrap().as_slice(), edit);
    assert!(manifest_path(&temp, &agent_dir).is_file());

    fs::remove_file(&skill).expect("failed to resolve edit by removing the split skill");
    let retry = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&retry);
    assert!(
        !skill.exists(),
        "retry left the deleted split skill in place"
    );
}

#[test]
fn remove_dry_run_preserves_files_and_normal_remove_restores_config() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "task:\n  eager: never\nunrelated: preserved\n")
        .expect("failed to seed config.yml");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert_success(&installed);
    let owned_file = agent_dir.join("agents/marketing.md");
    let owned_bytes = fs::read(&owned_file).expect("installed agent file is missing");
    let user_file = agent_dir.join("agents/user-created.md");
    let user_bytes = b"unowned file\n";
    fs::write(&user_file, user_bytes).expect("failed to create unowned agent file");
    let config_before_remove = fs::read(&config).expect("installed config is missing");
    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before_remove = fs::read(&manifest).expect("ownership manifest is missing");

    let dry_run = run_cli(
        &temp,
        &agent_dir,
        &["remove", "--profile", PROFILE, "--dry-run"],
    );
    assert_success(&dry_run);
    assert_eq!(fs::read(&config).unwrap(), config_before_remove);
    assert_eq!(fs::read(&owned_file).unwrap(), owned_bytes);
    assert_eq!(fs::read(&user_file).unwrap().as_slice(), user_bytes);
    assert_eq!(fs::read(&manifest).unwrap(), manifest_before_remove);

    let removed = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&removed);
    let restored = fs::read_to_string(&config).expect("remove deleted config.yml");
    assert!(
        restored.contains("eager: never"),
        "prior config value was not restored"
    );
    assert!(restored.contains("unrelated: preserved"));
    assert!(!owned_file.exists(), "remove kept an unchanged owned file");
    assert_eq!(fs::read(&user_file).unwrap().as_slice(), user_bytes);
    assert!(!agent_dir.join("RULES.md").exists());
    assert!(!manifest.exists());
}

#[test]
fn remove_preserves_a_deleted_installed_config_key_until_retry() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "task:\n  maxConcurrency: 8\n").expect("failed to seed prior config value");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--config-merge",
            "--config-precedence=profile",
        ],
    );
    assert_success(&installed);
    let installed_config = fs::read_to_string(&config).expect("installed config is missing");
    assert!(installed_config.contains("maxConcurrency: 4"));
    let deleted_config = installed_config
        .lines()
        .filter(|line| !line.trim_start().starts_with("maxConcurrency:"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&config, deleted_config).expect("failed to delete installed config key");

    let first_remove = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&first_remove);
    assert!(
        !fs::read_to_string(&config)
            .expect("remove deleted config.yml")
            .contains("maxConcurrency:"),
        "remove restored a key the user deleted"
    );
    assert!(output_text(&first_remove).contains("maxConcurrency"));
    let manifest = manifest_path(&temp, &agent_dir);
    assert!(
        manifest.is_file(),
        "deleted key conflict did not retain retry state"
    );

    // Recreate the installed leaf as valid YAML, as an editor would before retry.
    fs::write(&config, "task:\n  maxConcurrency: 4\n")
        .expect("failed to restore installed config key");
    let retry = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&retry);
    assert!(
        fs::read_to_string(config)
            .expect("retry removed config.yml")
            .contains("maxConcurrency: 8"),
        "retry did not restore the original config value"
    );
    assert!(!manifest.exists());
}

#[cfg(unix)]
#[test]
fn install_refuses_a_symlinked_target_directory_without_writing_outside() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"unrelated: unchanged\n";
    fs::write(&config, original_config).expect("failed to seed config.yml");
    let outside = temp.0.join("outside-agent-files");
    fs::create_dir(&outside).expect("failed to create external agent directory");
    let linked_agents = agent_dir.join("agents");
    symlink(&outside, &linked_agents).expect("failed to link agent target outside");

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install accepted a symlinked target directory"
    );
    assert!(
        output_text(&output).to_lowercase().contains("symlink"),
        "install did not report the symlinked target:\n{}",
        output_text(&output)
    );
    assert_eq!(fs::read(&config).unwrap().as_slice(), original_config);
    assert!(linked_agents.is_symlink());
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    assert!(!temp.state_home().exists());
}
#[cfg(unix)]
#[test]
fn install_reports_symlink_preflight_refusal_before_registry_lock() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let outside = temp.0.join("outside-agent-files");
    fs::create_dir(&outside).expect("failed to create external agent directory");
    let linked_agents = agent_dir.join("agents");
    symlink(&outside, &linked_agents).expect("failed to link agent target outside");
    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[("agents/managed.md", b"profile-owned content\n")],
    );

    // Hold the public registry lock path. A preflight refusal must be
    // reported without waiting for or replacing this lock.
    let lock = temp.state_home().join("omp-profile/.registry.lock");
    fs::create_dir_all(lock.parent().expect("registry lock has no parent"))
        .expect("failed to create registry lock directory");
    let lock_contents = b"held by test\n";
    fs::write(&lock, lock_contents).expect("failed to hold registry lock");

    let output = install_from_source(&temp, &agent_dir, &source, &[]);
    assert!(
        !output.status.success(),
        "install accepted a symlinked target directory"
    );
    let message = output_text(&output).to_lowercase();
    assert!(
        message.contains("symlink"),
        "install did not report its symlink preflight refusal:\n{message}"
    );
    assert!(
        !message.contains("registry is locked"),
        "install attempted to acquire the registry lock before rejecting the symlink:\n{message}"
    );
    assert!(
        linked_agents.is_symlink(),
        "install replaced the user symlink"
    );
    assert!(
        fs::read_dir(&outside)
            .expect("failed to inspect external directory")
            .next()
            .is_none(),
        "install wrote a managed file outside the target"
    );
    assert_eq!(
        fs::read(&lock).expect("install removed or changed the held registry lock"),
        lock_contents
    );
    assert!(
        !temp.state_home().join("omp-profile/registry.json").exists(),
        "preflight refusal wrote a registry document"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "preflight refusal wrote an ownership manifest"
    );
}

#[test]
fn install_rejects_a_manifest_owned_by_another_profile_without_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "unrelated: unchanged\n").expect("failed to seed config.yml");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert_success(&installed);
    let original_config = fs::read(&config).expect("installed config is missing");
    let files_before: Vec<_> = files_under(&agent_dir)
        .into_iter()
        .map(|path| {
            (
                path.strip_prefix(&agent_dir).unwrap().to_path_buf(),
                fs::read(path).unwrap(),
            )
        })
        .collect();
    let manifest = manifest_path(&temp, &agent_dir);
    let old_manifest = fs::read_to_string(&manifest).expect("ownership manifest is missing");
    let altered_manifest = old_manifest.replace(
        &format!("\"profile\": \"{PROFILE}\""),
        "\"profile\": \"another-profile\"",
    );
    assert_ne!(
        altered_manifest, old_manifest,
        "failed to change manifest profile"
    );
    fs::write(&manifest, altered_manifest).expect("failed to alter manifest profile");

    let output = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert!(
        !output.status.success(),
        "install accepted a manifest for another profile"
    );
    assert!(output_text(&output).contains("another-profile"));
    assert_eq!(fs::read(&config).unwrap(), original_config);
    let files_after: Vec<_> = files_under(&agent_dir)
        .into_iter()
        .map(|path| {
            (
                path.strip_prefix(&agent_dir).unwrap().to_path_buf(),
                fs::read(path).unwrap(),
            )
        })
        .collect();
    assert_eq!(files_after, files_before);
    assert!(
        fs::read_to_string(manifest)
            .unwrap()
            .contains("another-profile")
    );
}

#[cfg(unix)]
#[test]
fn cli_guidance_overlapping_profile_refusal_preserves_state_and_guides_recovery() {
    let temp = TestDir::new();
    let default_agent_dir = temp.0.join("default-agent");
    let profile_agent_dir = temp.0.join("unused-profile-agent");
    let profile_name = "digital-product-studio-plus";
    let source_a = local_named_profile_source(
        &temp,
        "source-a",
        PROFILE,
        "fixture_a: A\n",
        &[("a.txt", b"profile A")],
    );
    let source_a = source_a.to_str().expect("source path is not UTF-8");
    let installed = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a,
            "--install-id",
            "omp-dps",
        ],
    );
    assert_success(&installed);

    let manifest = manifest_path(&temp, &default_agent_dir);
    let registry = temp.state_home().join("omp-profile/registry.json");
    let registry_value: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry).expect("registry is missing"))
            .expect("registry is not valid JSON");
    assert_eq!(
        registry_value["aliases"]["omp-dps"]["agent_dir"],
        fs::canonicalize(&default_agent_dir)
            .expect("default target is missing")
            .display()
            .to_string(),
        "the existing alias does not own the default target"
    );
    let target_before = file_snapshot(&default_agent_dir);
    let state_root = temp.state_home().join("omp-profile");
    let state_before = file_snapshot(&state_root);
    let config_path = default_agent_dir.join("config.yml");
    let config_before = fs::read(&config_path).expect("installed config is missing");
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");
    let registry_before = fs::read(&registry).expect("registry is missing");

    let source_b = local_named_profile_source(
        &temp,
        "source-b",
        "digital-product-studio-plus",
        "fixture_b: B\n",
        &[("a.txt", b"profile B")],
    );
    let source_b = source_b.to_str().expect("source path is not UTF-8");
    let refused = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b,
            "--install-id",
            "omp-dps-plus",
        ],
    );
    assert_eq!(
        refused.status.code(),
        Some(1),
        "install did not refuse the different profile:\n{}",
        output_text(&refused)
    );
    let diagnostics = output_text(&refused);
    let missing_guidance = [
        (
            "existing target path",
            diagnostics.contains(&default_agent_dir.display().to_string()),
        ),
        (
            "existing and requested profile names",
            diagnostics.contains(PROFILE) && diagnostics.contains("digital-product-studio-plus"),
        ),
        (
            "separate-profile hint",
            diagnostics.contains("--target-profile digital-product-studio-plus"),
        ),
        (
            "exact existing-install-ID update command",
            diagnostics.contains("omp-profile update --install-id omp-dps"),
        ),
        (
            "update keeps the existing profile",
            diagnostics.contains("keeps 'digital-product-studio'"),
        ),
        (
            "update does not install the requested profile",
            diagnostics.contains("does not install 'digital-product-studio-plus'"),
        ),
    ]
    .into_iter()
    .filter_map(|(guidance, present)| (!present).then_some(guidance))
    .collect::<Vec<_>>();
    let diagnostics_lower = diagnostics.to_lowercase();
    for incorrect_claim in [
        "to point the existing install at the requested profile",
        "to switch the existing install to the requested profile",
    ] {
        assert!(
            !diagnostics_lower.contains(incorrect_claim),
            "recovery guidance falsely claims update changes the installed profile:\n{diagnostics}"
        );
    }

    assert_eq!(file_snapshot(&default_agent_dir), target_before);
    assert_eq!(file_snapshot(&state_root), state_before);
    assert_eq!(fs::read(&config_path).unwrap(), config_before);
    assert_eq!(fs::read(&manifest).unwrap(), manifest_before);
    assert_eq!(fs::read(&registry).unwrap(), registry_before);
    assert!(
        missing_guidance.is_empty(),
        "refusal omitted approved guidance {missing_guidance:?}:\n{diagnostics}"
    );
}

#[cfg(unix)]
#[test]
fn cli_guidance_symlinked_skills_dir_refusal_has_no_cross_profile_guidance() {
    let temp = TestDir::new();
    let default_agent_dir = temp.0.join("default-agent");
    let profile_agent_dir = temp.0.join("unused-profile-agent");
    let profile_name = "digital-product-studio-plus";
    let owner_source = local_named_profile_source(
        &temp,
        "owner-source",
        PROFILE,
        "fixture_owner: owner\n",
        &[("owner.txt", b"existing profile")],
    );
    let owner_source = owner_source
        .to_str()
        .expect("owner source path is not UTF-8");
    let installed = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            owner_source,
            "--install-id",
            "omp-owner",
        ],
    );
    assert_success(&installed);

    let requested_source = local_named_profile_source(
        &temp,
        "requested-source",
        "digital-product-studio-plus",
        "fixture_requested: requested\n",
        &[("requested.txt", b"requested profile")],
    );
    let requested_source = requested_source
        .to_str()
        .expect("requested source path is not UTF-8");
    let outside_skills = temp.0.join("outside-skills");
    fs::create_dir(&outside_skills).expect("failed to create external skills directory");
    let skills_link = temp.0.join("skills-link");
    symlink(&outside_skills, &skills_link).expect("failed to create skills-root symlink");

    let target_before = file_snapshot(&default_agent_dir);
    let state_root = temp.state_home().join("omp-profile");
    let state_before = file_snapshot(&state_root);
    let refused = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            requested_source,
            "--install-id",
            "omp-requested",
            "--skills-dir",
            skills_link.to_str().expect("skills path is not UTF-8"),
        ],
    );
    assert_eq!(
        refused.status.code(),
        Some(1),
        "install did not refuse the symlinked skills directory:\n{}",
        output_text(&refused)
    );
    let diagnostics = output_text(&refused);
    assert!(
        diagnostics.to_lowercase().contains("symlink"),
        "install did not report the symlinked skills directory:\n{diagnostics}"
    );
    assert!(
        !diagnostics.contains("guidance:"),
        "unrelated skills-directory refusal received cross-profile guidance:\n{diagnostics}"
    );
    assert!(
        !diagnostics.contains("omp-profile update --install-id"),
        "unrelated skills-directory refusal received an update command:\n{diagnostics}"
    );
    assert_eq!(file_snapshot(&default_agent_dir), target_before);
    assert_eq!(file_snapshot(&state_root), state_before);
}

#[cfg(unix)]
#[test]
fn cli_guidance_multi_owner_collision_names_file_owner_install_id() {
    let temp = TestDir::new();
    let default_agent_dir = temp.0.join("default-agent");
    let profile_agent_dir = temp.0.join("unused-profile-agent");
    let profile_name = "digital-product-studio-plus";
    let first_source = local_named_profile_source(
        &temp,
        "first-source",
        "alpha-profile",
        "fixture_alpha: alpha\n",
        &[("alpha.txt", b"alpha profile")],
    );
    let first_source = first_source
        .to_str()
        .expect("first source path is not UTF-8");
    let first_install = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "alpha-profile",
            "--source",
            first_source,
            "--install-id",
            "omp-alpha",
        ],
    );
    assert_success(&first_install);

    let file_owner_source = local_named_profile_source(
        &temp,
        "file-owner-source",
        "beta-profile",
        "fixture_beta: beta\n",
        &[("owned-collision.txt", b"beta profile")],
    );
    let file_owner_source = file_owner_source
        .to_str()
        .expect("file-owner source path is not UTF-8");
    let file_owner_install = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "beta-profile",
            "--source",
            file_owner_source,
            "--install-id",
            "omp-zeta",
        ],
    );
    assert_success(&file_owner_install);

    let third_source = local_named_profile_source(
        &temp,
        "third-source",
        "gamma-profile",
        "fixture_gamma: gamma\n",
        &[("owned-collision.txt", b"gamma profile")],
    );
    let third_source = third_source
        .to_str()
        .expect("third source path is not UTF-8");
    let target_before = file_snapshot(&default_agent_dir);
    let state_root = temp.state_home().join("omp-profile");
    let state_before = file_snapshot(&state_root);
    let refused = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "gamma-profile",
            "--source",
            third_source,
            "--install-id",
            "omp-gamma",
        ],
    );
    assert_eq!(
        refused.status.code(),
        Some(1),
        "install did not refuse the colliding file:\n{}",
        output_text(&refused)
    );
    let diagnostics = output_text(&refused);
    assert!(
        diagnostics.contains("owned-collision.txt"),
        "refusal did not identify the colliding file:\n{diagnostics}"
    );
    assert!(
        diagnostics.contains("omp-profile update --install-id omp-zeta"),
        "guidance did not name the install ID that owns the colliding file:\n{diagnostics}"
    );
    assert!(
        !diagnostics.contains("omp-profile update --install-id omp-alpha"),
        "guidance incorrectly named the lexicographically first, non-owning install ID:\n{diagnostics}"
    );
    assert_eq!(file_snapshot(&default_agent_dir), target_before);
    assert_eq!(file_snapshot(&state_root), state_before);
}

#[cfg(unix)]
#[test]
fn cli_guidance_disjoint_profiles_share_target_under_independent_install_ids() {
    let temp = TestDir::new();
    let default_agent_dir = temp.0.join("default-agent");
    let profile_agent_dir = temp.0.join("unused-profile-agent");
    let profile_name = "digital-product-studio-plus";
    let source_a = local_named_profile_source(
        &temp,
        "source-a",
        PROFILE,
        "fixture_a: A\n",
        &[("a.txt", b"profile A")],
    );
    let source_a = source_a.to_str().expect("source path is not UTF-8");
    let installed_a = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a,
            "--install-id",
            "omp-dps",
        ],
    );
    assert_success(&installed_a);

    let source_b = local_named_profile_source(
        &temp,
        "source-b",
        "digital-product-studio-plus",
        "fixture_b: B\n",
        &[("b.txt", b"profile B")],
    );
    let source_b = source_b.to_str().expect("source path is not UTF-8");
    let installed_b = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b,
            "--install-id",
            "omp-dps-plus",
        ],
    );
    assert_success(&installed_b);
    assert_eq!(
        fs::read(default_agent_dir.join("a.txt")).unwrap(),
        b"profile A"
    );
    assert_eq!(
        fs::read(default_agent_dir.join("b.txt")).unwrap(),
        b"profile B"
    );

    let registry = temp.state_home().join("omp-profile/registry.json");
    let registry_value: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry).expect("registry is missing"))
            .expect("registry is not valid JSON");
    let target = fs::canonicalize(&default_agent_dir)
        .expect("default target is missing")
        .display()
        .to_string();
    for (alias, profile) in [
        ("omp-dps", PROFILE),
        ("omp-dps-plus", "digital-product-studio-plus"),
    ] {
        assert_eq!(registry_value["aliases"][alias]["agent_dir"], target);
        assert_eq!(registry_value["aliases"][alias]["profile"], profile);
    }
}

#[cfg(unix)]
#[test]
fn cli_guidance_named_profile_dry_run_preserves_default_state() {
    let temp = TestDir::new();
    let default_agent_dir = temp.0.join("default-agent");
    let profile_name = "digital-product-studio-plus";
    let profile_root = temp.0.join("home/.omp/profiles").join(profile_name);
    let profile_agent_dir = profile_root.join("agent");
    let source_a = local_named_profile_source(
        &temp,
        "source-a",
        PROFILE,
        "fixture_a: A\n",
        &[("a.txt", b"profile A")],
    );
    let source_a = source_a.to_str().expect("source path is not UTF-8");
    let installed = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a,
            "--install-id",
            "omp-dps",
        ],
    );
    assert_success(&installed);

    let manifest = manifest_path(&temp, &default_agent_dir);
    let registry = temp.state_home().join("omp-profile/registry.json");
    let state_root = temp.state_home().join("omp-profile");
    let target_before = file_snapshot(&default_agent_dir);
    let state_before = file_snapshot(&state_root);
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");
    let registry_before = fs::read(&registry).expect("registry is missing");

    let source_b = local_named_profile_source(
        &temp,
        "source-b",
        "digital-product-studio-plus",
        "fixture_b: B\n",
        &[("b.txt", b"profile B")],
    );
    let source_b = source_b.to_str().expect("source path is not UTF-8");
    let planned = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        profile_name,
        &profile_agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b,
            "--target-profile",
            profile_name,
            "--install-id",
            "omp-dps-plus",
            "--dry-run",
        ],
    );
    assert_success(&planned);
    let plan = String::from_utf8_lossy(&planned.stdout);
    assert!(
        plan.contains(&profile_agent_dir.display().to_string()),
        "dry-run plan did not target the named profile agent directory:\n{plan}"
    );
    assert!(
        !plan.contains(&default_agent_dir.display().to_string()),
        "dry-run plan used the existing default target:\n{plan}"
    );
    assert!(
        !profile_root.exists() && !profile_agent_dir.exists(),
        "dry-run created profile or agent directories"
    );
    assert_eq!(file_snapshot(&default_agent_dir), target_before);
    assert_eq!(file_snapshot(&state_root), state_before);
    assert_eq!(fs::read(&manifest).unwrap(), manifest_before);
    assert_eq!(fs::read(&registry).unwrap(), registry_before);
    let registry_value: serde_json::Value =
        serde_json::from_slice(&registry_before).expect("registry is not valid JSON");
    assert!(
        registry_value["aliases"].get("omp-dps-plus").is_none(),
        "dry-run registered the new alias"
    );
}

#[cfg(unix)]
#[test]
fn cli_guidance_status_distinguishes_manifest_from_registry_install_id() {
    let temp = TestDir::new();
    let profile_name = "manifest-only";
    let profile_agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile_name)
        .join("agent");
    let source = local_named_profile_source(
        &temp,
        "source",
        PROFILE,
        "fixture: true\n",
        &[("payload.txt", b"installed")],
    );
    let installed = install_from_source(&temp, &profile_agent_dir, &source, &[]);
    assert_success(&installed);

    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let mut registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("registry is missing"))
            .expect("registry is not valid JSON");
    let aliases = registry["aliases"]
        .as_object_mut()
        .expect("registry aliases are not an object");
    assert!(
        aliases.remove("agent").is_some(),
        "test setup did not register the expected default install ID"
    );
    fs::write(
        &registry_path,
        serde_json::to_vec(&registry).expect("failed to serialize registry fixture"),
    )
    .expect("failed to remove the test install ID registration");
    assert!(
        manifest_path(&temp, &profile_agent_dir).is_file(),
        "test setup lost the existing profile manifest"
    );
    assert!(
        registry["aliases"]
            .as_object()
            .is_some_and(|aliases| aliases.is_empty()),
        "test setup unexpectedly retained an install ID: {registry}"
    );

    let output = run_cli_with_fake_omp(
        &temp,
        &temp.0.join("unused-default-agent"),
        profile_name,
        &profile_agent_dir,
        &["status", "--target-profile", profile_name],
    );
    assert_success(&output);
    let status = output_text(&output);
    assert!(
        status.contains("manifest profile package: digital-product-studio"),
        "status did not identify the profile manifest:\n{status}"
    );
    assert!(
        status.contains("registry install ID: none"),
        "status did not distinguish an absent registry install ID:\n{status}"
    );
    assert!(
        status.contains(&profile_agent_dir.display().to_string()),
        "status omitted the resolved target path:\n{status}"
    );
    assert!(
        status.contains("target profile: manifest-only"),
        "status omitted the target profile:\n{status}"
    );
}

#[cfg(unix)]
#[test]
fn default_target_comes_from_omp_config_path() {
    let temp = TestDir::new();
    let active_dir = temp.0.join("active-omp-agent");
    let bin_dir = temp.0.join("bin");
    fs::create_dir_all(&bin_dir).expect("failed to create fake PATH");
    let fake_omp = bin_dir.join("omp");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         if [ \"$1 $2\" = \"config path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(bin_dir).chain(std::env::split_paths(&inherited_path)),
    )
    .expect("failed to build isolated PATH");

    let source = default_profile_source(&temp);
    let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args(["install", "--profile", PROFILE, "--source"])
        .arg(source)
        .env("PATH", path)
        .env("OMP_TEST_AGENT_DIR", &active_dir)
        .output()
        .expect("failed to execute installer with default target");
    assert_success(&output);
    assert!(
        active_dir.join("agents/marketing.md").is_file(),
        "install did not use omp config path"
    );
    assert!(!temp.0.join("agent").exists());
}

#[cfg(unix)]
#[test]
fn install_and_remove_snapshots_are_timestamped_and_private() {
    fn assert_private_tree(root: &Path) {
        fn check(directory: &Path) {
            assert_eq!(
                fs::metadata(directory).unwrap().permissions().mode() & 0o777,
                0o700,
                "state directory is not owner-only: {}",
                directory.display()
            );
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    check(&path);
                } else if entry.file_type().unwrap().is_file() {
                    assert_eq!(
                        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                        0o600,
                        "state file is not owner-only: {}",
                        path.display()
                    );
                }
            }
        }
        check(root);
    }

    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"local: before-install\n";
    fs::write(&config, original_config).expect("failed to seed config.yml");
    let installed = run_cli(
        &temp,
        &agent_dir,
        &["install", "--profile", PROFILE, "--config-merge"],
    );
    assert_success(&installed);

    let state_root = temp.state_home().join("omp-profile");
    let install_backup = files_under(&state_root)
        .into_iter()
        .find(|path| fs::read(path).is_ok_and(|bytes| bytes.as_slice() == original_config))
        .expect("install did not back up the original config");
    assert!(
        install_backup.ancestors().any(|path| path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("install-"))),
        "install backup path was not timestamped"
    );
    let config_before_remove = fs::read(&config).expect("installed config is missing");
    let agent_file = agent_dir.join("agents/marketing.md");
    let agent_bytes = fs::read(&agent_file).expect("installed agent file is missing");

    let removed = run_cli(&temp, &agent_dir, &["remove", "--profile", PROFILE]);
    assert_success(&removed);
    let remove_snapshot_files = files_under(&state_root);
    assert!(
        remove_snapshot_files
            .iter()
            .any(|path| fs::read(path).is_ok_and(|bytes| bytes == config_before_remove)),
        "remove did not snapshot config before mutation"
    );
    assert!(
        remove_snapshot_files
            .iter()
            .any(|path| fs::read(path).is_ok_and(|bytes| bytes == agent_bytes)),
        "remove did not snapshot owned files before mutation"
    );
    assert!(
        remove_snapshot_files.iter().any(|path| {
            path.ancestors().any(|parent| {
                parent
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("remove-"))
            })
        }),
        "remove snapshot path was not timestamped"
    );
    assert_private_tree(&temp.state_home());
}
fn run_cli_without_agent_dir(temp: &TestDir, args: &[&str]) -> Output {
    cli_command(temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args(args)
        .output()
        .expect("failed to execute omp-profile")
}

#[test]
fn install_repeated_extra_skills_dirs_register_in_active_config_and_publish_candidate() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");

    let existing = temp.0.join("existing-custom-skills");
    let extra_one = temp.0.join("extra-skills-one");
    let extra_two = temp.0.join("extra-skills-two");
    for path in [&existing, &extra_one, &extra_two] {
        fs::create_dir_all(path).expect("failed to create custom skills directory");
    }

    let existing_path = resolve_test_path(&existing);
    let extra_one_path = resolve_test_path(&extra_one);
    let extra_two_path = resolve_test_path(&extra_two);
    let extra_one_arg = extra_one.to_str().expect("test path is not UTF-8");
    let extra_two_arg = extra_two.to_str().expect("test path is not UTF-8");
    fs::write(
        agent_dir.join("config.yml"),
        format!("skills:\n  customDirectories:\n    - {existing_path}\n"),
    )
    .expect("failed to seed active config");

    let package_config = "profile:\n  value: candidate\n";
    let source = local_profile_source(&temp, package_config, &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--extra-skills-dir",
            extra_one_arg,
            "--extra-skills-dir",
            extra_two_arg,
        ],
    );
    assert_success(&installed);

    let active_config =
        fs::read_to_string(agent_dir.join("config.yml")).expect("active config disappeared");
    let expected_custom_directories = format!(
        "skills:\n  customDirectories:\n    - {existing_path}\n    - {extra_one_path}\n    - {extra_two_path}"
    );
    assert!(
        active_config.contains(&expected_custom_directories),
        "active config did not register every root under skills.customDirectories:\n{active_config}"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new"))
            .expect("package config candidate was not published"),
        package_config.as_bytes(),
        "default install did not leave package config as the candidate"
    );
}
#[test]
fn extra_skills_dir_append_preserves_custom_directories_inherited_through_yaml_merge() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("user-skills");
    let extra_root = temp.0.join("extra-skills");
    fs::create_dir_all(&user_root).expect("failed to create user skills root");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let user_root_path = resolve_test_path(&user_root);
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("skills path is not UTF-8");
    fs::write(
        &active_config,
        format!(
            "user_skills: &user_skills\n  customDirectories:\n    - {user_root_path}\nskills:\n  <<: *user_skills\nlocal: keep\n"
        ),
    )
    .expect("failed to seed config with inherited customDirectories");
    let source = local_profile_source(&temp, "package: true\n", &[]);

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--extra-skills-dir", extra_root_arg],
    );
    assert_success(&installed);

    let active = fs::read_to_string(&active_config).expect("install removed the active config");
    let expected_custom_directories = format!(
        "skills:\n  <<: *user_skills\n  customDirectories:\n    - {user_root_path}\n    - {extra_root_path}"
    );
    assert_eq!(
        active.matches(expected_custom_directories.as_str()).count(),
        1,
        "appending an extra skills root lost the inherited user root from skills.customDirectories:\n{active}"
    );
}
#[test]
fn equivalent_extra_skills_roots_deduplicate_without_rewriting_existing_spelling() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let parent = temp.0.join("path-parent");
    let requested_root = temp.0.join("skills");
    fs::create_dir_all(&parent).expect("failed to create skills path parent");
    fs::create_dir_all(&requested_root).expect("failed to create requested skills root");
    let existing_spelling = format!("{}/../skills", parent.display());
    let requested_path = resolve_test_path(&requested_root);
    let requested_arg = requested_root
        .to_str()
        .expect("requested skills path is not UTF-8");
    let original_config =
        format!("local: keep\nskills:\n  customDirectories:\n    - {existing_spelling}\n");
    fs::write(&active_config, &original_config).expect("failed to seed active config");
    let source = local_profile_source(&temp, "package: true\n", &[]);

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "equivalent-extra-root",
            "--extra-skills-dir",
            requested_arg,
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    let existing_entry = format!("- {existing_spelling}");
    let requested_entry = format!("- {requested_path}");
    assert_eq!(
        after_install
            .lines()
            .filter(|line| line.trim() == existing_entry.as_str())
            .count(),
        1,
        "install rewrote or duplicated the pre-existing path spelling:\n{after_install}"
    );
    assert!(
        !after_install
            .lines()
            .any(|line| line.trim() == requested_entry.as_str()),
        "install added an equivalent normalized path as a duplicate:\n{after_install}"
    );

    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir)).expect("ownership manifest is missing"),
    )
    .expect("ownership manifest is invalid JSON");
    let owned_roots = ownership["config_skill_dirs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        owned_roots.is_empty(),
        "install claimed ownership of an equivalent pre-existing root:\n{ownership}"
    );

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "equivalent-extra-root"]);
    assert_success(&removed);
    let after_remove = fs::read_to_string(&active_config).expect("remove deleted the user config");
    assert_eq!(
        after_remove
            .lines()
            .filter(|line| line.trim() == existing_entry.as_str())
            .count(),
        1,
        "remove withdrew or duplicated the pre-existing equivalent root:\n{after_remove}"
    );
}

#[test]
fn sibling_alias_merge_refuses_normalized_equivalent_package_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let shared_root = temp.0.join("sibling-b-skills");
    let spelling_parent = temp.0.join("package-path-parent");
    fs::create_dir_all(&shared_root).expect("failed to create sibling skills root");
    fs::create_dir_all(&spelling_parent).expect("failed to create package path parent");
    let shared_root_path = resolve_test_path(&shared_root);
    let package_root_spelling = format!("{}/../sibling-b-skills", spelling_parent.display());
    assert_ne!(package_root_spelling, shared_root_path);
    assert_eq!(
        normalize_test_path(Path::new(&package_root_spelling)),
        PathBuf::from(&shared_root_path),
        "test paths must be lexically equivalent"
    );
    let shared_root_arg = shared_root.to_str().expect("skills path is not UTF-8");

    let source_b = local_named_profile_source(
        &temp,
        "normalized-overlap-source-b",
        "digital-product-studio-plus",
        "sibling_b: true\n",
        &[("sibling-b.txt", b"sibling B")],
    );
    let source_a = local_named_profile_source(
        &temp,
        "normalized-overlap-source-a",
        PROFILE,
        &format!("skills:\n  customDirectories:\n    - {package_root_spelling}\n"),
        &[("alias-a.txt", b"alias A")],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "normalized-overlap-b",
            "--config-merge",
            "--extra-skills-dir",
            shared_root_arg,
        ],
    );
    assert_success(&installed_b);
    let active_after_b = fs::read(&active_config).expect("sibling B did not create active config");
    let manifest = manifest_path(&temp, &agent_dir);
    let sibling_manifest = fs::read(&manifest).expect("sibling B ownership manifest is missing");

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "normalized-overlap-a",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert!(
        !installed_a.status.success(),
        "package root with a normalized-equivalent spelling bypassed sibling ownership:\n{}",
        output_text(&installed_a)
    );
    assert_eq!(
        fs::read(&active_config).expect("refused install removed active config"),
        active_after_b,
        "refused install changed active config"
    );
    assert_eq!(
        fs::read(&manifest).expect("refused install removed sibling B manifest"),
        sibling_manifest,
        "refused install changed sibling B ownership manifest"
    );
}

#[test]
fn extra_skills_dirs_reinstall_adds_paths_and_remove_preserves_user_entries() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");

    let existing = temp.0.join("existing-custom-skills");
    let user = temp.0.join("user-custom-skills");
    let already_registered = temp.0.join("same-as-cli-root");
    let extra_one = temp.0.join("extra-skills-one");
    let extra_two = temp.0.join("extra-skills-two");
    for path in [
        &existing,
        &user,
        &already_registered,
        &extra_one,
        &extra_two,
    ] {
        fs::create_dir_all(path).expect("failed to create custom skills directory");
    }

    let existing_path = resolve_test_path(&existing);
    let user_path = resolve_test_path(&user);
    let already_registered_path = resolve_test_path(&already_registered);
    let extra_one_path = resolve_test_path(&extra_one);
    let extra_two_path = resolve_test_path(&extra_two);
    let already_registered_arg = already_registered.to_str().expect("test path is not UTF-8");
    let extra_one_arg = extra_one.to_str().expect("test path is not UTF-8");
    let extra_two_arg = extra_two.to_str().expect("test path is not UTF-8");
    let original_config = format!(
        "local: keep\nskills:\n  customDirectories:\n    - {existing_path}\n    - {user_path}\n    - {already_registered_path}\n"
    );
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, &original_config).expect("failed to seed active config");
    let source = local_profile_source(&temp, "package: true\n", &[]);

    let first = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "extra-dir-lifecycle",
            "--extra-skills-dir",
            already_registered_arg,
            "--extra-skills-dir",
            extra_one_arg,
        ],
    );
    assert_success(&first);
    let after_first = fs::read_to_string(&active_config).expect("active config disappeared");
    assert_eq!(
        after_first
            .matches(already_registered_path.as_str())
            .count(),
        1,
        "install duplicated a pre-existing identical root:\n{after_first}"
    );
    assert_eq!(
        after_first.matches(extra_one_path.as_str()).count(),
        1,
        "install did not register the first owned root exactly once:\n{after_first}"
    );

    let second = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "extra-dir-lifecycle",
            "--extra-skills-dir",
            extra_two_arg,
        ],
    );
    assert_success(&second);
    let after_second = fs::read_to_string(&active_config).expect("active config disappeared");
    for path in [
        &existing_path,
        &user_path,
        &already_registered_path,
        &extra_one_path,
        &extra_two_path,
    ] {
        assert_eq!(
            after_second.matches(path.as_str()).count(),
            1,
            "reinstall lost or duplicated {path}:\n{after_second}"
        );
    }

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "extra-dir-lifecycle"]);
    assert_success(&removed);
    assert_eq!(
        fs::read(&active_config).expect("remove deleted the user config"),
        original_config.as_bytes(),
        "remove did not withdraw only this install's roots"
    );
}

#[test]
fn remove_retry_preserves_recreated_user_skills_registration_after_config_deletion() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let extra_root = temp.0.join("extra-root");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");

    let source = local_profile_source(
        &temp,
        "unused: package config\n",
        &[("agents/managed.md", b"package-owned file\n")],
    );
    let package_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::remove_file(package_config).expect("failed to remove package config from fixture");
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "extra-dir-remove-retry",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);

    let edited_file = agent_dir.join("agents/managed.md");
    let installed_file = fs::read(&edited_file).expect("installed managed file is missing");
    fs::write(&edited_file, b"user-edited managed file\n")
        .expect("failed to edit installed managed file");

    let first_remove =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "extra-dir-remove-retry"]);
    assert_success(&first_remove);
    assert!(
        !active_config.exists(),
        "first remove did not delete the installer-created config"
    );
    assert!(
        edited_file.exists(),
        "first remove deleted the edited managed file"
    );
    let manifest = manifest_path(&temp, &agent_dir);
    assert!(
        manifest.is_file(),
        "first remove discarded the partial manifest needed to retry"
    );

    fs::write(
        &active_config,
        format!("skills:\n  customDirectories:\n    - {extra_root_path}\n"),
    )
    .expect("failed to recreate user config registration");
    fs::write(&edited_file, installed_file).expect("failed to restore managed file bytes");

    let retry =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "extra-dir-remove-retry"]);
    assert_success(&retry);
    let recreated_config =
        fs::read_to_string(&active_config).expect("retry removed the recreated user config");
    assert_eq!(
        recreated_config.matches(extra_root_path.as_str()).count(),
        1,
        "retry removed or duplicated the recreated user registration:\n{recreated_config}"
    );
    assert!(
        !edited_file.exists(),
        "retry did not remove the restored managed file"
    );
    assert!(
        !manifest.exists(),
        "completed retry left the ownership manifest"
    );
}

#[test]
fn remove_retry_preserves_new_skills_registration_when_config_was_absent() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let extra_root = temp.0.join("extra-root");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let install_id = "extra-dir-remove-config-absent";

    let source = local_profile_source(
        &temp,
        "unused: package config\n",
        &[("agents/managed.md", b"package-owned file\n")],
    );
    fs::remove_file(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
    )
    .expect("failed to remove package config from fixture");
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);
    assert!(
        fs::read_to_string(&active_config)
            .expect("install did not create its active config")
            .contains(extra_root_path.as_str()),
        "install did not register the extra skills root"
    );

    let managed_file = agent_dir.join("agents/managed.md");
    let installed_file = fs::read(&managed_file).expect("installed managed file is missing");
    fs::write(&managed_file, b"user-edited managed file\n")
        .expect("failed to edit installed managed file");
    fs::remove_file(&active_config).expect("failed to remove active config before removal");

    let first_remove = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&first_remove);
    assert!(
        !active_config.exists(),
        "remove recreated a config that was already absent"
    );
    assert!(
        managed_file.exists(),
        "first remove deleted the edited managed file"
    );
    let manifest = manifest_path(&temp, &agent_dir);
    assert!(
        manifest.is_file(),
        "first remove discarded the partial manifest needed to retry"
    );

    fs::write(
        &active_config,
        format!("skills:\n  customDirectories:\n    - {extra_root_path}\n"),
    )
    .expect("failed to create a new user config registration");
    fs::write(&managed_file, installed_file).expect("failed to restore managed file bytes");

    let retry = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&retry);
    let recreated_config =
        fs::read_to_string(&active_config).expect("retry removed the newly created user config");
    assert_eq!(
        recreated_config.matches(extra_root_path.as_str()).count(),
        1,
        "retry removed or duplicated the new user registration:\n{recreated_config}"
    );
    assert!(
        !managed_file.exists(),
        "retry did not remove the restored managed file"
    );
    assert!(
        !manifest.exists(),
        "completed retry left the ownership manifest"
    );
}

#[test]
fn remove_retry_preserves_recreated_user_extension_registration_after_config_deletion() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/retry-hook.ts\n",
        &[
            ("extensions/retry-hook.ts", b"package extension\n"),
            ("agents/managed.md", b"package-owned managed file\n"),
        ],
    );
    let hook_path = agent_dir
        .join("extensions/retry-hook.ts")
        .display()
        .to_string();
    let install_id = "extension-remove-retry";
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    let installed_config =
        fs::read_to_string(&active_config).expect("install did not create its config");
    assert_eq!(
        installed_config.matches(&hook_path).count(),
        1,
        "install did not register the package extension exactly once:\n{installed_config}"
    );
    let managed_file = agent_dir.join("agents/managed.md");
    let installed_file = fs::read(&managed_file).expect("installed managed file is missing");
    fs::write(&managed_file, b"user-edited managed file\n")
        .expect("failed to edit installed managed file");

    let first_remove = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&first_remove);
    assert!(
        !active_config.exists(),
        "first remove did not delete the installer-created config"
    );
    assert!(
        managed_file.exists(),
        "first remove deleted the edited managed file"
    );
    let manifest = manifest_path(&temp, &agent_dir);
    assert!(
        manifest.is_file(),
        "first remove discarded the partial manifest needed to retry"
    );

    fs::write(&active_config, format!("extensions:\n  - {hook_path}\n"))
        .expect("failed to recreate user extension registration");
    fs::write(&managed_file, installed_file).expect("failed to restore managed file bytes");

    let retry = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&retry);
    let recreated_config =
        fs::read_to_string(&active_config).expect("retry removed the recreated user config");
    assert_eq!(
        recreated_config.matches(&hook_path).count(),
        1,
        "retry removed or duplicated the recreated user extension registration:\n{recreated_config}"
    );
    assert!(
        !managed_file.exists(),
        "retry did not remove the restored managed file"
    );
    assert!(
        !manifest.exists(),
        "completed retry left the ownership manifest"
    );
}

#[test]
fn extra_skills_dirs_update_reasserts_owned_roots_after_config_edits() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("user-skills");
    let extra_root = temp.0.join("owned-skills");
    fs::create_dir_all(&user_root).expect("failed to create user skills root");
    fs::create_dir_all(&extra_root).expect("failed to create owned skills root");
    let user_root_path = user_root.to_str().expect("test path is not UTF-8");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    fs::write(&active_config, "local: initial\n").expect("failed to seed active config");
    let source = local_profile_source(&temp, "package: true\n", &[]);

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "extra-dir-update",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);

    fs::write(
        &active_config,
        format!("local: user-edited\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to simulate user config edits");
    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "extra-dir-update",
            "--config-merge",
        ],
    );
    assert_success(&updated);

    let after_update = fs::read_to_string(&active_config).expect("update deleted active config");
    assert_eq!(
        after_update.matches(extra_root_path.as_str()).count(),
        1,
        "update did not reassert its owned root exactly once:\n{after_update}"
    );
    assert!(
        after_update.contains(user_root_path) && after_update.contains("local: user-edited"),
        "update dropped user config edits:\n{after_update}"
    );
}

#[test]
fn extra_skills_dir_relative_path_is_rejected_before_target_or_state_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let original_config = b"local: unchanged\n";
    fs::write(&active_config, original_config).expect("failed to seed active config");
    let source = local_profile_source(
        &temp,
        "package: true\n",
        &[("agents/managed.md", b"package-owned file\n")],
    );
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let agent_arg = agent_dir.to_str().expect("agent path is not UTF-8");
    let relative_root = "relative-extra-skills-root";

    let mut command = cli_command(&temp, &temp.0);
    command.args([
        "install",
        "--profile",
        PROFILE,
        "--source",
        source_arg,
        "--agent-dir",
        agent_arg,
        "--extra-skills-dir",
        relative_root,
    ]);
    let output = command.output().expect("failed to execute omp-profile");
    assert!(
        !output.status.success(),
        "install accepted a relative --extra-skills-dir"
    );
    let diagnostics = output_text(&output);
    assert!(
        diagnostics.contains("--extra-skills-dir") && diagnostics.contains("absolute"),
        "relative-path refusal was not actionable:\n{diagnostics}"
    );
    assert_eq!(
        fs::read(&active_config).expect("active config disappeared"),
        original_config
    );
    assert!(!agent_dir.join("agents/managed.md").exists());
    assert!(!agent_dir.join("config.yml.new").exists());
    assert!(!manifest_path(&temp, &agent_dir).exists());
    assert!(
        !temp.state_home().exists(),
        "relative path created installer state"
    );
    assert!(
        !temp.0.join(relative_root).exists(),
        "relative extra root was created"
    );
}

#[test]
fn extra_skills_dir_expands_bare_tilde_to_home_and_succeeds() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: keep\n").expect("failed to seed active config");
    let source = local_profile_source(&temp, "package: true\n", &[]);
    let home = temp.0.join("home");
    let home_path = resolve_test_path(&home);

    let installed = install_from_source(&temp, &agent_dir, &source, &["--extra-skills-dir", "~"]);
    assert_success(&installed);
    let installed_config = fs::read_to_string(active_config).expect("active config disappeared");
    assert!(
        installed_config.contains(home_path.as_str()),
        "bare ~ was not registered as HOME ({home_path}):\n{installed_config}"
    );
}

#[test]
fn extra_skills_dirs_expand_home_and_warn_for_missing_roots_in_json() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    fs::write(agent_dir.join("config.yml"), "local: keep\n").expect("failed to seed active config");
    let source = local_profile_source(&temp, "package: true\n", &[]);

    let missing_absolute = temp.0.join("missing-absolute-skills");
    let absolute_arg = missing_absolute.to_str().expect("test path is not UTF-8");
    let absolute_path = resolve_test_path(&missing_absolute);
    let tilde_arg = "~/missing-tilde-skills";
    let expanded_tilde = temp.0.join("home/missing-tilde-skills");
    assert!(!missing_absolute.exists());
    assert!(!expanded_tilde.exists());

    let output = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--extra-skills-dir",
            absolute_arg,
            "--extra-skills-dir",
            tilde_arg,
            "--json",
        ],
    );
    assert_success(&output);
    let document: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("install JSON is invalid");
    assert_eq!(document["command"], "install");
    let lines = document["lines"]
        .as_array()
        .expect("install JSON omitted output lines");
    let rendered_lines = lines
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let expanded_tilde_path = resolve_test_path(&expanded_tilde);
    assert!(
        rendered_lines.contains("warning")
            && rendered_lines.contains(absolute_path.as_str())
            && rendered_lines.contains(expanded_tilde_path.as_str()),
        "JSON output omitted missing-root warnings:\n{rendered_lines}"
    );
    let active_config =
        fs::read_to_string(agent_dir.join("config.yml")).expect("active config disappeared");
    assert!(
        active_config.contains(absolute_path.as_str())
            && active_config.contains(expanded_tilde_path.as_str()),
        "config did not record absolute and home-expanded roots:\n{active_config}"
    );
    assert!(
        !missing_absolute.exists(),
        "installer created the missing absolute root"
    );
    assert!(
        !expanded_tilde.exists(),
        "installer created the missing tilde root"
    );
}

#[test]
fn extra_skills_dirs_are_reconciled_across_candidate_merge_and_replace() {
    let modes: [(&str, &[&str]); 3] = [
        ("candidate", &[]),
        ("merge", &["--config-merge"]),
        ("replace", &["--config-replace"]),
    ];

    for (mode, mode_args) in modes {
        let temp = TestDir::new();
        let agent_dir = temp.0.join("agent");
        fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
        let active_config = agent_dir.join("config.yml");
        let user_root = temp.0.join("user-skills");
        let extra_root = temp.0.join("extra-skills");
        fs::create_dir_all(&user_root).expect("failed to create user skills root");
        fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
        let user_root_path = user_root.to_str().expect("test path is not UTF-8");
        let extra_root_path = resolve_test_path(&extra_root);
        let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
        let original_config =
            format!("local: keep\nskills:\n  customDirectories:\n    - {user_root_path}\n");
        fs::write(&active_config, &original_config).expect("failed to seed active config");
        let package_config = "package: true\n";
        let source = local_profile_source(&temp, package_config, &[]);

        let mut args = vec!["--install-id", "extra-dir-config-mode"];
        args.extend_from_slice(mode_args);
        args.extend(["--extra-skills-dir", extra_root_arg]);
        let installed = install_from_source(&temp, &agent_dir, &source, &args);
        assert_success(&installed);

        let active = fs::read_to_string(&active_config).expect("active config disappeared");
        assert_eq!(
            active.matches(extra_root_path.as_str()).count(),
            1,
            "{mode} mode omitted or duplicated the CLI-owned root:\n{active}"
        );
        if mode == "replace" {
            assert!(
                !active.contains(user_root_path) && !active.contains("local: keep"),
                "replace mode retained the pre-replacement config:\n{active}"
            );
        } else {
            assert!(
                active.contains(user_root_path) && active.contains("local: keep"),
                "{mode} mode dropped user config:\n{active}"
            );
        }

        let candidate = agent_dir.join("config.yml.new");
        if mode == "candidate" {
            assert_eq!(
                fs::read(&candidate).expect("candidate mode omitted config.yml.new"),
                package_config.as_bytes()
            );
            assert!(!active.contains("package: true"));
        } else {
            assert!(active.contains("package: true"));
            assert!(!candidate.exists());
        }

        let removed =
            run_cli_without_agent_dir(&temp, &["remove", "--install-id", "extra-dir-config-mode"]);
        assert_success(&removed);
        let after_remove =
            fs::read_to_string(&active_config).expect("remove deleted the user's active config");
        assert!(
            after_remove.contains(user_root_path)
                && after_remove.contains("local: keep")
                && !after_remove.contains(extra_root_path.as_str())
                && !after_remove.contains("package: true"),
            "{mode} remove did not restore/preserve the original config:\n{after_remove}"
        );
        assert!(
            !candidate.exists(),
            "{mode} remove left a package candidate"
        );
    }
}

#[test]
fn extra_skills_dirs_compose_with_package_config_in_each_mode() {
    let modes: [(&str, &[&str]); 3] = [
        ("candidate", &[]),
        ("merge", &["--config-merge"]),
        ("replace", &["--config-replace"]),
    ];

    for (mode, mode_args) in modes {
        let temp = TestDir::new();
        let agent_dir = temp.0.join("agent");
        fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
        let active_config = agent_dir.join("config.yml");
        let user_root = temp.0.join("user-skills");
        let package_root = temp.0.join("package-skills");
        let cli_root = temp.0.join("cli-skills");
        for root in [&user_root, &package_root, &cli_root] {
            fs::create_dir_all(root).expect("failed to create skills root");
        }
        let user_root_path = user_root.to_str().expect("test path is not UTF-8");
        let package_root_path = package_root.to_str().expect("test path is not UTF-8");
        let cli_root_path = resolve_test_path(&cli_root);
        let cli_root_arg = cli_root.to_str().expect("test path is not UTF-8");
        let original_config =
            format!("local: keep\nskills:\n  customDirectories:\n    - {user_root_path}\n");
        fs::write(&active_config, &original_config).expect("failed to seed active config");
        let package_config = format!("skills:\n  customDirectories:\n    - {package_root_path}\n");
        let source = local_profile_source(&temp, &package_config, &[]);

        let mut args = vec!["--install-id", "package-and-cli-skills"];
        args.extend_from_slice(mode_args);
        args.extend(["--extra-skills-dir", cli_root_arg]);
        let installed = install_from_source(&temp, &agent_dir, &source, &args);
        assert_success(&installed);

        let active = fs::read_to_string(&active_config).expect("active config disappeared");
        if mode == "candidate" {
            assert!(
                active.contains(user_root_path) && active.contains(cli_root_path.as_str()),
                "candidate mode dropped user or CLI entries from active config:\n{active}"
            );
            assert!(
                !active.contains(package_root_path),
                "candidate mode installed package config into active config:\n{active}"
            );
            let candidate = fs::read_to_string(agent_dir.join("config.yml.new"))
                .expect("candidate mode omitted package config");
            assert!(
                candidate.contains(package_root_path)
                    && !candidate.contains(cli_root_path.as_str()),
                "candidate did not keep package and CLI entries separate:\n{candidate}"
            );
        } else if mode == "merge" {
            assert_eq!(
                active.matches(user_root_path).count(),
                1,
                "merge mode dropped or duplicated the existing user skills root:\n{active}"
            );
            assert_eq!(
                active.matches(package_root_path).count(),
                1,
                "merge mode dropped or duplicated the package skills root:\n{active}"
            );
            let package_index = active
                .find(package_root_path)
                .expect("merge result dropped package customDirectories entry");
            let cli_index = active
                .find(cli_root_path.as_str())
                .expect("merge result dropped CLI customDirectories entry");
            assert!(
                package_index < cli_index,
                "merge did not place the CLI root after the package entry:\n{active}"
            );
            assert!(
                active.contains("local: keep"),
                "merge mode dropped the target's unrelated config:\n{active}"
            );
        } else {
            let package_index = active
                .find(package_root_path)
                .expect("replace result dropped package customDirectories entry");
            let cli_index = active
                .find(cli_root_path.as_str())
                .expect("replace result dropped CLI customDirectories entry");
            assert!(
                package_index < cli_index,
                "replace did not append the CLI root after the package entry:\n{active}"
            );
            assert!(
                !active.contains("local: keep"),
                "replace mode retained unrelated target config:\n{active}"
            );
            assert!(
                !active.contains(user_root_path),
                "replace mode retained the pre-replacement custom root:\n{active}"
            );
        }

        let removed =
            run_cli_without_agent_dir(&temp, &["remove", "--install-id", "package-and-cli-skills"]);
        assert_success(&removed);
        let after_remove =
            fs::read_to_string(&active_config).expect("remove deleted the user's active config");
        assert!(
            after_remove.contains("local: keep")
                && !after_remove.contains(cli_root_path.as_str())
                && !after_remove.contains(package_root_path),
            "{mode} remove retained a package or CLI registration:\n{after_remove}"
        );
        assert!(
            after_remove.contains(user_root_path),
            "{mode} remove failed to restore the prior user root:\n{after_remove}"
        );
        assert!(!agent_dir.join("config.yml.new").exists());
    }
}

#[test]
fn sibling_config_replace_refusal_preserves_first_install_extra_skills_registration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let extra_root = temp.0.join("alias-a-extra-skills");
    fs::create_dir_all(&extra_root).expect("failed to create alias A skills root");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");

    let source_a = local_profile_source(&temp, "", &[]);
    fs::remove_file(
        source_a
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
    )
    .expect("failed to remove alias A package config");
    let installed_a = install_from_source(
        &temp,
        &agent_dir,
        &source_a,
        &[
            "--install-id",
            "alias-a",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed_a);
    let ownership_path = manifest_path(&temp, &agent_dir);
    let ownership_after_a =
        fs::read(&ownership_path).expect("alias A ownership manifest is missing");
    let active_after_a =
        fs::read(&active_config).expect("alias A did not create its active config");
    let active_text_after_a = String::from_utf8_lossy(&active_after_a);
    assert_eq!(
        active_text_after_a
            .matches(extra_root_path.as_str())
            .count(),
        1,
        "alias A did not register its extra skills root exactly once:\n{active_text_after_a}"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "alias A unexpectedly published a package config candidate"
    );

    let source_b = local_profile_source(&temp, "replacement: alias-b\n", &[]);
    let installed_b = install_from_source(
        &temp,
        &agent_dir,
        &source_b,
        &["--install-id", "alias-b", "--config-replace"],
    );
    assert!(
        !installed_b.status.success(),
        "alias B replaced a config owned by alias A:\n{}",
        output_text(&installed_b)
    );
    assert_eq!(
        fs::read(&active_config).expect("alias B removed alias A's active config"),
        active_after_a,
        "refused replacement changed alias A's active config"
    );

    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("alias A registry disappeared"))
            .expect("registry is not valid JSON after alias B refusal");
    assert!(
        registry["aliases"]["alias-a"].is_object(),
        "alias B refusal lost alias A's registry entry"
    );
    assert!(
        registry["aliases"].get("alias-b").is_none(),
        "refused alias B was recorded in the registry"
    );
    assert_eq!(
        fs::read(&ownership_path).expect("alias B refusal removed alias A's ownership manifest"),
        ownership_after_a,
        "refused replacement changed alias A's ownership manifest"
    );
}

#[test]
fn sibling_config_merge_preserves_separate_install_extra_skills_registration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let extra_a = temp.0.join("install-a-skills");
    let extra_b = temp.0.join("install-b-skills");
    fs::create_dir_all(&extra_a).expect("failed to create install A skills root");
    fs::create_dir_all(&extra_b).expect("failed to create install B skills root");
    let extra_a_path = resolve_test_path(&extra_a);
    let extra_b_path = resolve_test_path(&extra_b);
    let extra_a_arg = extra_a.to_str().expect("test path is not UTF-8");
    let extra_b_arg = extra_b.to_str().expect("test path is not UTF-8");

    let source_a = local_named_profile_source(
        &temp,
        "sibling-source-a",
        PROFILE,
        "install_a: true\n",
        &[("install-a.txt", b"install A")],
    );
    let source_b = local_named_profile_source(
        &temp,
        "sibling-source-b",
        "digital-product-studio-plus",
        "install_b: true\n",
        &[("install-b.txt", b"install B")],
    );
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "sibling-install-a",
            "--extra-skills-dir",
            extra_a_arg,
        ],
    );
    assert_success(&installed_a);
    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "sibling-install-b",
            "--config-merge",
            "--extra-skills-dir",
            extra_b_arg,
        ],
    );
    assert_success(&installed_b);

    let after_merge =
        fs::read_to_string(agent_dir.join("config.yml")).expect("merge removed active config");
    assert!(
        after_merge.contains("install_b: true"),
        "sibling install did not merge its package config:\n{after_merge}"
    );
    for (path, description) in [
        (extra_a_path.as_str(), "sibling install A's root"),
        (extra_b_path.as_str(), "sibling install B's root"),
    ] {
        assert_eq!(
            after_merge.matches(path).count(),
            1,
            "sibling merge lost or duplicated {description} ({path}):\n{after_merge}"
        );
    }

    let removed_b =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "sibling-install-b"]);
    assert_success(&removed_b);
    let after_remove_b =
        fs::read_to_string(agent_dir.join("config.yml")).expect("remove deleted active config");
    assert_eq!(
        after_remove_b.matches(extra_a_path.as_str()).count(),
        1,
        "removing sibling install B withdrew install A's registered root:\n{after_remove_b}"
    );
    assert!(
        !after_remove_b.contains(extra_b_path.as_str()),
        "removing sibling install B retained its own registered root:\n{after_remove_b}"
    );
}

#[test]
fn sibling_alias_merge_refuses_package_skills_root_owned_by_sibling() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let shared_root = temp.0.join("sibling-b-skills");
    fs::create_dir_all(&shared_root).expect("failed to create sibling skills root");
    let shared_root_path = resolve_test_path(&shared_root);
    let shared_root_arg = shared_root.to_str().expect("skills path is not UTF-8");

    let source_b = local_named_profile_source(
        &temp,
        "overlap-source-b",
        "digital-product-studio-plus",
        "sibling_b: true\n",
        &[("sibling-b.txt", b"sibling B")],
    );
    let source_a = local_named_profile_source(
        &temp,
        "overlap-source-a",
        PROFILE,
        &format!("skills:\n  customDirectories:\n    - {shared_root_path}\n"),
        &[("alias-a.txt", b"alias A")],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "overlap-b",
            "--config-merge",
            "--extra-skills-dir",
            shared_root_arg,
        ],
    );
    assert_success(&installed_b);
    let active_after_b = fs::read(&active_config).expect("sibling B did not create active config");
    let manifest = manifest_path(&temp, &agent_dir);
    let sibling_manifest = fs::read(&manifest).expect("sibling B ownership manifest is missing");
    let ownership: serde_json::Value =
        serde_json::from_slice(&sibling_manifest).expect("sibling B manifest is invalid JSON");
    assert!(
        ownership["config_skill_dirs"]
            .as_array()
            .is_some_and(|roots| roots
                .iter()
                .any(|root| root.as_str() == Some(shared_root_path.as_str()))),
        "sibling B did not record its extra skills root:\n{ownership}"
    );

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "overlap-a",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert!(
        !installed_a.status.success(),
        "package/sibling skills-root overlap was accepted:\n{}",
        output_text(&installed_a)
    );
    assert_eq!(
        fs::read(&active_config).expect("refused install removed active config"),
        active_after_b,
        "refused install changed active config"
    );
    assert_eq!(
        fs::read(&manifest).expect("refused install removed sibling B manifest"),
        sibling_manifest,
        "refused install changed sibling B ownership manifest"
    );
}

#[test]
fn sibling_alias_merge_preserves_duplicate_user_skills_root_occurrence() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let sibling_root = temp.0.join("sibling-b-skills");
    let package_root = temp.0.join("alias-a-package-skills");
    for root in [&sibling_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");

    let source_b = local_named_profile_source(
        &temp,
        "duplicate-source-b",
        "digital-product-studio-plus",
        "sibling_b: true\n",
        &[("sibling-b.txt", b"sibling B")],
    );
    let source_a = local_named_profile_source(
        &temp,
        "duplicate-source-a",
        PROFILE,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[("alias-a.txt", b"alias A")],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "duplicate-b",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&installed_b);
    let config_after_b =
        fs::read_to_string(&active_config).expect("sibling B did not create active config");
    assert_eq!(
        config_after_b.matches(sibling_root_path.as_str()).count(),
        1,
        "sibling B did not register its CLI-owned root exactly once:\n{config_after_b}"
    );

    let user_edited_config = format!("{config_after_b}    - {sibling_root_path}\n");
    fs::write(&active_config, &user_edited_config).expect("failed to add user root occurrence");

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "duplicate-a",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed_a);
    let alias_a_manifest = manifest_path(&temp, &agent_dir)
        .parent()
        .expect("agent state directory has no parent")
        .join("manifests")
        .join("duplicate-a.json");
    let alias_a_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(&alias_a_manifest).expect("alias A ownership manifest is missing"),
    )
    .expect("alias A ownership manifest is not valid JSON");
    let prior_roots =
        alias_a_ownership["config"]["prior"]["[\"skills\", \"customDirectories\"]"]["value"]
            .as_array()
            .expect("alias A did not record its prior customDirectories value");
    assert_eq!(
        prior_roots
            .iter()
            .filter(|root| root.as_str() == Some(sibling_root_path.as_str()))
            .count(),
        1,
        "alias A did not record the user-owned duplicate separately from sibling ownership:\n{alias_a_ownership}"
    );
    let config_after_a = fs::read_to_string(&active_config).expect("alias A removed active config");
    assert_eq!(
        config_after_a.matches(sibling_root_path.as_str()).count(),
        2,
        "merge did not preserve both live sibling-root occurrences:\n{config_after_a}"
    );
    assert!(
        config_after_a.contains(package_root_path.as_str()),
        "merge omitted alias A's distinct package skills root:\n{config_after_a}"
    );

    let removed_b = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "duplicate-b"]);
    assert_success(&removed_b);
    let config_after_remove_b =
        fs::read_to_string(&active_config).expect("removing sibling B deleted active config");
    assert_eq!(
        config_after_remove_b
            .matches(sibling_root_path.as_str())
            .count(),
        1,
        "removing sibling B did not leave exactly the user-owned occurrence:\n{config_after_remove_b}"
    );
    assert!(
        config_after_remove_b.contains(package_root_path.as_str()),
        "removing sibling B withdrew alias A's package skills root:\n{config_after_remove_b}"
    );

    let removed_a = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "duplicate-a"]);
    assert_success(&removed_a);
    let config_after_remove_a =
        fs::read_to_string(&active_config).expect("removing alias A deleted active config");
    assert_eq!(
        config_after_remove_a
            .matches(sibling_root_path.as_str())
            .count(),
        1,
        "removing alias A removed or duplicated the user-owned occurrence:\n{config_after_remove_a}"
    );
    assert!(
        !config_after_remove_a.contains(package_root_path.as_str()),
        "removing alias A retained its package-owned skills root:\n{config_after_remove_a}"
    );
}

#[test]
fn remove_preserves_sibling_skills_root_when_prior_custom_directories_was_null() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(
        &active_config,
        "local: keep\nskills:\n  customDirectories: null\n",
    )
    .expect("failed to seed null customDirectories config");

    let package_root = temp.0.join("package-skills");
    let sibling_root = temp.0.join("sibling-skills");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    fs::create_dir_all(&sibling_root).expect("failed to create sibling skills root");
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_path = resolve_test_path(&sibling_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    let package_root_arg = package_root.to_str().expect("skills path is not UTF-8");
    let source_a = local_profile_source(
        &temp,
        "local: package-a\nskills:\n  customDirectories: null\n",
        &[],
    );
    let installed_a = install_from_source(
        &temp,
        &agent_dir,
        &source_a,
        &[
            "--install-id",
            "null-prior-a",
            "--config-merge",
            "--extra-skills-dir",
            package_root_arg,
        ],
    );
    assert_success(&installed_a);

    let source_b = local_named_profile_source(
        &temp,
        "null-prior-source-b",
        "digital-product-studio-plus",
        "sibling_b: true\n",
        &[],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "null-prior-b",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&installed_b);
    let after_b = fs::read_to_string(&active_config).expect("sibling B removed the active config");
    assert_eq!(
        after_b.matches(package_root_path.as_str()).count(),
        1,
        "sibling install dropped alias A's package root:\n{after_b}"
    );
    assert_eq!(
        after_b.matches(sibling_root_path.as_str()).count(),
        1,
        "sibling B did not register its root exactly once:\n{after_b}"
    );

    let removed_a = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "null-prior-a"]);
    assert_success(&removed_a);
    let after_remove_a =
        fs::read_to_string(&active_config).expect("removing alias A deleted active config");
    assert_eq!(
        after_remove_a.matches(sibling_root_path.as_str()).count(),
        1,
        "removing alias A dropped sibling B's live skills root when prior customDirectories was null:\n{after_remove_a}"
    );
    assert!(
        !after_remove_a.contains(package_root_path.as_str()),
        "removing alias A retained its package-owned skills root:\n{after_remove_a}"
    );
}

#[test]
fn sibling_alias_merge_update_replaces_only_the_selected_package_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: initial-user\n").expect("failed to seed user config");

    let sibling_root = temp.0.join("sibling-skills");
    let package_root_v1 = temp.0.join("package-skills-v1");
    let package_root_v2 = temp.0.join("package-skills-v2");
    for root in [&sibling_root, &package_root_v1, &package_root_v2] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_v1_path = resolve_test_path(&package_root_v1);
    let package_root_v2_path = resolve_test_path(&package_root_v2);

    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    let source_b = local_named_profile_source(
        &temp,
        "sibling-update-source-b",
        "digital-product-studio-plus",
        "sibling_package: true\n",
        &[],
    );
    let source_a = local_profile_source(
        &temp,
        &format!("skills:\n  customDirectories:\n    - {package_root_v1_path}\n"),
        &[],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "sibling-b",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&installed_b);

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "sibling-a-update",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed_a);
    let after_install_a =
        fs::read_to_string(&active_config).expect("installing alias A removed active config");
    assert_eq!(
        after_install_a
            .matches(package_root_v1_path.as_str())
            .count(),
        1,
        "alias A did not register its package root exactly once:\n{after_install_a}"
    );
    assert_eq!(
        after_install_a.matches(sibling_root_path.as_str()).count(),
        1,
        "alias A did not preserve sibling B's root exactly once:\n{after_install_a}"
    );
    assert!(
        after_install_a.find(package_root_v1_path.as_str())
            < after_install_a.find(sibling_root_path.as_str()),
        "initial config did not order alias A's package root before sibling B's:\n{after_install_a}"
    );

    let edited_config = after_install_a.replace("local: initial-user", "local: edited-user");
    assert_ne!(
        edited_config, after_install_a,
        "test fixture did not contain the user-editable value"
    );
    fs::write(&active_config, edited_config).expect("failed to preserve a user config edit");
    fs::write(
        source_a
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        format!("skills:\n  customDirectories:\n    - {package_root_v2_path}\n"),
    )
    .expect("failed to update alias A's package config");

    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "sibling-a-update",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&updated);

    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(package_root_v2_path.as_str()).count(),
        1,
        "update did not replace alias A's package root exactly once:\n{after_update}"
    );
    assert_eq!(
        after_update.matches(sibling_root_path.as_str()).count(),
        1,
        "update lost or duplicated sibling B's root:\n{after_update}"
    );
    assert!(
        !after_update.contains(package_root_v1_path.as_str()),
        "update retained alias A's stale package root:\n{after_update}"
    );
    assert!(
        after_update.find(package_root_v2_path.as_str())
            < after_update.find(sibling_root_path.as_str()),
        "update did not keep alias A's package root before sibling B's:\n{after_update}"
    );
    assert!(
        after_update.contains("local: edited-user"),
        "update discarded the user's unrelated config edit:\n{after_update}"
    );

    let alias_a_manifest = manifest_path(&temp, &agent_dir)
        .parent()
        .expect("agent state directory has no parent")
        .join("manifests")
        .join("sibling-a-update.json");
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(&alias_a_manifest).expect("alias A ownership manifest is missing"),
    )
    .expect("alias A ownership manifest is invalid JSON");
    assert_eq!(
        ownership["config"]["installed"]["[\"skills\", \"customDirectories\"]"]["value"],
        serde_json::json!([package_root_v2_path]),
        "alias A's installed baseline did not track only its updated package root:\n{ownership}"
    );
}

#[test]
fn merge_update_preserves_user_skills_roots_when_package_first_declares_them() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("user-skills");
    let package_root = temp.0.join("new-package-skills");
    fs::create_dir_all(&user_root).expect("failed to create user skills root");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    let user_root_path = resolve_test_path(&user_root);
    let package_root_path = resolve_test_path(&package_root);
    fs::write(
        &active_config,
        format!("local: user\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed user config");

    let source = local_profile_source(&temp, "profile_value: initial\n", &[]);
    let install_id = "merge-new-skills-leaf-update";
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    assert_eq!(
        after_install.matches(user_root_path.as_str()).count(),
        1,
        "initial install lost or duplicated the user root:\n{after_install}"
    );

    fs::write(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        format!(
            "profile_value: updated\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
    )
    .expect("failed to make the package newly declare a skills root");
    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            install_id,
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&updated);

    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(user_root_path.as_str()).count(),
        1,
        "update lost or duplicated the user root when the package first declared this leaf:\n{after_update}"
    );
    assert_eq!(
        after_update.matches(package_root_path.as_str()).count(),
        1,
        "update did not register the newly declared package root exactly once:\n{after_update}"
    );
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("ownership manifest is missing after update"),
    )
    .expect("ownership manifest is invalid JSON");
    assert_eq!(
        ownership["config"]["installed"]["[\"skills\", \"customDirectories\"]"]["value"],
        serde_json::json!([package_root_path]),
        "updated installed baseline included the preserved user root:\n{ownership}"
    );
}
#[test]
fn target_profile_merge_update_replaces_declared_skills_root_after_user_edit() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("target-user-skills");
    let package_root_v1 = temp.0.join("target-package-skills-v1");
    let package_root_v2 = temp.0.join("target-package-skills-v2");
    for root in [&user_root, &package_root_v1, &package_root_v2] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let package_root_v1_path = resolve_test_path(&package_root_v1);
    let package_root_v2_path = resolve_test_path(&package_root_v2);

    let target_profile = "digital-product-studio-plus";
    let source = local_named_profile_source(
        &temp,
        "target-profile-root-update-source",
        target_profile,
        &format!("skills:\n  customDirectories:\n    - {package_root_v1_path}\n"),
        &[],
    );
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let install_id = "target-profile-root-update";
    fs::write(&active_config, "local: initial-user\n").expect("failed to seed user config");

    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            target_profile,
            "--source",
            source_arg,
            "--install-id",
            install_id,
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    assert_eq!(
        after_install.matches(package_root_v1_path.as_str()).count(),
        1,
        "install did not register the initial package root exactly once:\n{after_install}"
    );

    fs::write(
        &active_config,
        format!(
            "local: user-edited\nskills:\n  customDirectories:\n    - {package_root_v1_path}\n    - {user_root_path}\n"
        ),
    )
    .expect("failed to simulate target user skills edit");
    fs::write(
        source
            .join("profiles")
            .join(target_profile)
            .join("agent/config.yml"),
        format!("skills:\n  customDirectories:\n    - {package_root_v2_path}\n"),
    )
    .expect("failed to update the package-declared skills root");

    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            install_id,
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&updated);
    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(user_root_path.as_str()).count(),
        1,
        "update lost or duplicated the target user's skills root:\n{after_update}"
    );
    assert_eq!(
        after_update.matches(package_root_v2_path.as_str()).count(),
        1,
        "update did not register the new package root exactly once:\n{after_update}"
    );
    assert!(
        !after_update.contains(package_root_v1_path.as_str()),
        "update retained the stale package root:\n{after_update}"
    );
    assert!(
        after_update.contains("local: user-edited"),
        "update discarded the target user's unrelated config edit:\n{after_update}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the target config");
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the target user's only skills root:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_v1_path.as_str())
            && !after_remove.contains(package_root_v2_path.as_str()),
        "remove left a package-owned skills root in the target config:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: user-edited"),
        "remove discarded the target user's unrelated config edit:\n{after_remove}"
    );
}
#[test]
fn target_profile_update_removes_only_roots_owned_after_user_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("target-preserved-user-root");
    let package_root_v1 = temp.0.join("target-package-root-v1");
    let package_root_v2 = temp.0.join("target-package-root-v2");
    for root in [&user_root, &package_root_v1, &package_root_v2] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let package_root_v1_path = resolve_test_path(&package_root_v1);
    let package_root_v2_path = resolve_test_path(&package_root_v2);
    let target_profile = "digital-product-studio-plus";
    let source = local_named_profile_source(
        &temp,
        "target-preserved-root-update-source",
        target_profile,
        &format!(
            "skills:\n  customDirectories:\n    - {user_root_path}\n    - {package_root_v1_path}\n"
        ),
        &[],
    );
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let install_id = "target-preserved-root-update";
    fs::write(
        &active_config,
        format!("local: target-user\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed target config with the user's root");

    let installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            target_profile,
            "--source",
            source_arg,
            "--install-id",
            install_id,
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    assert_eq!(
        after_install.matches(user_root_path.as_str()).count(),
        1,
        "install lost or duplicated the target user's root:\n{after_install}"
    );
    assert_eq!(
        after_install.matches(package_root_v1_path.as_str()).count(),
        1,
        "install did not register the initial package root once:\n{after_install}"
    );
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("install did not write the ownership manifest"),
    )
    .expect("ownership manifest is invalid JSON");
    let roots_key = "[\"skills\", \"customDirectories\"]";
    assert_eq!(
        ownership["config"]["installed"][roots_key]["value"],
        serde_json::json!([user_root_path.clone(), package_root_v1_path.clone()]),
        "manifest did not record only the new package root alongside the user root:\n{ownership}"
    );

    fs::write(
        source
            .join("profiles")
            .join(target_profile)
            .join("agent/config.yml"),
        format!(
            "skills:\n  customDirectories:\n    - {user_root_path}\n    - {package_root_v2_path}\n"
        ),
    )
    .expect("failed to update the package-declared root");
    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            install_id,
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&updated);
    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(user_root_path.as_str()).count(),
        1,
        "update lost or duplicated the target user's root:\n{after_update}"
    );
    assert_eq!(
        after_update.matches(package_root_v2_path.as_str()).count(),
        1,
        "update did not register the replacement package root once:\n{after_update}"
    );
    assert!(
        !after_update.contains(package_root_v1_path.as_str()),
        "update retained the previous package root:\n{after_update}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the target config");
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the target user's root:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_v1_path.as_str())
            && !after_remove.contains(package_root_v2_path.as_str()),
        "remove left a package-owned skills root in the target config:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: target-user"),
        "remove discarded target user's unrelated config:\n{after_remove}"
    );
}

#[test]
fn sibling_alias_merge_update_dropped_package_skills_leaf_preserves_sibling_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: initial-user\n").expect("failed to seed user config");

    let sibling_root = temp.0.join("sibling-skills");
    let package_root = temp.0.join("package-skills");
    for root in [&sibling_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    let source_b = local_named_profile_source(
        &temp,
        "dropped-leaf-source-b",
        "digital-product-studio-plus",
        "sibling_package: true\n",
        &[],
    );
    let source_a = local_profile_source(
        &temp,
        &format!(
            "package_setting: initial\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
        &[],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "dropped-leaf-b",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&installed_b);

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "dropped-leaf-a",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed_a);
    let after_install =
        fs::read_to_string(&active_config).expect("installing alias A removed active config");
    for (path, description) in [
        (package_root_path.as_str(), "alias A's package root"),
        (sibling_root_path.as_str(), "sibling B's root"),
    ] {
        assert_eq!(
            after_install.matches(path).count(),
            1,
            "install did not register {description} exactly once:\n{after_install}"
        );
    }

    let edited_config = after_install.replace("local: initial-user", "local: edited-user");
    assert_ne!(
        edited_config, after_install,
        "test fixture did not contain the user-editable value"
    );
    fs::write(&active_config, edited_config).expect("failed to preserve a user config edit");
    fs::write(
        source_a
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        "package_setting: updated\n",
    )
    .expect("failed to drop alias A's package skills leaf");

    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "dropped-leaf-a",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&updated);

    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert!(
        !after_update.contains(package_root_path.as_str()),
        "update retained alias A's dropped package skills root:\n{after_update}"
    );
    assert_eq!(
        after_update.matches(sibling_root_path.as_str()).count(),
        1,
        "update removed or duplicated sibling B's skills root:\n{after_update}"
    );
    assert!(
        after_update.contains("local: edited-user")
            && after_update.contains("package_setting: updated"),
        "update lost a user edit or failed to update the remaining package config:\n{after_update}"
    );
}

#[test]
fn remove_partial_removal_discharges_absent_skills_roots() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "user_setting: preserve\n").expect("failed to seed user config");

    let root_p = temp.0.join("skills-p");
    let root_q = temp.0.join("skills-q");
    fs::create_dir_all(&root_p).expect("failed to create skills root P");
    fs::create_dir_all(&root_q).expect("failed to create skills root Q");
    let root_p_path = resolve_test_path(&root_p);
    let root_q_path = resolve_test_path(&root_q);
    let root_p_arg = root_p.to_str().expect("skills path is not UTF-8");
    let root_q_arg = root_q.to_str().expect("skills path is not UTF-8");
    let install_id = "partial-remove-absent-skills-roots";
    let managed_bytes = b"package-managed file\n";
    let source = local_profile_source(
        &temp,
        "package_setting: installed\n",
        &[("managed.txt", managed_bytes)],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--config-merge",
            "--extra-skills-dir",
            root_p_arg,
            "--extra-skills-dir",
            root_q_arg,
        ],
    );
    assert_success(&installed);

    let manifest = manifest_path(&temp, &agent_dir);
    let initial_ownership: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("ownership manifest is missing"))
            .expect("ownership manifest is invalid JSON");
    let initial_roots = initial_ownership["config_skill_dirs"]
        .as_array()
        .expect("manifest omitted CLI skills-root ownership");
    for path in [&root_p_path, &root_q_path] {
        assert!(
            initial_roots
                .iter()
                .any(|root| root.as_str() == Some(path.as_str())),
            "install did not record ownership of root {path}:\n{initial_ownership}"
        );
    }

    fs::write(
        &active_config,
        format!(
            "user_setting: preserve\npackage_setting: installed\nskills:\n  customDirectories:\n    - {root_p_path}\n"
        ),
    )
    .expect("failed to remove root Q from the active config");
    let managed = agent_dir.join("managed.txt");
    fs::write(&managed, b"user-edited managed file\n").expect("failed to edit the managed file");

    let first_remove = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&first_remove);
    let first_report = output_text(&first_remove);
    assert!(
        first_report.contains("partially removed"),
        "remove did not report its partial state:\n{first_report}"
    );
    let after_partial =
        fs::read_to_string(&active_config).expect("partial remove deleted the user config");
    assert!(
        after_partial.contains("user_setting: preserve")
            && !after_partial.contains(root_p_path.as_str())
            && !after_partial.contains(root_q_path.as_str()),
        "partial remove did not withdraw root P and the already-absent root Q while preserving user config:\n{after_partial}"
    );
    assert_eq!(
        fs::read(&managed).expect("partial remove deleted the edited managed file"),
        b"user-edited managed file\n",
        "partial remove overwrote the edited managed file"
    );

    let partial_ownership: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("partial manifest is missing"))
            .expect("partial manifest is invalid JSON");
    let remaining_roots = partial_ownership
        .get("config_skill_dirs")
        .map(|value| {
            value
                .as_array()
                .expect("partial manifest skills-root ownership is not an array")
        })
        .cloned()
        .unwrap_or_default();
    assert!(
        remaining_roots.is_empty(),
        "partial manifest retained ownership of withdrawn or already-absent roots:\n{partial_ownership}"
    );

    fs::write(
        &active_config,
        format!("user_setting: preserve\nskills:\n  customDirectories:\n    - {root_q_path}\n"),
    )
    .expect("failed to re-add root Q as a user registration");
    fs::write(&managed, managed_bytes).expect("failed to resolve managed-file conflict");

    let retry = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&retry);
    let after_retry =
        fs::read_to_string(&active_config).expect("retry removed the re-created user config");
    assert!(
        after_retry.contains("user_setting: preserve"),
        "retry did not preserve user config:\n{after_retry}"
    );
    assert_eq!(
        after_retry.matches(root_q_path.as_str()).count(),
        1,
        "retry removed or duplicated root Q after it became a user registration:\n{after_retry}"
    );
    assert!(
        !after_retry.contains(root_p_path.as_str()),
        "retry reintroduced or retained removed root P:\n{after_retry}"
    );
    assert!(
        !managed.exists(),
        "retry did not remove the now-unchanged managed file"
    );
    assert!(
        !manifest.exists(),
        "completed retry left the ownership manifest"
    );
}

#[test]
fn remove_partial_removal_discharges_absent_package_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "user_setting: preserve\n").expect("failed to seed user config");

    let package_root = temp.0.join("package-skills");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    let package_root_path = resolve_test_path(&package_root);
    let install_id = "partial-remove-absent-package-skills-root";
    let managed_bytes = b"package-managed file\n";
    let source = local_profile_source(
        &temp,
        &format!(
            "package_setting: installed\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
        &[("managed.txt", managed_bytes)],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    assert_eq!(
        after_install.matches(package_root_path.as_str()).count(),
        1,
        "install did not register the package-declared root:\n{after_install}"
    );

    fs::write(
        &active_config,
        "user_setting: preserve\npackage_setting: installed\n",
    )
    .expect("failed to remove the package root from the live config");
    let managed = agent_dir.join("managed.txt");
    fs::write(&managed, b"user-edited managed file\n").expect("failed to edit managed file");

    let manifest = manifest_path(&temp, &agent_dir);
    let first_remove = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&first_remove);
    let first_report = output_text(&first_remove);
    assert!(
        first_report.contains("partially removed"),
        "remove did not report its partial state:\n{first_report}"
    );
    let after_partial =
        fs::read_to_string(&active_config).expect("partial remove deleted the user config");
    assert!(
        after_partial.contains("user_setting: preserve")
            && !after_partial.contains(package_root_path.as_str()),
        "partial remove did not preserve user config without the absent package root:\n{after_partial}"
    );
    let partial_ownership: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("partial manifest is missing"))
            .expect("partial manifest is invalid JSON");
    assert!(
        !partial_ownership
            .to_string()
            .contains(package_root_path.as_str()),
        "partial manifest retained stale package-root ownership:\n{partial_ownership}"
    );

    fs::write(
        &active_config,
        format!(
            "user_setting: preserve\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
    )
    .expect("failed to re-register the package path as a user root");
    fs::write(&managed, managed_bytes).expect("failed to resolve managed-file conflict");

    let retry = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&retry);
    let after_retry =
        fs::read_to_string(&active_config).expect("retry removed the re-created user config");
    assert_eq!(
        after_retry.matches(package_root_path.as_str()).count(),
        1,
        "retry removed or duplicated the user registration at the former package-root path:\n{after_retry}"
    );
    assert!(
        after_retry.contains("user_setting: preserve"),
        "retry did not preserve user config:\n{after_retry}"
    );
    assert!(
        !managed.exists(),
        "retry did not remove the unchanged managed file"
    );
    assert!(
        !manifest.exists(),
        "completed retry left stale ownership active"
    );
}

#[test]
fn sibling_alias_merge_prior_excludes_sibling_owned_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_root = temp.0.join("user-skills");
    let sibling_root = temp.0.join("sibling-b-skills");
    let package_root = temp.0.join("alias-a-package-skills");
    for root in [&user_root, &sibling_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    let source_b = local_named_profile_source(
        &temp,
        "sibling-alias-source-b",
        "digital-product-studio-plus",
        "sibling_b: true\n",
        &[("sibling-b.txt", b"sibling B")],
    );
    let source_a = local_named_profile_source(
        &temp,
        "sibling-alias-source-a",
        PROFILE,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[("alias-a.txt", b"alias A")],
    );
    let source_b_arg = source_b.to_str().expect("source path is not UTF-8");
    let source_a_arg = source_a.to_str().expect("source path is not UTF-8");

    fs::write(
        &active_config,
        format!("local: user\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed user config");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "b",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&installed_b);
    let after_b = fs::read_to_string(&active_config).expect("sibling B removed the active config");
    assert_eq!(
        after_b.matches(user_root_path.as_str()).count(),
        1,
        "installing sibling B lost or duplicated the user-owned skills root:\n{after_b}"
    );
    assert_eq!(
        after_b.matches(sibling_root_path.as_str()).count(),
        1,
        "sibling B did not register its extra skills root exactly once:\n{after_b}"
    );
    let sibling_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("sibling B ownership manifest is missing"),
    )
    .expect("sibling B ownership manifest is not valid JSON");
    assert!(
        sibling_ownership["config_skill_dirs"]
            .as_array()
            .is_some_and(|roots| roots
                .iter()
                .any(|root| root.as_str() == Some(sibling_root_path.as_str()))),
        "sibling B did not record ownership of its extra skills root:\n{sibling_ownership}"
    );

    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "a",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed_a);
    let alias_a_manifest = manifest_path(&temp, &agent_dir)
        .parent()
        .expect("agent state directory has no parent")
        .join("manifests")
        .join("a.json");
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(&alias_a_manifest).expect("alias A ownership manifest is missing"),
    )
    .expect("alias A ownership manifest is not valid JSON");
    let prior_roots = ownership["config"]["prior"]["[\"skills\", \"customDirectories\"]"]["value"]
        .as_array()
        .expect("alias A did not record the customDirectories prior value");
    assert!(
        !prior_roots
            .iter()
            .any(|root| root.as_str() == Some(sibling_root_path.as_str())),
        "alias A recorded sibling B's owned root as prior state:\n{ownership}"
    );
    assert_eq!(
        prior_roots,
        &[serde_json::Value::String(user_root_path.clone())],
        "alias A's prior baseline did not retain only the user-owned root:\n{ownership}"
    );

    let removed_b = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "b"]);
    assert_success(&removed_b);
    let after_remove_b =
        fs::read_to_string(&active_config).expect("removing sibling B deleted active config");
    assert!(
        !after_remove_b.contains(sibling_root_path.as_str()),
        "removing sibling B retained its owned skills root:\n{after_remove_b}"
    );
    assert!(
        after_remove_b.contains(package_root_path.as_str()),
        "removing sibling B withdrew alias A's package skills root:\n{after_remove_b}"
    );

    let removed_a = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "a"]);
    assert_success(&removed_a);
    let after_remove_a =
        fs::read_to_string(&active_config).expect("removing alias A deleted user config");
    assert!(
        !after_remove_a.contains(sibling_root_path.as_str()),
        "removing alias A resurrected sibling B's skills root:\n{after_remove_a}"
    );
    assert_eq!(
        after_remove_a.matches(user_root_path.as_str()).count(),
        1,
        "removing alias A lost or duplicated the user-owned skills root:\n{after_remove_a}"
    );
    assert!(
        !after_remove_a.contains(package_root_path.as_str()),
        "removing alias A retained its package-owned skills root:\n{after_remove_a}"
    );
}

#[test]
fn merge_profile_precedence_remove_restores_user_owned_cli_appended_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_root = temp.0.join("user-skills");
    let profile_root = temp.0.join("profile-skills");
    fs::create_dir_all(&user_root).expect("failed to create user skills root");
    fs::create_dir_all(&profile_root).expect("failed to create profile skills root");
    let user_root_path = resolve_test_path(&user_root);
    let profile_root_path = resolve_test_path(&profile_root);
    let user_root_arg = user_root.to_str().expect("test path is not UTF-8");
    let original_config =
        format!("local: user\nskills:\n  customDirectories:\n    - {user_root_path}\n");
    fs::write(&active_config, &original_config).expect("failed to seed user config");
    let source = local_profile_source(
        &temp,
        &format!("local: profile\nskills:\n  customDirectories:\n    - {profile_root_path}\n"),
        &[],
    );

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "profile-precedence-skills",
            "--config-merge",
            "--config-precedence",
            "profile",
            "--extra-skills-dir",
            user_root_arg,
        ],
    );
    assert_success(&installed);
    let merged_config =
        fs::read_to_string(&active_config).expect("merge removed the active config");
    assert!(
        merged_config.contains(profile_root_path.as_str())
            && merged_config.contains(user_root_path.as_str()),
        "profile precedence did not replace the user list before appending the CLI-owned root:\n{merged_config}"
    );
    assert_eq!(
        merged_config.matches(user_root_path.as_str()).count(),
        1,
        "CLI-owned user root was duplicated after profile precedence:\n{merged_config}"
    );

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "profile-precedence-skills"],
    );
    assert_success(&removed);
    assert_eq!(
        fs::read(&active_config).expect("remove deleted the original user config"),
        original_config.as_bytes(),
        "remove failed to preserve the user root that profile precedence overlaid"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "remove left the CLI root's ownership record active"
    );
}

#[test]
fn merge_package_precedence_remove_restores_user_config_when_cli_root_was_preexisting() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_root = temp.0.join("user-skills");
    let other_user_root = temp.0.join("other-user-skills");
    let package_root = temp.0.join("package-skills");
    for root in [&user_root, &other_user_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let other_user_root_path = resolve_test_path(&other_user_root);
    let package_root_path = resolve_test_path(&package_root);
    let user_root_arg = user_root.to_str().expect("skills path is not UTF-8");
    let original_config = format!(
        "local: user\nkeep: true\nskills:\n  customDirectories:\n    - {user_root_path}\n    - {other_user_root_path}\n"
    );
    fs::write(&active_config, &original_config).expect("failed to seed user config");
    let source = local_profile_source(
        &temp,
        &format!("local: profile\nskills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "package-precedence-root-remove",
            "--config-merge",
            "--config-precedence",
            "profile",
            "--extra-skills-dir",
            user_root_arg,
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed active user config");
    assert!(
        after_install.contains("local: profile"),
        "package precedence did not apply the package config:\n{after_install}"
    );
    assert_eq!(
        after_install.matches(user_root_path.as_str()).count(),
        1,
        "install lost or duplicated the pre-existing CLI-requested root:\n{after_install}"
    );
    assert_eq!(
        after_install.matches(package_root_path.as_str()).count(),
        1,
        "install did not register the package-declared root:\n{after_install}"
    );
    assert!(
        !after_install.contains(other_user_root_path.as_str()),
        "install unexpectedly retained the non-requested prior root:\n{after_install}"
    );

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "package-precedence-root-remove"],
    );
    assert_success(&removed);
    assert_eq!(
        fs::read(&active_config).expect("remove deleted the original user config"),
        original_config.as_bytes(),
        "remove failed to restore prior user entries when the CLI root was already registered"
    );
}

#[test]
fn sibling_owned_skills_root_does_not_block_precedence_remove_restoration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_root = temp.0.join("user-skills");
    let other_user_root = temp.0.join("other-user-skills");
    let sibling_root = temp.0.join("sibling-skills");
    let package_root = temp.0.join("package-skills");
    for root in [&user_root, &other_user_root, &sibling_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let other_user_root_path = resolve_test_path(&other_user_root);
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    let original_config = format!(
        "local: user\nkeep: true\nskills:\n  customDirectories:\n    - {user_root_path}\n    - {other_user_root_path}\n"
    );
    fs::write(&active_config, &original_config).expect("failed to seed user config");
    let sibling_source = local_named_profile_source(
        &temp,
        "precedence-sibling-source",
        "digital-product-studio-plus",
        "sibling: true\n",
        &[],
    );
    let package_source = local_profile_source(
        &temp,
        &format!("local: package\nskills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );
    let sibling_source_arg = sibling_source
        .to_str()
        .expect("sibling source path is not UTF-8");

    let sibling_installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            sibling_source_arg,
            "--install-id",
            "precedence-sibling",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&sibling_installed);
    let package_installed = install_from_source(
        &temp,
        &agent_dir,
        &package_source,
        &[
            "--install-id",
            "precedence-package",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&package_installed);
    let after_package_install =
        fs::read_to_string(&active_config).expect("package install removed active config");
    assert!(
        after_package_install.contains(sibling_root_path.as_str()),
        "package-precedence install did not carry forward the sibling-owned root:\n{after_package_install}"
    );

    let package_removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "precedence-package"]);
    assert_success(&package_removed);
    let after_package_remove =
        fs::read_to_string(&active_config).expect("package removal deleted active config");
    assert!(
        after_package_remove.contains("local: user") && after_package_remove.contains("keep: true"),
        "package removal failed to restore prior user config entries:\n{after_package_remove}"
    );
    assert_eq!(
        after_package_remove
            .matches(user_root_path.as_str())
            .count(),
        1,
        "package removal lost or duplicated the prior user-owned skills root:\n{after_package_remove}"
    );
    assert_eq!(
        after_package_remove
            .matches(other_user_root_path.as_str())
            .count(),
        1,
        "package removal lost or duplicated the other prior user-owned skills root:\n{after_package_remove}"
    );
    assert_eq!(
        after_package_remove
            .matches(sibling_root_path.as_str())
            .count(),
        1,
        "package removal lost or duplicated the sibling-owned skills root:\n{after_package_remove}"
    );
    assert!(
        !after_package_remove.contains(package_root_path.as_str()),
        "package removal retained its package-owned skills root:\n{after_package_remove}"
    );
}

#[test]
fn package_precedence_remove_preserves_user_duplicate_of_sibling_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_root = temp.0.join("user-skills");
    let sibling_root = temp.0.join("sibling-skills");
    let package_root = temp.0.join("package-skills");
    for root in [&user_root, &sibling_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    fs::write(
        &active_config,
        format!("local: user\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed user config");

    let sibling_source = local_named_profile_source(
        &temp,
        "precedence-duplicate-sibling-source",
        "digital-product-studio-plus",
        "sibling: true\n",
        &[],
    );
    let sibling_source_arg = sibling_source
        .to_str()
        .expect("sibling source path is not UTF-8");
    let sibling_installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            sibling_source_arg,
            "--install-id",
            "precedence-duplicate-sibling",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&sibling_installed);

    let user_edited_config = format!(
        "local: user-edited\nkeep: true\nskills:\n  customDirectories:\n    - {sibling_root_path}\n    - {sibling_root_path}\n    - {user_root_path}\n"
    );
    fs::write(&active_config, &user_edited_config).expect("failed to add user root registrations");
    assert_eq!(
        user_edited_config
            .matches(sibling_root_path.as_str())
            .count(),
        2,
        "test setup did not include both sibling-owned and user-owned occurrences"
    );

    let package_source = local_profile_source(
        &temp,
        &format!("local: package\nskills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );
    let package_installed = install_from_source(
        &temp,
        &agent_dir,
        &package_source,
        &[
            "--install-id",
            "precedence-duplicate-package",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&package_installed);
    let after_package_install =
        fs::read_to_string(&active_config).expect("package install removed active config");
    assert!(
        after_package_install.contains("local: package"),
        "install did not apply package precedence:\n{after_package_install}"
    );
    assert_eq!(
        after_package_install
            .matches(package_root_path.as_str())
            .count(),
        1,
        "package-precedence install did not register its package root:\n{after_package_install}"
    );

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "precedence-duplicate-package"],
    );
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("package removal deleted active config");
    assert!(
        after_remove.contains("local: user-edited") && after_remove.contains("keep: true"),
        "package removal did not restore the prior user config:\n{after_remove}"
    );
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "package removal lost or duplicated the unrelated user root:\n{after_remove}"
    );
    assert_eq!(
        after_remove.matches(sibling_root_path.as_str()).count(),
        2,
        "package removal lost or duplicated the sibling-owned and user-owned registrations:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_path.as_str()),
        "package removal retained its package-owned root:\n{after_remove}"
    );
}

#[test]
fn remove_withdraws_duplicate_package_owned_skills_roots_after_user_edit() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let original_config = "keep: user\n";
    fs::write(&active_config, original_config).expect("failed to seed user config");
    let package_root = temp.0.join("duplicate-package-skills");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    let package_root_path = resolve_test_path(&package_root);
    let user_root = temp.0.join("user-added-skills");
    fs::create_dir_all(&user_root).expect("failed to create user skills root");
    let user_root_path = resolve_test_path(&user_root);
    let source = local_profile_source(
        &temp,
        &format!(
            "skills:\n  customDirectories:\n    - {package_root_path}\n    - {package_root_path}\n"
        ),
        &[],
    );

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "duplicate-package-skills",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed active user config");
    assert_eq!(
        after_install.matches(package_root_path.as_str()).count(),
        2,
        "install did not register both package-declared occurrences:\n{after_install}"
    );
    let edited_config = format!(
        "keep: user\nskills:\n  customDirectories:\n    - {package_root_path}\n    - {package_root_path}\n    - {user_root_path}\n"
    );
    fs::write(&active_config, edited_config).expect("failed to add a user skills registration");

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "duplicate-package-skills"],
    );
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the original user config");
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the user-added skills root:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_path.as_str()),
        "remove left an unowned package-root registration after withdrawing duplicate occurrences:\n{after_remove}"
    );
}

#[test]
fn preexisting_cli_extra_skills_root_survives_remove_after_live_list_edit() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let preexisting_root = temp.0.join("preexisting-user-skills");
    let live_root = temp.0.join("later-user-skills");
    fs::create_dir_all(&preexisting_root).expect("failed to create pre-existing user root");
    fs::create_dir_all(&live_root).expect("failed to create later user root");
    let preexisting_root_path = resolve_test_path(&preexisting_root);
    let live_root_path = resolve_test_path(&live_root);
    let preexisting_root_arg = preexisting_root.to_str().expect("test path is not UTF-8");
    let original_config =
        format!("keep: true\nskills:\n  customDirectories:\n    - {preexisting_root_path}\n");
    fs::write(&active_config, &original_config).expect("failed to seed user config");
    let source = local_profile_source(&temp, "package: candidate\n", &[]);

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "preexisting-cli-skills-root",
            "--extra-skills-dir",
            preexisting_root_arg,
        ],
    );
    assert_success(&installed);
    assert!(
        agent_dir.join("config.yml.new").is_file(),
        "default candidate install did not publish the package config"
    );
    let after_install =
        fs::read_to_string(&active_config).expect("install removed active user config");
    assert_eq!(
        after_install
            .matches(preexisting_root_path.as_str())
            .count(),
        1,
        "install duplicated the pre-existing CLI-requested root:\n{after_install}"
    );

    let live_config = format!(
        "keep: edited\nskills:\n  customDirectories:\n    - {preexisting_root_path}\n    - {live_root_path}\n"
    );
    fs::write(&active_config, live_config).expect("failed to edit the live skills list");
    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "preexisting-cli-skills-root"],
    );
    assert_success(&removed);
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "remove retained the package config candidate"
    );
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the edited user config");
    for (path, description) in [
        (
            preexisting_root_path.as_str(),
            "pre-existing CLI-requested user root",
        ),
        (live_root_path.as_str(), "later user-added root"),
    ] {
        assert_eq!(
            after_remove.matches(path).count(),
            1,
            "remove lost or duplicated {description} ({path}):\n{after_remove}"
        );
    }
}

#[test]
fn config_replace_remove_preserves_preexisting_skills_root_after_edit() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let preexisting_root = temp.0.join("preexisting-user-skills");
    fs::create_dir_all(&preexisting_root).expect("failed to create pre-existing skills root");
    let preexisting_root_path = resolve_test_path(&preexisting_root);
    let preexisting_root_arg = preexisting_root.to_str().expect("skills path is not UTF-8");
    let original_config = format!(
        "user_setting: before\nskills:\n  customDirectories:\n    - {preexisting_root_path}\n"
    );
    fs::write(&active_config, original_config).expect("failed to seed active config");

    let source = local_profile_source(&temp, "replacement: true\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "replace-preexisting-skills-root",
            "--config-replace",
            "--extra-skills-dir",
            preexisting_root_arg,
        ],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("replace install removed active config");
    assert!(
        !after_install.contains("user_setting: before"),
        "replace mode retained the pre-replacement config:\n{after_install}"
    );
    assert_eq!(
        after_install
            .matches(preexisting_root_path.as_str())
            .count(),
        1,
        "replace install dropped or duplicated the pre-existing CLI-requested root:\n{after_install}"
    );

    let edited_config = format!(
        "user_setting: edited\nskills:\n  customDirectories:\n    - {preexisting_root_path}\n"
    );
    fs::write(&active_config, edited_config).expect("failed to edit active config");
    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "replace-preexisting-skills-root"],
    );
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the edited user config");
    assert_eq!(
        after_remove.matches(preexisting_root_path.as_str()).count(),
        1,
        "remove deleted or duplicated the root that predated replacement:\n{after_remove}"
    );
    assert!(
        after_remove.contains("user_setting: edited"),
        "remove discarded the later user config edit:\n{after_remove}"
    );
}

#[test]
fn remove_preserves_shared_skills_root_owned_by_sibling_install() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let shared_root = temp.0.join("shared-sibling-skills");
    fs::create_dir_all(&shared_root).expect("failed to create shared skills root");
    let shared_root_path = resolve_test_path(&shared_root);
    let shared_root_arg = shared_root.to_str().expect("skills path is not UTF-8");

    let source_a = local_named_profile_source(
        &temp,
        "shared-root-source-a",
        PROFILE,
        "owner_a: true\n",
        &[("owner-a.txt", b"owner A")],
    );
    let source_b = local_named_profile_source(
        &temp,
        "shared-root-source-b",
        "digital-product-studio-plus",
        &format!("owner_b: true\nskills:\n  customDirectories:\n    - {shared_root_path}\n"),
        &[("owner-b.txt", b"owner B")],
    );
    let source_a_arg = source_a.to_str().expect("source A path is not UTF-8");
    let source_b_arg = source_b.to_str().expect("source B path is not UTF-8");

    let installed_b = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            source_b_arg,
            "--install-id",
            "shared-root-owner-b",
            "--config-merge",
        ],
    );
    assert_success(&installed_b);
    let after_package_b =
        fs::read_to_string(&active_config).expect("install B removed the active config");
    assert!(
        after_package_b.contains(shared_root_path.as_str())
            && after_package_b.contains("owner_b: true"),
        "install B did not register its package-declared skills root:\n{after_package_b}"
    );
    // Let install A establish a distinct CLI-owned occurrence while B's manifest
    // continues to record the package-declared root.
    fs::write(&active_config, "owner_b: true\n")
        .expect("failed to remove B's live package root before A's install");
    let installed_a = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_a_arg,
            "--install-id",
            "shared-root-owner-a",
            "--config-merge",
            "--extra-skills-dir",
            shared_root_arg,
        ],
    );
    assert_success(&installed_a);
    let manifests_dir = manifest_path(&temp, &agent_dir)
        .parent()
        .expect("agent state directory has no parent")
        .join("manifests");
    let install_id = "shared-root-owner-a";
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifests_dir.join(format!("{install_id}.json")))
            .expect("sibling ownership manifest is missing"),
    )
    .expect("sibling ownership manifest is invalid JSON");
    assert!(
        ownership["config_skill_dirs"]
            .as_array()
            .is_some_and(|roots| roots
                .iter()
                .any(|root| root.as_str() == Some(shared_root_path.as_str()))),
        "install {install_id} did not record ownership of the shared skills root:\n{ownership}"
    );

    let after_a = fs::read_to_string(&active_config).expect("install A removed the active config");
    assert!(
        after_a.contains(shared_root_path.as_str()) && after_a.contains("owner_a: true"),
        "install A did not register its CLI-owned skills root:\n{after_a}"
    );

    let removed_b =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "shared-root-owner-b"]);
    assert_success(&removed_b);
    let after_remove_b =
        fs::read_to_string(&active_config).expect("removing owner B deleted active config");
    assert_eq!(
        after_remove_b.matches(shared_root_path.as_str()).count(),
        1,
        "removing package owner B withdrew or duplicated the root still owned by install A:\n{after_remove_b}"
    );
}

#[test]
fn preexisting_extra_skills_roots_survive_merge_and_replace_update_remove() {
    let modes: [(&str, &[&str]); 2] = [
        ("merge", &["--config-merge"]),
        ("replace", &["--config-replace"]),
    ];

    for (mode, mode_args) in modes {
        let temp = TestDir::new();
        let agent_dir = temp.0.join("agent");
        fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
        let active_config = agent_dir.join("config.yml");

        let requested_root = temp.0.join("preexisting-requested-skills");
        let package_root = temp.0.join("package-skills");
        for root in [&requested_root, &package_root] {
            fs::create_dir_all(root).expect("failed to create skills root");
        }
        let requested_root_path = resolve_test_path(&requested_root);
        let package_root_path = resolve_test_path(&package_root);
        let requested_root_arg = requested_root.to_str().expect("skills path is not UTF-8");
        let original_config = format!(
            "local: pre-install\nskills:\n  customDirectories:\n    - {requested_root_path}\n"
        );
        fs::write(&active_config, &original_config).expect("failed to seed user config");
        let source = local_profile_source(
            &temp,
            &format!("package: true\nskills:\n  customDirectories:\n    - {package_root_path}\n"),
            &[],
        );
        let install_id = format!("preexisting-extra-root-{mode}");

        let mut install_args = vec!["--install-id", install_id.as_str()];
        install_args.extend_from_slice(mode_args);
        install_args.extend(["--extra-skills-dir", requested_root_arg]);
        let installed = install_from_source(&temp, &agent_dir, &source, &install_args);
        assert_success(&installed);

        let updated = run_cli_without_agent_dir(
            &temp,
            &["update", "--install-id", install_id.as_str(), mode_args[0]],
        );
        assert_success(&updated);
        let after_update =
            fs::read_to_string(&active_config).expect("update removed the active config");
        assert_eq!(
            after_update.matches(requested_root_path.as_str()).count(),
            1,
            "{mode} update lost or duplicated the pre-install requested root:\n{after_update}"
        );
        assert_eq!(
            after_update.matches(package_root_path.as_str()).count(),
            1,
            "{mode} update lost or duplicated the package root:\n{after_update}"
        );

        let removed =
            run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id.as_str()]);
        assert_success(&removed);
        let after_remove =
            fs::read_to_string(&active_config).expect("remove deleted the active config");
        assert_eq!(
            after_remove.matches(requested_root_path.as_str()).count(),
            1,
            "{mode} remove lost or duplicated the root that predated install:\n{after_remove}"
        );
        assert!(
            !after_remove.contains(package_root_path.as_str()),
            "{mode} remove retained its package-owned root:\n{after_remove}"
        );
        assert!(
            after_remove.contains("local: pre-install"),
            "{mode} remove lost the original user config:\n{after_remove}"
        );
    }
}

#[test]
fn removing_install_does_not_restore_deleted_duplicate_sibling_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: initial-user\n").expect("failed to seed user config");

    let sibling_root = temp.0.join("sibling-owned-skills");
    let package_root = temp.0.join("selected-package-skills");
    fs::create_dir_all(&sibling_root).expect("failed to create sibling skills root");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");

    let sibling_install_id = "deleted-sibling-root-owner";
    let sibling_source = local_named_profile_source(
        &temp,
        "deleted-sibling-root-source",
        "digital-product-studio-plus",
        "sibling: true\n",
        &[],
    );
    let sibling_source_arg = sibling_source
        .to_str()
        .expect("sibling source path is not UTF-8");
    let sibling_installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            sibling_source_arg,
            "--install-id",
            sibling_install_id,
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&sibling_installed);

    let sibling_manifest = manifest_path(&temp, &agent_dir);
    let sibling_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(&sibling_manifest).expect("sibling ownership manifest is missing"),
    )
    .expect("sibling ownership manifest is invalid JSON");
    assert!(
        sibling_ownership["config_skill_dirs"]
            .as_array()
            .is_some_and(|roots| roots
                .iter()
                .any(|root| root.as_str() == Some(sibling_root_path.as_str()))),
        "sibling install did not own its registered root:\n{sibling_ownership}"
    );

    let after_sibling =
        fs::read_to_string(&active_config).expect("sibling install removed active config");
    let duplicate_sibling_config = format!("{after_sibling}    - {sibling_root_path}\n");
    fs::write(&active_config, &duplicate_sibling_config)
        .expect("failed to add a duplicate sibling-root registration");
    assert_eq!(
        duplicate_sibling_config
            .matches(sibling_root_path.as_str())
            .count(),
        2,
        "test setup did not contain both sibling-root occurrences"
    );

    let selected_source = local_profile_source(
        &temp,
        &format!(
            "local: selected-package\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
        &[],
    );
    let selected_installed = install_from_source(
        &temp,
        &agent_dir,
        &selected_source,
        &[
            "--install-id",
            "selected-root-removal",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&selected_installed);
    let after_selected =
        fs::read_to_string(&active_config).expect("selected install removed active config");
    assert_eq!(
        after_selected.matches(sibling_root_path.as_str()).count(),
        2,
        "selected install did not preserve both sibling-root occurrences:\n{after_selected}"
    );

    let user_edit =
        format!("local: user-edited\nskills:\n  customDirectories:\n    - {package_root_path}\n");
    fs::write(&active_config, &user_edit).expect("failed to delete sibling-root occurrences");
    assert!(
        !fs::read_to_string(&active_config)
            .expect("active config disappeared after user edit")
            .contains(sibling_root_path.as_str()),
        "test setup did not delete every sibling-root occurrence"
    );

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "selected-root-removal"]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the edited user config");
    assert!(
        after_remove.contains("local: user-edited"),
        "remove discarded the user's unrelated config edit:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(sibling_root_path.as_str()),
        "remove resurrected the sibling-owned root after every live occurrence was deleted:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_path.as_str()),
        "remove retained the selected install's package-owned root:\n{after_remove}"
    );
}
#[test]
fn sibling_remove_preserves_deleted_and_reordered_user_skills_entries() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_first = temp.0.join("user-first-skills");
    let user_deleted = temp.0.join("user-deleted-skills");
    let user_last = temp.0.join("user-last-skills");
    let sibling_root = temp.0.join("sibling-owned-skills");
    let package_root = temp.0.join("selected-package-skills");
    for root in [
        &user_first,
        &user_deleted,
        &user_last,
        &sibling_root,
        &package_root,
    ] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_first_path = resolve_test_path(&user_first);
    let user_deleted_path = resolve_test_path(&user_deleted);
    let user_last_path = resolve_test_path(&user_last);
    let sibling_root_path = resolve_test_path(&sibling_root);
    let package_root_path = resolve_test_path(&package_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    fs::write(
        &active_config,
        format!(
            "local: initial-user\nskills:\n  customDirectories:\n    - {user_first_path}\n    - {user_deleted_path}\n    - {user_last_path}\n"
        ),
    )
    .expect("failed to seed user config");

    let sibling_source = local_named_profile_source(
        &temp,
        "sibling-root-preservation-source",
        "digital-product-studio-plus",
        "sibling: true\n",
        &[],
    );
    let sibling_source_arg = sibling_source
        .to_str()
        .expect("sibling source path is not UTF-8");
    let sibling_installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            sibling_source_arg,
            "--install-id",
            "sibling-root-preservation",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&sibling_installed);

    let selected_source = local_profile_source(
        &temp,
        &format!(
            "local: selected-package\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
        &[],
    );
    let selected_installed = install_from_source(
        &temp,
        &agent_dir,
        &selected_source,
        &[
            "--install-id",
            "selected-root-preservation",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&selected_installed);

    let user_edit = format!(
        "local: user-edited\nskills:\n  customDirectories:\n    - {user_last_path}\n    - {sibling_root_path}\n    - {user_first_path}\n"
    );
    fs::write(&active_config, &user_edit).expect("failed to reorder live skills roots");

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "selected-root-preservation"],
    );
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the edited user config");
    let expected_live_sequence = format!(
        "customDirectories:\n    - {user_last_path}\n    - {sibling_root_path}\n    - {user_first_path}"
    );
    assert!(
        after_remove.contains(&expected_live_sequence),
        "remove restored the prior sequence or changed the user's live ordering:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(user_deleted_path.as_str()),
        "remove resurrected a deleted prior user root:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_path.as_str()),
        "remove retained the selected install's package-owned root:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: user-edited"),
        "remove discarded the user's unrelated config edit:\n{after_remove}"
    );
}

#[test]
fn precedence_remove_preserves_reordered_sibling_owned_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("user-skills");
    let sibling_root = temp.0.join("sibling-owned-skills");
    for root in [&user_root, &sibling_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let sibling_root_path = resolve_test_path(&sibling_root);
    let sibling_root_arg = sibling_root.to_str().expect("skills path is not UTF-8");
    fs::write(
        &active_config,
        format!("local: user\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed user config");

    let selected_source = local_profile_source(
        &temp,
        &format!(
            "local: selected\nskills:\n  customDirectories:\n    - {user_root_path}\n    - {sibling_root_path}\n"
        ),
        &[],
    );
    let selected_installed = install_from_source(
        &temp,
        &agent_dir,
        &selected_source,
        &[
            "--install-id",
            "reordered-selected-install",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&selected_installed);
    let installed_sequence =
        format!("customDirectories:\n    - {user_root_path}\n    - {sibling_root_path}");
    let after_selected_install =
        fs::read_to_string(&active_config).expect("selected install removed active config");
    assert!(
        after_selected_install.contains(&installed_sequence),
        "selected install did not establish the [user, sibling] baseline:\n{after_selected_install}"
    );

    // Let a distinct install acquire sibling ownership after the selected
    // install recorded its [user, sibling] config baseline.
    let user_config_without_sibling =
        format!("local: user-edited\nskills:\n  customDirectories:\n    - {user_root_path}\n");
    fs::write(&active_config, user_config_without_sibling)
        .expect("failed to remove sibling root before its owner registered it");
    let sibling_source = local_named_profile_source(
        &temp,
        "reordered-sibling-source",
        "digital-product-studio-plus",
        "sibling: true\n",
        &[],
    );
    let sibling_source_arg = sibling_source
        .to_str()
        .expect("sibling source path is not UTF-8");
    let sibling_installed = run_cli(
        &temp,
        &agent_dir,
        &[
            "install",
            "--profile",
            "digital-product-studio-plus",
            "--source",
            sibling_source_arg,
            "--install-id",
            "reordered-sibling-owner",
            "--config-merge",
            "--extra-skills-dir",
            sibling_root_arg,
        ],
    );
    assert_success(&sibling_installed);
    let after_sibling_install =
        fs::read_to_string(&active_config).expect("sibling install removed active config");
    assert!(
        after_sibling_install.contains(&installed_sequence),
        "sibling install did not restore the [user, sibling] baseline:\n{after_sibling_install}"
    );
    let sibling_manifest = manifest_path(&temp, &agent_dir)
        .parent()
        .expect("agent state directory has no parent")
        .join("manifests")
        .join("reordered-sibling-owner.json");
    let sibling_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(&sibling_manifest).expect("sibling ownership manifest is missing"),
    )
    .expect("sibling ownership manifest is invalid JSON");
    assert!(
        sibling_ownership["config_skill_dirs"]
            .as_array()
            .is_some_and(|roots| roots
                .iter()
                .any(|root| root.as_str() == Some(sibling_root_path.as_str()))),
        "sibling install did not own its registered root:\n{sibling_ownership}"
    );

    let user_edit = format!(
        "local: user-edited\nskills:\n  customDirectories:\n    - {sibling_root_path}\n    - {user_root_path}\n"
    );
    fs::write(&active_config, &user_edit).expect("failed to reorder live skills roots");

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "reordered-selected-install"],
    );
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the edited user config");
    let expected_live_sequence =
        format!("customDirectories:\n    - {sibling_root_path}\n    - {user_root_path}");
    assert!(
        after_remove.contains(&expected_live_sequence),
        "remove restored the [user, sibling] baseline instead of preserving the live [sibling, user] order:\n{after_remove}"
    );
    assert_eq!(
        after_remove.matches(sibling_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the sibling-owned root:\n{after_remove}"
    );
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the prior user root:\n{after_remove}"
    );
}

#[test]
fn remove_withdraws_tagged_alias_skills_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: keep\n").expect("failed to seed active config");

    let extra_root = temp.0.join("tagged-alias-owned-skills");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("skills path is not UTF-8");
    let source = local_profile_source(&temp, "package: true\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "tagged-alias-root-withdrawal",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);

    let edited_config = format!(
        "owned_root: &owned_root {extra_root_path}\nskills:\n  customDirectories:\n    - !owned *owned_root\nlocal: keep\n"
    );
    fs::write(&active_config, &edited_config).expect("failed to encode tagged alias root entry");

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "tagged-alias-root-withdrawal"],
    );
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the edited user config");
    assert!(
        after_remove.contains(&format!("owned_root: &owned_root {extra_root_path}")),
        "remove changed the string anchor instead of withdrawing its concrete entry:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: keep"),
        "remove discarded unrelated config:\n{after_remove}"
    );
    let custom_directories_remainder = after_remove
        .split_once("customDirectories:")
        .map(|(_, remainder)| remainder)
        .unwrap_or("");
    assert!(
        !custom_directories_remainder.contains(extra_root_path.as_str()),
        "tagged alias root remained in customDirectories after removal:\n{after_remove}"
    );
}

#[test]
fn extra_skills_root_addition_normalizes_null_skills_mappings() {
    let shapes = [
        ("null-skills", "skills: null\nlocal: keep\n"),
        (
            "null-custom-directories",
            "skills:\n  customDirectories: null\nlocal: keep\n",
        ),
    ];

    for (install_id, initial_config) in shapes {
        let temp = TestDir::new();
        let agent_dir = temp.0.join("agent");
        fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
        let active_config = agent_dir.join("config.yml");
        fs::write(&active_config, initial_config).expect("failed to seed active config");
        let extra_root = temp.0.join("extra-skills");
        fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
        let extra_root_path = resolve_test_path(&extra_root);
        let extra_root_arg = extra_root.to_str().expect("skills path is not UTF-8");
        let source = local_profile_source(&temp, "package: true\n", &[]);

        let installed = install_from_source(
            &temp,
            &agent_dir,
            &source,
            &[
                "--install-id",
                install_id,
                "--extra-skills-dir",
                extra_root_arg,
            ],
        );
        assert_success(&installed);
        let active = fs::read_to_string(&active_config).expect("install removed the active config");
        assert!(
            active.lines().any(|line| line == "local: keep"),
            "{install_id} dropped unrelated top-level config during null normalization:\n{active}"
        );
        assert_eq!(
            active.matches(extra_root_path.as_str()).count(),
            1,
            "{install_id} did not register the requested root exactly once:\n{active}"
        );
        assert!(
            active.contains("skills:") && active.contains("customDirectories:"),
            "{install_id} did not materialize the required skills mappings:\n{active}"
        );
        assert!(
            active.contains(&format!("    - {extra_root_path}")),
            "{install_id} did not materialize customDirectories as a sequence:\n{active}"
        );
    }
}

#[test]
fn remove_handles_owned_root_exposed_through_yaml_merge_key() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: keep\n").expect("failed to seed active config");

    let extra_root = temp.0.join("merge-key-owned-skills");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("skills path is not UTF-8");
    let install_id = "merge-key-owned-root";
    let source = local_profile_source(&temp, "package: true\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);

    let merged_config = format!(
        "shared_skills: &shared_skills\n  customDirectories:\n    - {extra_root_path}\nskills:\n  <<: *shared_skills\nlocal: keep\n"
    );
    fs::write(&active_config, &merged_config)
        .expect("failed to expose owned root through merge key");
    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    if removed.status.success() {
        let after_remove =
            fs::read_to_string(&active_config).expect("successful remove deleted active config");
        assert!(
            after_remove.contains("local: keep"),
            "successful remove discarded unrelated config:\n{after_remove}"
        );
        assert!(
            !after_remove.contains(extra_root_path.as_str()),
            "successful remove retained the owned root exposed through a YAML merge key:\n{after_remove}"
        );
    } else {
        assert_eq!(
            fs::read(&active_config).expect("refused remove deleted active config"),
            merged_config.as_bytes(),
            "refused remove changed the active config bytes"
        );
        let diagnostic = output_text(&removed);
        let lower_diagnostic = diagnostic.to_ascii_lowercase();
        assert!(
            diagnostic.contains(extra_root_path.as_str())
                || lower_diagnostic.contains("merge")
                || lower_diagnostic.contains("customdirectories"),
            "remove failed without identifying the merge-key ownership problem:\n{diagnostic}"
        );
        let ownership_path = manifest_path(&temp, &agent_dir);
        let ownership: serde_json::Value = serde_json::from_slice(
            &fs::read(&ownership_path).expect("failed remove discarded the ownership manifest"),
        )
        .expect("ownership manifest is invalid JSON after refused remove");
        assert!(
            ownership["config_skill_dirs"]
                .as_array()
                .is_some_and(|roots| roots
                    .iter()
                    .any(|root| root.as_str() == Some(extra_root_path.as_str()))),
            "failed remove dropped ownership of the merge-key-exposed root:\n{ownership}"
        );
    }
}
#[test]
fn remove_withdraws_concrete_tagged_and_aliased_skills_roots() {
    for (install_id, representation) in [
        ("tagged-root-withdrawal", "tagged"),
        ("aliased-root-withdrawal", "aliased"),
    ] {
        let temp = TestDir::new();
        let agent_dir = temp.0.join("agent");
        fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
        let active_config = agent_dir.join("config.yml");
        fs::write(&active_config, "local: keep\n").expect("failed to seed active config");

        let extra_root = temp.0.join("concrete-owned-skills");
        fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
        let extra_root_path = resolve_test_path(&extra_root);
        let extra_root_arg = extra_root.to_str().expect("skills path is not UTF-8");
        let source = local_profile_source(&temp, "package: true\n", &[]);
        let installed = install_from_source(
            &temp,
            &agent_dir,
            &source,
            &[
                "--install-id",
                install_id,
                "--extra-skills-dir",
                extra_root_arg,
            ],
        );
        assert_success(&installed);

        let (edited_config, registered_entry) = if representation == "tagged" {
            (
                format!(
                    "skills:\n  customDirectories:\n    - !owned {extra_root_path}\nlocal: keep\n"
                ),
                format!("- !owned {extra_root_path}"),
            )
        } else {
            (
                format!(
                    "owned_root: &owned_root {extra_root_path}\nskills:\n  customDirectories:\n    - *owned_root\nlocal: keep\n"
                ),
                "- *owned_root".to_string(),
            )
        };
        fs::write(&active_config, edited_config).expect("failed to encode owned root entry");

        let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
        assert_success(&removed);
        let after_remove =
            fs::read_to_string(&active_config).expect("remove deleted the edited user config");
        assert!(
            after_remove.contains("local: keep"),
            "{representation} root removal discarded unrelated config:\n{after_remove}"
        );
        assert!(
            !after_remove
                .lines()
                .any(|line| line.trim() == registered_entry),
            "{representation} owned root registration survived removal:\n{after_remove}"
        );
        let custom_directories_remainder = after_remove
            .split_once("customDirectories:")
            .map(|(_, remainder)| remainder)
            .unwrap_or("");
        assert!(
            !custom_directories_remainder.contains(extra_root_path.as_str()),
            "{representation} owned root remained in customDirectories after removal:\n{after_remove}"
        );
        if representation == "aliased" {
            assert!(
                after_remove.contains(&format!("owned_root: &owned_root {extra_root_path}")),
                "removal changed the alias anchor instead of withdrawing its concrete sequence entry:\n{after_remove}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn extra_skills_dir_rejects_resolved_non_utf8_path_without_persisting_it_lossily() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let original_config = b"local: unchanged\n";
    fs::write(&active_config, original_config).expect("failed to seed active config");
    let non_utf8_root = temp.0.join(OsString::from_vec(b"non-utf8-\xFF".to_vec()));
    fs::create_dir_all(&non_utf8_root).expect("failed to create non-UTF-8 skills root");
    let source = local_profile_source(
        &temp,
        "package: true\n",
        &[("agents/managed.md", b"package-owned file\n")],
    );

    let mut command = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")));
    command
        .args(["install", "--profile", PROFILE, "--source"])
        .arg(&source)
        .arg("--agent-dir")
        .arg(&agent_dir)
        .arg("--extra-skills-dir")
        .arg(&non_utf8_root);
    let output = command.output().expect("failed to execute omp-profile");
    assert!(
        !output.status.success(),
        "install accepted a resolved non-UTF-8 --extra-skills-dir path"
    );
    assert_eq!(
        fs::read(&active_config).expect("active config disappeared"),
        original_config,
        "rejected non-UTF-8 path changed the active config"
    );
    assert!(
        !agent_dir.join("agents/managed.md").exists(),
        "rejected non-UTF-8 path partially installed profile files"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "rejected non-UTF-8 path published a package config candidate"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "rejected non-UTF-8 path persisted an install manifest"
    );
}

#[test]
fn candidate_reinstall_after_package_skills_merge_removes_owned_roots_and_restores_user_config() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let original_config = "local: user\nkeep: true\n";
    fs::write(&active_config, original_config).expect("failed to seed user config");
    let package_root = temp.0.join("package-skills");
    let extra_root = temp.0.join("candidate-extra-skills");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    fs::create_dir_all(&extra_root).expect("failed to create candidate extra skills root");
    let package_root_path = resolve_test_path(&package_root);
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let source = local_profile_source(
        &temp,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );

    let merged = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "package-skills-candidate-reinstall",
            "--config-merge",
        ],
    );
    assert_success(&merged);
    let after_merge = fs::read_to_string(&active_config).expect("merge removed active config");
    assert!(
        after_merge.contains(package_root_path.as_str()),
        "merge did not register the package skills root:\n{after_merge}"
    );

    let candidate = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "package-skills-candidate-reinstall",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&candidate);
    let after_candidate =
        fs::read_to_string(&active_config).expect("candidate reinstall removed active config");
    for (path, description) in [
        (package_root_path.as_str(), "package skills root"),
        (extra_root_path.as_str(), "candidate CLI skills root"),
    ] {
        assert_eq!(
            after_candidate.matches(path).count(),
            1,
            "candidate reinstall lost or duplicated {description} ({path}):\n{after_candidate}"
        );
    }

    let removed = run_cli_without_agent_dir(
        &temp,
        &[
            "remove",
            "--install-id",
            "package-skills-candidate-reinstall",
        ],
    );
    assert_success(&removed);
    assert_eq!(
        fs::read(&active_config).expect("remove deleted the original user config"),
        original_config.as_bytes(),
        "remove leaked a package- or CLI-owned skills root into the original config"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "remove left the package config candidate behind"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "remove left the reinstalled skills-root ownership record active"
    );
}

#[test]
fn candidate_reinstall_preserves_user_added_skills_root_on_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: user\nkeep: true\n").expect("failed to seed user config");

    let package_root = temp.0.join("package-skills");
    let user_root = temp.0.join("user-added-skills");
    let extra_root = temp.0.join("candidate-extra-skills");
    for root in [&package_root, &user_root, &extra_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let package_root_path = resolve_test_path(&package_root);
    let user_root_path = resolve_test_path(&user_root);
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let source = local_profile_source(
        &temp,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );
    let install_id = "candidate-reinstall-user-skills";

    let merged = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&merged);
    let after_merge = fs::read_to_string(&active_config).expect("merge removed active config");
    assert!(
        after_merge.contains(package_root_path.as_str()),
        "merge did not register the package skills root:\n{after_merge}"
    );

    fs::write(
        &active_config,
        format!(
            "local: user\nkeep: true\nskills:\n  customDirectories:\n    - {package_root_path}\n    - {user_root_path}\n"
        ),
    )
    .expect("failed to simulate user skills config edit");

    let candidate = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&candidate);
    let after_candidate =
        fs::read_to_string(&active_config).expect("candidate reinstall removed active config");
    for (path, description) in [
        (package_root_path.as_str(), "package skills root"),
        (user_root_path.as_str(), "user-added skills root"),
        (extra_root_path.as_str(), "candidate CLI skills root"),
    ] {
        assert_eq!(
            after_candidate.matches(path).count(),
            1,
            "candidate reinstall lost or duplicated {description} ({path}):\n{after_candidate}"
        );
    }

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user's active config");
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove deleted or duplicated the user-added skills root:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: user")
            && after_remove.contains("keep: true")
            && !after_remove.contains(package_root_path.as_str())
            && !after_remove.contains(extra_root_path.as_str()),
        "remove did not preserve user config while withdrawing installer-owned roots:\n{after_remove}"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "remove left the package config candidate behind"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "remove left the skills-root ownership record active"
    );
}

#[test]
fn candidate_cli_root_duplicate_survives_merge_update_and_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let user_root = temp.0.join("user-skills");
    let package_root = temp.0.join("package-skills");
    let cli_root = temp.0.join("candidate-cli-skills");
    for root in [&user_root, &package_root, &cli_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let package_root_path = resolve_test_path(&package_root);
    let cli_root_path = resolve_test_path(&cli_root);
    let cli_root_arg = cli_root.to_str().expect("CLI skills path is not UTF-8");
    fs::write(
        &active_config,
        format!("keep: user\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed user config");
    let source = local_profile_source(
        &temp,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );
    let install_id = "candidate-cli-duplicate";

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--extra-skills-dir",
            cli_root_arg,
        ],
    );
    assert_success(&installed);
    let after_candidate_install =
        fs::read_to_string(&active_config).expect("candidate install removed active config");
    assert_eq!(
        after_candidate_install
            .matches(cli_root_path.as_str())
            .count(),
        1,
        "candidate install did not register its CLI root once:\n{after_candidate_install}"
    );
    assert!(
        after_candidate_install.contains(user_root_path.as_str()),
        "candidate install dropped the user root:\n{after_candidate_install}"
    );
    assert!(
        fs::read_to_string(agent_dir.join("config.yml.new"))
            .expect("candidate install did not publish package config")
            .contains(package_root_path.as_str()),
        "candidate config omitted the package root"
    );

    fs::write(
        &active_config,
        format!(
            "keep: user\nskills:\n  customDirectories:\n    - {user_root_path}\n    - {cli_root_path}\n    - {cli_root_path}\n"
        ),
    )
    .expect("failed to add a user-owned duplicate CLI root");

    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&updated);
    let after_update =
        fs::read_to_string(&active_config).expect("merge update removed active config");
    assert_eq!(
        after_update.matches(cli_root_path.as_str()).count(),
        2,
        "merge update did not retain exactly one installer-owned and one user-owned CLI root occurrence:\n{after_update}"
    );
    assert!(
        after_update.contains(package_root_path.as_str()),
        "merge update omitted the package-declared root:\n{after_update}"
    );

    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("active ownership manifest is missing after update"),
    )
    .expect("active ownership manifest is invalid JSON");
    let owned_cli_occurrences = ownership["config_skill_dirs"]
        .as_array()
        .expect("active manifest omitted config skills-root ownership")
        .iter()
        .filter(|root| root.as_str() == Some(cli_root_path.as_str()))
        .count();
    assert_eq!(
        owned_cli_occurrences, 1,
        "active manifest did not own exactly one CLI-root occurrence:\n{ownership}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove = fs::read_to_string(&active_config).expect("remove deleted the user config");
    assert_eq!(
        after_remove.matches(cli_root_path.as_str()).count(),
        1,
        "remove did not leave exactly the user-owned CLI-root occurrence:\n{after_remove}"
    );
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the user root:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_path.as_str()),
        "remove retained the package-owned root:\n{after_remove}"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "remove left the active ownership manifest"
    );
}
#[test]
fn package_duplicate_declared_root_update_and_remove_preserves_user_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let package_root = temp.0.join("duplicate-package-root");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    let package_root_path = resolve_test_path(&package_root);
    fs::write(
        &active_config,
        format!("local: user\nskills:\n  customDirectories:\n    - {package_root_path}\n"),
    )
    .expect("failed to seed user config with its skills root");
    let source = local_profile_source(
        &temp,
        &format!(
            "skills:\n  customDirectories:\n    - {package_root_path}\n    - {package_root_path}\n"
        ),
        &[],
    );
    let install_id = "duplicate-package-root-update";
    let merge_args = ["--install-id", install_id, "--config-merge"];

    let installed = install_from_source(&temp, &agent_dir, &source, &merge_args);
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    assert_eq!(
        after_install.matches(package_root_path.as_str()).count(),
        1,
        "install changed the user's single package-root occurrence:\n{after_install}"
    );
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("install did not write the ownership manifest"),
    )
    .expect("ownership manifest is invalid JSON");
    let roots_key = "[\"skills\", \"customDirectories\"]";
    assert_eq!(
        ownership["config"]["installed"][roots_key]["value"],
        serde_json::json!([package_root_path.clone(), package_root_path.clone()]),
        "manifest did not record both package-declared root occurrences:\n{ownership}"
    );

    fs::write(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        "skills:\n  customDirectories: []\n",
    )
    .expect("failed to remove the package root declaration");
    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&updated);
    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(package_root_path.as_str()).count(),
        1,
        "update withdrew or duplicated the user's only package-root occurrence:\n{after_update}"
    );
    assert!(
        after_update.contains("local: user"),
        "update discarded unrelated user config:\n{after_update}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove = fs::read_to_string(&active_config).expect("remove deleted the user config");
    assert_eq!(
        after_remove.matches(package_root_path.as_str()).count(),
        1,
        "remove withdrew or duplicated the user's only package-root occurrence:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: user"),
        "remove discarded unrelated user config:\n{after_remove}"
    );
}

#[test]
fn package_duplicate_declared_root_immediate_remove_preserves_user_root() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");

    let package_root = temp.0.join("duplicate-package-root");
    fs::create_dir_all(&package_root).expect("failed to create package skills root");
    let package_root_path = resolve_test_path(&package_root);
    fs::write(
        &active_config,
        format!(
            "local: user\nkeep: user\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
    )
    .expect("failed to seed user config with its skills root");
    let source = local_profile_source(
        &temp,
        &format!(
            "local: profile\nskills:\n  customDirectories:\n    - {package_root_path}\n    - {package_root_path}\n"
        ),
        &[],
    );
    let install_id = "duplicate-package-root-immediate-remove";

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("install removed the active config");
    assert!(
        after_install.contains("local: user") && after_install.contains("keep: user"),
        "default target-profile precedence did not preserve the user config:\n{after_install}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove = fs::read_to_string(&active_config).expect("remove deleted the user config");
    assert_eq!(
        after_remove.matches(package_root_path.as_str()).count(),
        1,
        "remove withdrew or duplicated the user's only package-root occurrence:\n{after_remove}"
    );
    assert!(
        after_remove.contains("keep: user"),
        "remove discarded unrelated user config:\n{after_remove}"
    );
}

#[test]
fn extra_skills_dirs_dry_run_json_plans_without_side_effects() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let original_config = b"local: unchanged\n";
    fs::write(&active_config, original_config).expect("failed to seed active config");
    let source = local_profile_source(
        &temp,
        "package: true\n",
        &[("agents/managed.md", b"package-owned file\n")],
    );
    let extra_root = temp.0.join("dry-run-extra-skills");
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let extra_root_path = resolve_test_path(&extra_root);
    fs::create_dir_all(temp.0.join("home")).expect("failed to create isolated HOME");
    fs::create_dir_all(temp.0.join("xdg-config"))
        .expect("failed to create isolated XDG_CONFIG_HOME");
    let before = filesystem_entry_snapshot(&temp.0);

    let output = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "extra-dir-dry-run",
            "--extra-skills-dir",
            extra_root_arg,
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&output);
    assert_eq!(
        filesystem_entry_snapshot(&temp.0),
        before,
        "dry-run created, removed, or changed filesystem entries, including directories or symlinks"
    );
    let document: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("dry-run JSON is invalid");
    assert_eq!(document["command"], "install");
    let lines = document["lines"]
        .as_array()
        .expect("dry-run JSON omitted output lines");
    let rendered_lines = lines
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered_lines.contains("would register extra skills dir")
            && rendered_lines.contains(extra_root_path.as_str()),
        "dry-run omitted the extra-root plan:\n{rendered_lines}"
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        vec![(PathBuf::from("config.yml"), original_config.to_vec())],
        "dry-run changed target files"
    );
    assert!(!extra_root.exists());
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state"
    );
}

#[test]
fn extra_skills_dir_and_skills_dir_keep_distinct_routing() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "local: keep\n").expect("failed to seed active config");

    let skills_copy_root = temp.0.join("bundled-skills");
    let extra_root = temp.0.join("registered-skills");
    fs::create_dir_all(&extra_root).expect("failed to create registered skills root");
    let skills_copy_arg = skills_copy_root.to_str().expect("test path is not UTF-8");
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let extra_root_path = resolve_test_path(&extra_root);
    let skill_bytes = b"bundled profile skill\n";
    let source = local_profile_source(
        &temp,
        "package: true\n",
        &[("skills/example/SKILL.md", skill_bytes)],
    );

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "extra-dir-split-routing",
            "--skills-dir",
            skills_copy_arg,
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);
    let copied_skill = skills_copy_root.join("example/SKILL.md");
    assert_eq!(
        fs::read(&copied_skill).expect("bundled skill was not routed to --skills-dir"),
        skill_bytes
    );
    assert!(!agent_dir.join("skills").exists());
    assert!(
        !extra_root.join("example/SKILL.md").exists(),
        "--extra-skills-dir was incorrectly used as a file-copy destination"
    );
    assert!(
        fs::read_to_string(&active_config)
            .expect("active config disappeared")
            .contains(extra_root_path.as_str()),
        "--extra-skills-dir was not registered in active config"
    );

    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "extra-dir-split-routing"],
    );
    assert_success(&removed);
    assert!(
        !copied_skill.exists(),
        "remove left the --skills-dir copy behind"
    );
    let after_remove = fs::read_to_string(&active_config).expect("remove deleted the user config");
    assert!(
        !after_remove.contains(extra_root_path.as_str()) && after_remove.contains("local: keep"),
        "remove did not withdraw only the extra-root registration:\n{after_remove}"
    );
}

#[cfg(unix)]
#[test]
fn extra_skills_dir_changes_only_the_selected_target_profile() {
    let temp = TestDir::new();
    let default_agent = temp.0.join("default-agent");
    let selected_agent = temp.0.join("selected-agent");
    fs::create_dir_all(&default_agent).expect("failed to create default agent");
    fs::create_dir_all(&selected_agent).expect("failed to create selected agent");
    let default_config = default_agent.join("config.yml");
    let selected_config = selected_agent.join("config.yml");
    let default_original = b"target: default\n";
    fs::write(&default_config, default_original).expect("failed to seed default config");
    fs::write(&selected_config, "target: selected\n").expect("failed to seed selected config");

    let source = local_profile_source(&temp, "package: true\n", &[]);
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let extra_root = temp.0.join("selected-profile-skills");
    fs::create_dir_all(&extra_root).expect("failed to create selected skills root");
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let extra_root_path = resolve_test_path(&extra_root);
    let output = run_cli_with_fake_omp(
        &temp,
        &default_agent,
        "selected",
        &selected_agent,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_arg,
            "--target-profile",
            "selected",
            "--install-id",
            "selected-extra-skills",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&output);
    assert_eq!(
        fs::read(&default_config).expect("default config disappeared"),
        default_original,
        "install modified the unselected target"
    );
    assert!(
        fs::read_to_string(&selected_config)
            .expect("selected config disappeared")
            .contains(extra_root_path.as_str()),
        "install did not register the root in the selected target"
    );
}

fn assert_extra_skills_dir_config_refused(
    active_config_text: &str,
    mode_args: &[&str],
    expected_diagnostic: Option<&str>,
) {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, active_config_text).expect("failed to seed malformed config");
    let extra_root = temp.0.join("extra-root");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let source = local_profile_source(
        &temp,
        "package: true\n",
        &[("agents/managed.md", b"package-owned file\n")],
    );
    let before = file_snapshot(&agent_dir);
    let mut args = vec![
        "--install-id",
        "invalid-extra-skills-config",
        "--extra-skills-dir",
        extra_root_arg,
    ];
    args.extend_from_slice(mode_args);

    let output = install_from_source(&temp, &agent_dir, &source, &args);
    assert!(
        !output.status.success(),
        "install accepted malformed active config:\n{}",
        output_text(&output)
    );
    if let Some(expected) = expected_diagnostic {
        assert!(
            output_text(&output).contains(expected),
            "refusal did not identify {expected}:\n{}",
            output_text(&output)
        );
    }
    assert_eq!(
        file_snapshot(&agent_dir),
        before,
        "refused install partially changed the target"
    );
    assert!(!agent_dir.join("agents/managed.md").exists());
    assert!(!agent_dir.join("config.yml.new").exists());
    assert!(!manifest_path(&temp, &agent_dir).exists());
}

#[test]
fn extra_skills_dir_rejects_malformed_active_yaml_in_every_config_mode() {
    let modes: [(&str, &[&str]); 3] = [
        ("candidate", &[]),
        ("merge", &["--config-merge"]),
        ("replace", &["--config-replace"]),
    ];
    let malformed_yaml = "skills:\n  customDirectories: [unterminated\n";
    for &(_, mode_args) in &modes {
        assert_extra_skills_dir_config_refused(malformed_yaml, mode_args, None);
    }
}

#[test]
fn extra_skills_dir_rejects_valid_non_mapping_skills_and_non_array_custom_directories() {
    let modes: [(&str, &[&str]); 3] = [
        ("candidate", &[]),
        ("merge", &["--config-merge"]),
        ("replace", &["--config-replace"]),
    ];
    let malformed_shapes = [
        (
            "customDirectories scalar",
            "skills:\n  customDirectories: not-a-list\n",
            "customDirectories",
        ),
        (
            "customDirectories mapping",
            "skills:\n  customDirectories:\n    path: /user/skills\n",
            "customDirectories",
        ),
        ("skills scalar", "skills: not-a-mapping\n", "skills"),
    ];
    for (_, malformed_config, expected_diagnostic) in malformed_shapes {
        for &(_, mode_args) in &modes {
            assert_extra_skills_dir_config_refused(
                malformed_config,
                mode_args,
                Some(expected_diagnostic),
            );
        }
    }
}

#[test]
fn extra_skills_dir_rejects_root_merged_skills_mapping_without_mutation() {
    let active_config = concat!(
        "defaults: &defaults\n",
        "  skills:\n",
        "    customDirectories: []\n",
        "    hiddenOption: preserve\n",
        "<<: *defaults\n",
        "local: keep\n",
    );
    assert_extra_skills_dir_config_refused(active_config, &[], Some("at the document root"));
}

#[test]
fn extra_skills_dir_without_active_or_package_config_creates_minimal_config_and_recovers() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let extra_root = temp.0.join("extra-root");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let extra_root_path = resolve_test_path(&extra_root);

    let source = local_profile_source(&temp, "unused: package-config\n", &[]);
    let package_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::remove_file(&package_config).expect("failed to remove package agent/config.yml");
    assert!(!active_config.exists());

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "minimal-extra-config",
            "--extra-skills-dir",
            extra_root_arg,
            "--dry-run",
        ],
    );
    assert_success(&dry_run);
    let dry_run_text = output_text(&dry_run);
    assert!(
        dry_run_text.contains("would register extra skills dir")
            && dry_run_text.contains(extra_root_path.as_str())
            && dry_run_text.contains("would create:"),
        "dry-run did not plan minimal active config creation:\n{dry_run_text}"
    );
    assert!(!active_config.exists(), "dry-run created active config");
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state"
    );

    let install_args = [
        "--install-id",
        "minimal-extra-config",
        "--extra-skills-dir",
        extra_root_arg,
    ];
    let installed = install_from_source(&temp, &agent_dir, &source, &install_args);
    assert_success(&installed);
    let created_config =
        fs::read_to_string(&active_config).expect("install did not create minimal active config");
    assert!(
        created_config.contains("skills:")
            && created_config.contains("customDirectories")
            && created_config.contains(extra_root_path.as_str()),
        "minimal config omitted the requested root:\n{created_config}"
    );
    assert!(!agent_dir.join("config.yml.new").exists());

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "minimal-extra-config"]);
    assert_success(&removed);
    assert!(
        !active_config.exists(),
        "remove did not restore absence of the installer-created config"
    );

    let reinstalled = install_from_source(&temp, &agent_dir, &source, &install_args);
    assert_success(&reinstalled);
    assert!(active_config.exists());
    fs::remove_file(&active_config).expect("failed to simulate user deleting active config");
    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "minimal-extra-config",
            "--config-merge",
        ],
    );
    assert_success(&updated);
    assert!(
        !active_config.exists(),
        "update recreated the active config after the user deleted it"
    );
}

#[test]
fn installer_created_config_hash_tracks_reinstall_and_package_config_update() {
    use sha2::Digest as _;

    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let first_root = temp.0.join("first-extra-skills");
    let second_root = temp.0.join("second-extra-skills");
    fs::create_dir_all(&first_root).expect("failed to create first extra skills root");
    fs::create_dir_all(&second_root).expect("failed to create second extra skills root");
    let first_root_path = resolve_test_path(&first_root);
    let second_root_path = resolve_test_path(&second_root);
    let first_root_arg = first_root.to_str().expect("skills path is not UTF-8");
    let second_root_arg = second_root.to_str().expect("skills path is not UTF-8");

    let source = local_profile_source(&temp, "unused: package-config\n", &[]);
    let package_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::remove_file(&package_config).expect("failed to remove package agent/config.yml");
    let install_id = "created-config-hash";

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--extra-skills-dir",
            first_root_arg,
        ],
    );
    assert_success(&installed);
    assert!(
        active_config.is_file(),
        "install did not create active config"
    );

    let reinstalled = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--extra-skills-dir",
            second_root_arg,
        ],
    );
    assert_success(&reinstalled);
    let final_config = fs::read(&active_config).expect("reinstall removed active config");
    let final_config_text =
        String::from_utf8(final_config.clone()).expect("active config is not valid UTF-8");
    assert_eq!(
        final_config_text.matches(first_root_path.as_str()).count(),
        1,
        "reinstall lost or duplicated the original CLI root:\n{final_config_text}"
    );
    assert_eq!(
        final_config_text.matches(second_root_path.as_str()).count(),
        1,
        "reinstall did not register the new CLI root exactly once:\n{final_config_text}"
    );

    let mut hasher = sha2::Sha256::new();
    hasher.update(&final_config);
    let expected_hash = format!("{:x}", hasher.finalize());
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("active ownership manifest is missing after reinstall"),
    )
    .expect("active ownership manifest is invalid JSON");
    assert_eq!(
        ownership["config_created_sha256"].as_str(),
        Some(expected_hash.as_str()),
        "created-config hash does not match the final active config bytes:\n{ownership}"
    );

    let updated_package_config = "packageConfig: refreshed\n";
    fs::write(&package_config, updated_package_config)
        .expect("failed to add package agent/config.yml");
    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", install_id]);
    assert_success(&updated);

    let refreshed_config =
        fs::read(&active_config).expect("update removed the installer-created active config");
    assert_ne!(
        refreshed_config, final_config,
        "update left the old installer-created config bytes active"
    );
    let refreshed_text =
        String::from_utf8(refreshed_config).expect("refreshed active config is not valid UTF-8");
    assert!(
        refreshed_text.contains(updated_package_config.trim()),
        "update did not refresh active config from the newly declared package config:\n{refreshed_text}"
    );
    for (path, description) in [
        (first_root_path.as_str(), "first registered extra root"),
        (second_root_path.as_str(), "second registered extra root"),
    ] {
        assert_eq!(
            refreshed_text.matches(path).count(),
            1,
            "package-config update lost or duplicated the {description} ({path}):\n{refreshed_text}"
        );
    }

    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "update published a package config candidate instead of refreshing active config"
    );

    let mut refreshed_hasher = sha2::Sha256::new();
    refreshed_hasher.update(refreshed_text.as_bytes());
    let expected_refreshed_hash = format!("{:x}", refreshed_hasher.finalize());
    let refreshed_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("ownership manifest is missing after package-config update"),
    )
    .expect("ownership manifest is invalid JSON after package-config update");
    assert_eq!(
        refreshed_ownership["config_created_sha256"].as_str(),
        Some(expected_refreshed_hash.as_str()),
        "updated created-config hash does not match the refreshed active config bytes:\n{refreshed_ownership}"
    );
}

#[test]
fn remove_preserves_user_added_empty_skills_mapping_in_installer_created_config() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let extra_root = temp.0.join("extra-root");
    fs::create_dir_all(&extra_root).expect("failed to create extra skills root");
    let extra_root_path = resolve_test_path(&extra_root);
    let extra_root_arg = extra_root.to_str().expect("test path is not UTF-8");
    let source = local_profile_source(&temp, "package config: unused\n", &[]);
    let package_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::remove_file(package_config).expect("failed to remove package config from fixture");
    assert!(!active_config.exists());

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "empty-skills-config",
            "--extra-skills-dir",
            extra_root_arg,
        ],
    );
    assert_success(&installed);
    let installer_config =
        fs::read_to_string(&active_config).expect("install did not create active config");
    assert!(
        installer_config.contains(extra_root_path.as_str()),
        "install did not register the extra skills root:\n{installer_config}"
    );

    fs::write(&active_config, "skills: {}\n").expect("failed to add empty user skills mapping");
    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "empty-skills-config"]);
    assert_success(&removed);
    assert_eq!(
        fs::read(&active_config).expect("remove deleted user-added skills mapping"),
        b"skills: {}\n",
        "remove changed the user-added empty skills mapping"
    );
}
#[test]
fn config_yaml_default_install_preserves_existing_config_and_publishes_candidate() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original = b"# keep this local comment\nlocal:\n  value: unchanged\n";
    fs::write(&config, original).expect("failed to seed config.yml");
    let profile_config = "profile:\n  value: candidate\n";
    let source = local_profile_source(&temp, profile_config, &[]);

    let installed = install_from_source(&temp, &agent_dir, &source, &[]);
    assert_success(&installed);

    assert_eq!(
        fs::read(&config).expect("active config disappeared"),
        original,
        "default install changed an existing active config"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new")).expect("config candidate was not published"),
        profile_config.as_bytes(),
        "candidate does not contain the profile config"
    );
}
#[test]
fn update_with_version_refreshes_an_existing_recorded_install_id() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"v1")]);
    let alias = "semver-existing";

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let payload = agent_dir.join("payload.txt");
    assert_eq!(
        fs::read(&payload).expect("initial payload is missing"),
        b"v1"
    );

    let manifest_path = manifest_path(&temp, &agent_dir);
    let initial_manifest_bytes = fs::read(&manifest_path).expect("initial manifest is missing");
    let initial_manifest: serde_json::Value = serde_json::from_slice(&initial_manifest_bytes)
        .expect("initial manifest is not valid JSON");
    assert_eq!(initial_manifest["profile_version"], "1.0.0");

    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let initial_registry_bytes = fs::read(&registry_path).expect("registry is missing");
    let initial_registry: serde_json::Value =
        serde_json::from_slice(&initial_registry_bytes).expect("registry is not valid JSON");
    let initial_alias = &initial_registry["aliases"][alias];
    assert!(
        !initial_alias.is_null(),
        "install did not register alias '{alias}'"
    );
    let initial_target = initial_alias["agent_dir"]
        .as_str()
        .expect("registry alias has no target")
        .to_owned();
    let initial_target_snapshot = file_snapshot(&agent_dir);
    let profile_dir = source.join("profiles").join(PROFILE);
    fs::write(
        profile_dir.join("config.yml"),
        format!(
            "name: {PROFILE}\nversion: 1.0.1\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to bump fixture profile version");
    fs::write(profile_dir.join("agent/payload.txt"), b"v2")
        .expect("failed to update fixture payload");
    let dry_run = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            alias,
            "--dry-run",
            "--version",
            "1.0.1",
        ],
    );
    assert_success(&dry_run);
    assert_eq!(
        fs::read(&registry_path).expect("registry is missing after dry-run"),
        initial_registry_bytes,
        "dry-run changed the alias registry"
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        initial_target_snapshot,
        "dry-run changed installed target files"
    );
    assert_eq!(
        fs::read(&manifest_path).expect("manifest is missing after dry-run"),
        initial_manifest_bytes,
        "dry-run changed the installed manifest"
    );
    assert_eq!(
        fs::read(&payload).expect("installed payload is missing after dry-run"),
        b"v1",
        "dry-run changed the installed payload"
    );

    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", alias, "--version", "1.0.1"],
    );
    assert_success(&updated);

    assert_eq!(
        fs::read(&payload).expect("updated payload is missing"),
        b"v2",
        "update did not refresh the existing target from its recorded source"
    );
    let updated_manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).expect("updated manifest is missing"))
            .expect("updated manifest is not valid JSON");
    assert_eq!(updated_manifest["profile_version"], "1.0.1");

    let updated_registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("updated registry is missing"))
            .expect("updated registry is not valid JSON");
    assert!(
        updated_registry["aliases"][alias].is_object(),
        "update removed or renamed alias '{alias}'"
    );
    assert_eq!(
        updated_registry["aliases"][alias]["agent_dir"], initial_target,
        "update changed the alias target"
    );
}

#[test]
fn update_rejects_downgrade_without_explicit_version() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"NEW")]);
    let alias = "semver-downgrade";
    let profile_dir = source.join("profiles").join(PROFILE);
    fs::write(
        profile_dir.join("config.yml"),
        format!(
            "name: {PROFILE}\nversion: 1.1.0\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to set fixture profile version to 1.1.0");

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let payload = agent_dir.join("payload.txt");
    assert_eq!(
        fs::read(&payload).expect("initial payload is missing"),
        b"NEW"
    );
    let manifest_path = manifest_path(&temp, &agent_dir);
    let initial_manifest = fs::read(&manifest_path).expect("initial manifest is missing");
    let initial_manifest_value: serde_json::Value =
        serde_json::from_slice(&initial_manifest).expect("initial manifest is not valid JSON");
    assert_eq!(initial_manifest_value["profile_version"], "1.1.0");

    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let initial_registry = fs::read(&registry_path).expect("registry is missing");
    let initial_registry_value: serde_json::Value =
        serde_json::from_slice(&initial_registry).expect("registry is not valid JSON");
    let initial_target = initial_registry_value["aliases"][alias]["agent_dir"]
        .as_str()
        .expect("registry alias has no target")
        .to_owned();
    let initial_target_snapshot = file_snapshot(&agent_dir);

    fs::write(
        profile_dir.join("config.yml"),
        format!(
            "name: {PROFILE}\nversion: 1.0.0\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to downgrade fixture profile version to 1.0.0");
    assert_eq!(
        fs::read(profile_dir.join("agent/payload.txt"))
            .expect("source payload is missing after metadata change"),
        b"NEW",
        "downgrade fixture changed the payload instead of only profile metadata"
    );
    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", alias]);
    let message = output_text(&updated);
    assert!(
        !updated.status.success(),
        "update unexpectedly permitted downgrade from 1.1.0 to 1.0.0:\n{message}"
    );
    let diagnostic = message.to_ascii_lowercase();
    assert!(
        diagnostic.contains("downgrade") && message.contains("1.1.0") && message.contains("1.0.0"),
        "downgrade diagnostic must identify both versions:\n{message}"
    );

    assert_eq!(fs::read(&payload).expect("payload is missing"), b"NEW");
    assert_eq!(
        file_snapshot(&agent_dir),
        initial_target_snapshot,
        "downgrade changed installed target files"
    );
    assert_eq!(
        fs::read(&manifest_path).expect("manifest is missing"),
        initial_manifest,
        "downgrade changed the installed manifest"
    );
    assert_eq!(
        fs::read(&registry_path).expect("registry is missing"),
        initial_registry,
        "downgrade changed the alias registry"
    );
    let registry_after: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("registry is missing"))
            .expect("updated registry is not valid JSON");
    assert_eq!(
        registry_after["aliases"][alias]["agent_dir"], initial_target,
        "downgrade changed the alias target"
    );
}
#[test]
fn update_without_version_refreshes_metadata_only_local_source() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"unchanged payload")],
        "1.0.0",
    );
    let alias = "semver-metadata-upgrade";
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let payload = agent_dir.join("payload.txt");
    let payload_before = fs::read(&payload).expect("installed payload is missing");
    let manifest_path = manifest_path(&temp, &agent_dir);
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let initial_registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("registry is missing"))
            .expect("registry is not valid JSON");
    let initial_target = initial_registry["aliases"][alias]["agent_dir"]
        .as_str()
        .expect("registry alias has no target")
        .to_owned();

    let profile_file = source.join("profiles").join(PROFILE).join("config.yml");
    fs::write(
        &profile_file,
        format!(
            "name: {PROFILE}\nversion: 1.0.1\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to change only local profile metadata");

    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", alias]);
    assert_success(&updated);

    let updated_manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).expect("updated manifest is missing"))
            .expect("updated manifest is not valid JSON");
    assert_eq!(
        updated_manifest["profile_version"], "1.0.1",
        "metadata-only update did not refresh the installed profile version"
    );
    assert_eq!(
        fs::read(&payload).expect("installed payload is missing"),
        payload_before,
        "metadata-only update changed the unchanged payload"
    );
    let updated_registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&registry_path).expect("registry is missing"))
            .expect("updated registry is not valid JSON");
    assert_eq!(
        updated_registry["aliases"][alias]["agent_dir"], initial_target,
        "metadata-only update changed the alias target"
    );
}

#[test]
fn update_rejects_invalid_declared_version_without_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"unchanged payload")],
        "1.0.0",
    );
    let alias = "semver-invalid-metadata-update";
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let target_before = file_snapshot(&agent_dir);
    let manifest_path = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest_path).expect("manifest is missing");
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry_before = fs::read(&registry_path).expect("registry is missing");
    let profile_file = source.join("profiles").join(PROFILE).join("config.yml");
    fs::write(
        &profile_file,
        format!(
            "name: {PROFILE}\nversion: 1.2\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to set invalid local profile version");

    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", alias]);
    let message = output_text(&updated);
    assert!(
        !updated.status.success(),
        "update unexpectedly accepted invalid declared version 1.2:\n{message}"
    );
    let diagnostic = message.to_ascii_lowercase();
    assert!(
        diagnostic.contains("1.2")
            && (diagnostic.contains("invalid") || diagnostic.contains("semver")),
        "invalid declared version diagnostic must identify 1.2 as invalid:\n{message}"
    );
    assert_eq!(file_snapshot(&agent_dir), target_before);
    assert_eq!(
        fs::read(&manifest_path).expect("manifest is missing"),
        manifest_before,
        "invalid declared version changed the installed manifest"
    );
    assert_eq!(
        fs::read(&registry_path).expect("registry is missing"),
        registry_before,
        "invalid declared version changed the alias registry"
    );
}

#[test]
fn update_with_mismatched_version_fails_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"source payload")],
        "1.0.0",
    );
    let alias = "semver-update-mismatch";
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let target_before = file_snapshot(&agent_dir);
    let manifest_path = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest_path).expect("manifest is missing");
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry_before = fs::read(&registry_path).expect("registry is missing");

    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", alias, "--version", "2.0.0"],
    );
    let message = output_text(&updated);
    assert!(
        !updated.status.success(),
        "update unexpectedly accepted requested version 2.0.0 for source version 1.0.0:\n{message}"
    );
    assert!(
        message.contains("2.0.0") && message.contains("1.0.0"),
        "version mismatch diagnostic must identify requested and declared versions:\n{message}"
    );
    assert_eq!(file_snapshot(&agent_dir), target_before);
    assert_eq!(
        fs::read(&manifest_path).expect("manifest is missing"),
        manifest_before,
        "version mismatch changed the installed manifest"
    );
    assert_eq!(
        fs::read(&registry_path).expect("registry is missing"),
        registry_before,
        "version mismatch changed the alias registry"
    );
}

#[test]
fn update_rejects_invalid_declared_source_without_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"original payload")],
        "1.0.0",
    );
    let alias = "semver-invalid-source-update";
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let target_before = file_snapshot(&agent_dir);
    let manifest_path = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest_path).expect("manifest is missing");
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry_before = fs::read(&registry_path).expect("registry is missing");
    let profile_dir = source.join("profiles").join(PROFILE);
    fs::write(
        profile_dir.join("config.yml"),
        format!(
            "name: {PROFILE}\nversion: 1.2\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to set invalid local profile version");
    fs::write(
        profile_dir.join("agent/payload.txt"),
        b"changed source payload",
    )
    .expect("failed to change local profile payload");

    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", alias]);
    let message = output_text(&updated);
    assert!(
        !updated.status.success(),
        "update unexpectedly accepted invalid declared source version 1.2:\n{message}"
    );
    let diagnostic = message.to_ascii_lowercase();
    assert!(
        diagnostic.contains("1.2")
            && (diagnostic.contains("invalid") || diagnostic.contains("semver")),
        "invalid declared source diagnostic must identify 1.2 as invalid:\n{message}"
    );
    assert_eq!(file_snapshot(&agent_dir), target_before);
    assert_eq!(
        fs::read(&manifest_path).expect("manifest is missing"),
        manifest_before,
        "invalid declared source changed the installed manifest"
    );
    assert_eq!(
        fs::read(&registry_path).expect("registry is missing"),
        registry_before,
        "invalid declared source changed the alias registry"
    );
}

#[test]
fn update_rejects_invalid_installed_version_without_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"original payload")],
        "1.0.0",
    );
    let alias = "semver-invalid-installed-version";
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", alias]);
    assert_success(&installed);

    let manifest_path = manifest_path(&temp, &agent_dir);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest is missing"))
            .expect("manifest is not valid JSON");
    manifest["profile_version"] = serde_json::json!("1.2");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("failed to encode malformed installed version"),
    )
    .expect("failed to set malformed installed version");
    let manifest_before = fs::read(&manifest_path).expect("manifest is missing");
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry_before = fs::read(&registry_path).expect("registry is missing");
    let target_before = file_snapshot(&agent_dir);

    let profile_dir = source.join("profiles").join(PROFILE);
    fs::write(
        profile_dir.join("config.yml"),
        format!(
            "name: {PROFILE}\nversion: 1.1.0\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to set source upgrade version");
    fs::write(
        profile_dir.join("agent/payload.txt"),
        b"upgraded source payload",
    )
    .expect("failed to change source upgrade payload");

    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", alias]);
    let message = output_text(&updated);
    assert!(
        !updated.status.success(),
        "update unexpectedly accepted malformed installed profile version 1.2:\n{message}"
    );
    let diagnostic = message.to_ascii_lowercase();
    assert!(
        diagnostic.contains("1.2")
            && diagnostic.contains("installed")
            && (diagnostic.contains("invalid") || diagnostic.contains("semver")),
        "diagnostic must identify the invalid installed SemVer and its source:\n{message}"
    );
    assert_eq!(file_snapshot(&agent_dir), target_before);
    assert_eq!(
        fs::read(&manifest_path).expect("manifest is missing"),
        manifest_before,
        "invalid installed version changed the manifest"
    );
    assert_eq!(
        fs::read(&registry_path).expect("registry is missing"),
        registry_before,
        "invalid installed version changed the alias registry"
    );
}
fn local_profile_source_with_version(
    temp: &TestDir,
    config: &str,
    files: &[(&str, &[u8])],
    version: &str,
) -> PathBuf {
    let source = local_profile_source(temp, config, files);
    let profile_file = source.join("profiles").join(PROFILE).join("config.yml");
    fs::write(
        profile_file,
        format!(
            "name: {PROFILE}\nversion: {version}\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to set local profile version");
    source
}

#[test]
fn install_with_matching_version_writes_payload_and_manifest_version() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let payload = b"versioned profile payload";
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", payload)],
        "1.2.3",
    );

    let installed = install_from_source(&temp, &agent_dir, &source, &["--version", "1.2.3"]);
    assert_success(&installed);

    assert_eq!(
        fs::read(agent_dir.join("payload.txt")).expect("installed payload is missing"),
        payload
    );
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir)).expect("manifest is missing"),
    )
    .expect("manifest is not valid JSON");
    assert_eq!(manifest["profile_version"], "1.2.3");
}

#[test]
fn install_with_mismatched_version_fails_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let existing = agent_dir.join("existing.txt");
    fs::write(&existing, b"pre-existing target file").expect("failed to seed target file");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"source profile payload")],
        "1.2.3",
    );
    let source_profile = source.join("profiles").join(PROFILE);
    let source_metadata_before =
        fs::read(source_profile.join("config.yml")).expect("source metadata is missing");
    let source_payload_before =
        fs::read(source_profile.join("agent/payload.txt")).expect("source payload is missing");
    let target_files_before = files_under(&agent_dir);
    let state_before = state_snapshot_without_manifest(&temp.state_home());
    let registry = temp.state_home().join("omp-profile/registry.json");

    let installed = install_from_source(&temp, &agent_dir, &source, &["--version", "2.0.0"]);
    let message = output_text(&installed);
    assert!(
        !installed.status.success(),
        "install unexpectedly accepted requested version 2.0.0 for profile version 1.2.3:\n{message}"
    );
    assert!(
        message.contains("2.0.0") && message.contains("1.2.3"),
        "version mismatch diagnostic must include requested version 2.0.0 and actual version 1.2.3:\n{message}"
    );

    assert_eq!(
        fs::read(source_profile.join("config.yml")).expect("source metadata disappeared"),
        source_metadata_before,
        "version mismatch changed source metadata"
    );
    assert_eq!(
        fs::read(source_profile.join("agent/payload.txt")).expect("source payload disappeared"),
        source_payload_before,
        "version mismatch changed source payload"
    );
    assert_eq!(files_under(&agent_dir), target_files_before);
    assert_eq!(
        fs::read(&existing).expect("target file disappeared"),
        b"pre-existing target file",
        "version mismatch changed target file"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "version mismatch wrote an install manifest"
    );
    assert!(!registry.exists(), "version mismatch wrote the registry");
    assert_eq!(
        state_snapshot_without_manifest(&temp.state_home()),
        state_before,
        "version mismatch changed installer state"
    );
    assert!(
        !temp.state_home().exists(),
        "rejected install created the previously absent state root"
    );
}

#[test]
fn install_with_invalid_requested_version_fails_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let existing = agent_dir.join("existing.txt");
    fs::write(&existing, b"pre-existing target file").expect("failed to seed target file");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"source profile payload")],
        "1.2.3",
    );
    let source_profile = source.join("profiles").join(PROFILE);
    let source_metadata_before =
        fs::read(source_profile.join("config.yml")).expect("source metadata is missing");
    let source_payload_before =
        fs::read(source_profile.join("agent/payload.txt")).expect("source payload is missing");
    let target_files_before = files_under(&agent_dir);
    let state_before = state_snapshot_without_manifest(&temp.state_home());
    let registry = temp.state_home().join("omp-profile/registry.json");

    let installed = install_from_source(&temp, &agent_dir, &source, &["--version", "not-semver"]);
    let message = output_text(&installed);
    assert!(
        !installed.status.success(),
        "install unexpectedly accepted invalid requested version not-semver:\n{message}"
    );
    let diagnostic = message.to_ascii_lowercase();
    assert!(
        diagnostic.contains("not-semver")
            && (diagnostic.contains("semver") || diagnostic.contains("semantic version")),
        "invalid requested version diagnostic must identify not-semver as invalid SemVer:\n{message}"
    );

    assert_eq!(
        fs::read(source_profile.join("config.yml")).expect("source metadata disappeared"),
        source_metadata_before,
        "invalid requested version changed source metadata"
    );
    assert_eq!(
        fs::read(source_profile.join("agent/payload.txt")).expect("source payload disappeared"),
        source_payload_before,
        "invalid requested version changed source payload"
    );
    assert_eq!(files_under(&agent_dir), target_files_before);
    assert_eq!(
        fs::read(&existing).expect("target file disappeared"),
        b"pre-existing target file",
        "invalid requested version changed target file"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "invalid requested version wrote an install manifest"
    );
    assert!(
        !registry.exists(),
        "invalid requested version wrote the registry"
    );
    assert_eq!(
        state_snapshot_without_manifest(&temp.state_home()),
        state_before,
        "invalid requested version changed installer state"
    );
}

#[test]
fn install_without_version_rejects_invalid_profile_metadata() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let existing = agent_dir.join("existing.txt");
    fs::write(&existing, b"pre-existing target file").expect("failed to seed target file");
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"source profile payload")],
        "1.2",
    );
    let source_profile = source.join("profiles").join(PROFILE);
    let source_metadata_before =
        fs::read(source_profile.join("config.yml")).expect("source metadata is missing");
    let source_payload_before =
        fs::read(source_profile.join("agent/payload.txt")).expect("source payload is missing");
    let target_files_before = files_under(&agent_dir);
    let state_before = state_snapshot_without_manifest(&temp.state_home());
    let registry = temp.state_home().join("omp-profile/registry.json");

    let installed = install_from_source(&temp, &agent_dir, &source, &[]);
    let message = output_text(&installed);
    assert!(
        !installed.status.success(),
        "install unexpectedly accepted invalid declared profile version 1.2:\n{message}"
    );
    let diagnostic = message.to_ascii_lowercase();
    assert!(
        diagnostic.contains("1.2")
            && (diagnostic.contains("invalid") || diagnostic.contains("semver")),
        "invalid profile version diagnostic must identify declared version 1.2 as invalid:\n{message}"
    );

    assert_eq!(
        fs::read(source_profile.join("config.yml")).expect("source metadata disappeared"),
        source_metadata_before,
        "invalid profile metadata was changed"
    );
    assert_eq!(
        fs::read(source_profile.join("agent/payload.txt")).expect("source payload disappeared"),
        source_payload_before,
        "invalid profile metadata changed source payload"
    );
    assert_eq!(files_under(&agent_dir), target_files_before);
    assert_eq!(
        fs::read(&existing).expect("target file disappeared"),
        b"pre-existing target file",
        "invalid profile metadata changed target file"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "invalid profile metadata wrote an install manifest"
    );
    assert!(
        !registry.exists(),
        "invalid profile metadata wrote the registry"
    );
    assert_eq!(
        state_snapshot_without_manifest(&temp.state_home()),
        state_before,
        "invalid profile metadata changed installer state"
    );
    assert!(
        !temp.state_home().exists(),
        "rejected install created the previously absent state root"
    );
}

#[test]
fn config_yaml_default_update_preserves_deleted_config_and_candidate_ownership() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let source = local_profile_source(&temp, "version: first\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "deleted-config"],
    );
    assert_success(&installed);
    let active = agent_dir.join("config.yml");
    assert!(
        active.is_file(),
        "initial install did not create config.yml"
    );

    fs::remove_file(&active).expect("failed to simulate user deleting config.yml");
    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(&source_config, "version: second\n").expect("failed to update profile config");

    let first_update =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "deleted-config"]);
    assert_success(&first_update);
    assert!(
        !active.exists(),
        "update recreated a config.yml the user had deleted"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new")).expect("update omitted config candidate"),
        b"version: second\n"
    );
    assert!(
        output_text(&first_update).contains("config.yml.new"),
        "update did not report the candidate chosen after active config deletion:\n{}",
        output_text(&first_update)
    );

    fs::write(&source_config, "version: third\n").expect("failed to update profile config");
    let second_update =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "deleted-config"]);
    assert_success(&second_update);
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new")).expect("candidate disappeared"),
        b"version: third\n",
        "update did not refresh its unchanged candidate"
    );

    let edited_candidate = b"version: chosen-locally\n";
    fs::write(agent_dir.join("config.yml.new"), edited_candidate)
        .expect("failed to edit config candidate");
    fs::write(&source_config, "version: fourth\n").expect("failed to update profile config");
    let collision = run_cli_without_agent_dir(&temp, &["update", "--install-id", "deleted-config"]);
    assert!(
        !collision.status.success(),
        "update overwrote a user-edited config candidate"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new")).expect("edited candidate disappeared"),
        edited_candidate,
        "update changed the user's candidate after reporting a collision"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "deleted-config"]);
    assert_success(&removed);
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new")).expect("remove deleted an edited candidate"),
        edited_candidate,
        "remove did not preserve a user-edited candidate"
    );
}

#[test]
fn config_yaml_merge_reconciles_profile_changes_and_preserves_profile_edits() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(
        &config,
        "# profile note\nsettings:\n  eager: never\n  editable: source-value\nunrelated: keep-me\n",
    )
    .expect("failed to seed profile config");
    let source = local_profile_source(
        &temp,
        "settings:\n  eager: always\n  added: first\n  removedBySource: source-value\n  editable: source-value\n",
        &[],
    );

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "merge-lifecycle", "--config-merge"],
    );
    assert_success(&installed);
    let merged = fs::read_to_string(&config).expect("failed to read merged config");
    for preserved in ["# profile note", "eager: never", "unrelated: keep-me"] {
        assert!(
            merged.contains(preserved),
            "merge did not preserve {preserved:?}:\n{merged}"
        );
    }
    assert!(
        merged.contains("added: first"),
        "merge omitted a profile setting:\n{merged}"
    );

    let local_edit = merged.replace("editable: source-value", "editable: changed-locally");
    assert_ne!(
        local_edit, merged,
        "test fixture did not contain the expected setting"
    );
    fs::write(&config, local_edit).expect("failed to make a local edit to a profile setting");
    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(
        &source_config,
        "settings:\n  eager: updated-profile\n  added: second\n  newSetting: introduced\n",
    )
    .expect("failed to update profile config");

    let updated = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "merge-lifecycle",
            "--config-merge",
        ],
    );
    assert_success(&updated);
    let reconciled = fs::read_to_string(&config).expect("failed to read reconciled config");
    for preserved in [
        "# profile note",
        "eager: never",
        "added: second",
        "newSetting: introduced",
        "editable: changed-locally",
        "unrelated: keep-me",
    ] {
        assert!(
            reconciled.contains(preserved),
            "merge update omitted {preserved:?}:\n{reconciled}"
        );
    }
    assert!(
        !reconciled.contains("removedBySource:"),
        "merge retained an unchanged key dropped by the profile:\n{reconciled}"
    );
}

#[test]
fn config_yaml_merge_precedence_is_selected_for_that_command() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "# profile comment\nsettings:\n  eager: user\n")
        .expect("failed to seed profile config");
    let source = local_profile_source(&temp, "settings:\n  eager: profile\n", &[]);

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "profile-precedence",
            "--config-merge",
            "--config-precedence",
            "profile",
        ],
    );
    assert_success(&installed);
    let merged = fs::read_to_string(&config).expect("failed to read merged config");
    assert!(
        merged.contains("eager: profile"),
        "profile precedence did not win the shared key:\n{merged}"
    );
    assert!(
        merged.contains("# profile comment"),
        "merge discarded a profile comment:\n{merged}"
    );

    fs::write(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        "settings:\n  eager: next-profile\n",
    )
    .expect("failed to update profile config");
    let default_mode_update =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "profile-precedence"]);
    assert_success(&default_mode_update);
    assert_eq!(
        fs::read(&config).expect("active config disappeared"),
        merged.as_bytes(),
        "update silently remembered the prior merge/precedence mode"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new")).expect("default update omitted candidate"),
        b"settings:\n  eager: next-profile\n"
    );
}

#[test]
fn package_extension_entrypoint_missing_declaration_fails_dry_run_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
    fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
        .expect("failed to seed destination config");
    fs::write(agent_dir.join("local.txt"), b"keep me\n").expect("failed to seed destination file");

    let source = local_profile_source(
        &temp,
        "local: package\n",
        &[("extensions/auto-hook.ts", b"export default true;\n")],
    );
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "missing-extension-declaration", "--dry-run"],
    );
    assert!(
        !dry_run.status.success(),
        "dry-run accepted an undeclared package extension entrypoint:\n{}",
        output_text(&dry_run)
    );
    let diagnostic = output_text(&dry_run);
    for expected in ["extensions/auto-hook.ts", "agent/config.yml", "extensions"] {
        assert!(
            diagnostic.contains(expected),
            "diagnostic omitted {expected:?}:\n{diagnostic}"
        );
    }
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "undeclared extension failure changed destination files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "undeclared extension failure changed installer state"
    );
}

#[test]
fn package_extension_discovery_subdirectory_index_entries_fail_dry_run_before_mutation() {
    let mut accepted_entrypoints = Vec::new();
    for entrypoint in ["index.ts", "index.js"] {
        let temp = TestDir::new();
        let agent_dir = temp.0.join("destination-agent");
        fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
        fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
            .expect("failed to seed destination config");
        fs::write(agent_dir.join("local.txt"), b"keep me\n")
            .expect("failed to seed destination file");

        let relative_path = format!("extensions/widget/{entrypoint}");
        let source = local_profile_source(
            &temp,
            "local: package\n",
            &[(relative_path.as_str(), b"export default true;\n")],
        );
        let target_before = file_snapshot(&agent_dir);
        let state_before = file_snapshot(&temp.state_home());

        let dry_run = install_from_source(
            &temp,
            &agent_dir,
            &source,
            &["--install-id", "missing-subdirectory-index", "--dry-run"],
        );
        let diagnostic = output_text(&dry_run);
        if dry_run.status.success() {
            accepted_entrypoints.push(format!("{relative_path}:\n{diagnostic}"));
        } else {
            assert!(
                diagnostic.contains(&relative_path),
                "diagnostic omitted {relative_path:?}:\n{diagnostic}"
            );
        }
        assert_eq!(
            file_snapshot(&agent_dir),
            target_before,
            "undeclared extension failure changed destination files"
        );
        assert_eq!(
            file_snapshot(&temp.state_home()),
            state_before,
            "undeclared extension failure changed installer state"
        );
    }

    assert!(
        accepted_entrypoints.is_empty(),
        "dry-run accepted undeclared package extension entrypoints:\n{}",
        accepted_entrypoints.join("\n")
    );
}

#[test]
fn package_extension_discovery_package_manifest_entrypoint_fails_dry_run_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
    fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
        .expect("failed to seed destination config");
    fs::write(agent_dir.join("local.txt"), b"keep me\n").expect("failed to seed destination file");

    let source = local_profile_source(
        &temp,
        "local: package\n",
        &[
            (
                "extensions/widget/package.json",
                br#"{"omp":{"extensions":["./hook.ts"]}}"#,
            ),
            ("extensions/widget/hook.ts", b"export default true;\n"),
        ],
    );
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "missing-package-manifest-entrypoint",
            "--dry-run",
        ],
    );
    let diagnostic = output_text(&dry_run);
    assert!(
        !dry_run.status.success(),
        "dry-run accepted an undeclared package.json extension entrypoint:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains("extensions/widget/hook.ts"),
        "diagnostic omitted the package.json extension entrypoint:\n{diagnostic}"
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "undeclared extension failure changed destination files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "undeclared extension failure changed installer state"
    );
}

#[test]
fn package_extension_discovery_manifest_omp_precedence_uses_index_fallback() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
    fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
        .expect("failed to seed destination config");
    fs::write(agent_dir.join("local.txt"), b"keep me\n").expect("failed to seed destination file");

    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/widget/legacy.ts\n",
        &[
            (
                "extensions/widget/package.json",
                br#"{"omp":{},"pi":{"extensions":["./legacy.ts"]}}"#,
            ),
            ("extensions/widget/legacy.ts", b"export default true;\n"),
            ("extensions/widget/index.ts", b"export default false;\n"),
        ],
    );
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "omp-index-fallback-precedence", "--dry-run"],
    );
    let diagnostic = output_text(&dry_run);
    assert!(
        !dry_run.status.success(),
        "dry-run accepted the undeclared OMP index fallback:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains("extensions/widget/index.ts"),
        "diagnostic omitted the OMP-loaded index fallback:\n{diagnostic}"
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "undeclared OMP index fallback changed destination files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "undeclared OMP index fallback changed installer state"
    );
}

#[test]
fn package_extension_discovery_manifest_rejects_traversal_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
    fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
        .expect("failed to seed destination config");
    fs::write(agent_dir.join("local.txt"), b"keep me\n").expect("failed to seed destination file");

    let source = local_profile_source(
        &temp,
        "local: package\n",
        &[(
            "extensions/widget/package.json",
            br#"{"omp":{"extensions":["../../../outside.ts"]}}"#,
        )],
    );
    let outside_entrypoint = source.join("profiles").join(PROFILE).join("outside.ts");
    fs::write(&outside_entrypoint, b"export default true;\n")
        .expect("failed to create manifest traversal target");
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "escaping-manifest-entry"],
    );
    let diagnostic = output_text(&installed);
    assert!(
        !installed.status.success(),
        "installer accepted a package.json extension entry escaping agent/:\n{diagnostic}"
    );
    for expected in ["extensions/widget/package.json", "../../../outside.ts"] {
        assert!(
            diagnostic.contains(expected),
            "diagnostic omitted manifest path {expected:?}:\n{diagnostic}"
        );
    }
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "escaping package.json extension entry changed destination files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "escaping package.json extension entry changed installer state"
    );
    assert!(
        !temp.state_home().exists(),
        "escaping package.json extension entry created installer state"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "escaping package.json extension entry wrote an ownership manifest"
    );
    assert!(
        !temp.state_home().join("omp-profile/registry.json").exists(),
        "escaping package.json extension entry registered an install"
    );
}

#[test]
fn package_extension_discovery_manifest_rejects_absolute_entry_outside_agent_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
    fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
        .expect("failed to seed destination config");
    fs::write(agent_dir.join("local.txt"), b"keep me\n").expect("failed to seed destination file");

    let source = local_profile_source(&temp, "local: package\n", &[]);
    let package_agent = source.join("profiles").join(PROFILE).join("agent");
    let external_entrypoint = temp.0.join("outside-extension.ts");
    fs::write(&external_entrypoint, b"export default true;\n")
        .expect("failed to create absolute manifest target");
    let package_manifest = package_agent.join("extensions/widget/package.json");
    fs::create_dir_all(
        package_manifest
            .parent()
            .expect("package manifest has no parent"),
    )
    .expect("failed to create package extension directory");
    let entry = external_entrypoint
        .to_str()
        .expect("absolute manifest target is not UTF-8");
    fs::write(
        &package_manifest,
        serde_json::json!({"omp": {"extensions": [entry]}}).to_string(),
    )
    .expect("failed to write package extension manifest");
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "absolute-manifest-entry"],
    );
    let diagnostic = output_text(&installed);
    assert!(
        !installed.status.success(),
        "installer accepted an absolute package.json extension entry outside agent/:\n{diagnostic}"
    );
    for expected in ["extensions/widget/package.json", entry] {
        assert!(
            diagnostic.contains(expected),
            "diagnostic omitted manifest path or absolute entry {expected:?}:\n{diagnostic}"
        );
    }
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "absolute package.json extension entry changed destination files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "absolute package.json extension entry changed installer state"
    );
    assert!(
        !temp.state_home().exists(),
        "absolute package.json extension entry created installer state"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "absolute package.json extension entry wrote an ownership manifest"
    );
    assert!(
        !temp.state_home().join("omp-profile/registry.json").exists(),
        "absolute package.json extension entry registered an install"
    );
}

#[test]
fn package_extension_discovery_helper_only_nested_source_dry_runs() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    let source = local_profile_source(
        &temp,
        "local: package\n",
        &[("extensions/lib/helper.ts", b"export const helper = true;\n")],
    );

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "helper-only-extension-source", "--dry-run"],
    );

    assert_success(&dry_run);
    assert!(
        !agent_dir.exists(),
        "dry-run created the destination agent directory"
    );
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state for helper-only extension source"
    );
}

#[test]
fn package_extension_discovery_update_rejects_new_entrypoint_before_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source_with_version(
        &temp,
        "local: package\n",
        &[("payload.txt", b"installed payload\n")],
        "1.0.0",
    );
    let install_id = "update-adds-undeclared-extension";

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    let profile_dir = source.join("profiles").join(PROFILE);
    fs::write(
        profile_dir.join("config.yml"),
        format!(
            "name: {PROFILE}\nversion: 1.0.1\ndescription: installer fixture\ninstallable: true\n"
        ),
    )
    .expect("failed to bump fixture profile version");
    let added_entrypoint = profile_dir.join("agent/extensions/new-hook.ts");
    fs::create_dir_all(
        added_entrypoint
            .parent()
            .expect("entrypoint path has no parent"),
    )
    .expect("failed to create package extensions directory");
    fs::write(&added_entrypoint, b"export default true;\n")
        .expect("failed to add undeclared package extension entrypoint");

    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());
    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", install_id]);
    let diagnostic = output_text(&updated);

    assert!(
        !updated.status.success(),
        "update accepted a newly added undeclared package extension entrypoint:\n{diagnostic}"
    );
    assert!(
        diagnostic.contains("extensions/new-hook.ts"),
        "diagnostic omitted the new package extension entrypoint:\n{diagnostic}"
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "failed extension update changed installed target files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "failed extension update changed installer state"
    );
}

#[test]
fn package_extensions_empty_list_accepts_no_extension_entrypoints() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    let source = local_profile_source(&temp, "extensions: []\n", &[]);

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "empty-extensions", "--dry-run"],
    );

    assert_success(&dry_run);
    assert!(
        !agent_dir.exists(),
        "dry-run created the destination agent directory"
    );
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state for an extension-free package"
    );
}

#[test]
fn package_extensions_ignored_gitignore_entrypoint_accepts_empty_list() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    let source = local_profile_source(
        &temp,
        "extensions: []\n",
        &[
            ("extensions/.gitignore", b"ignored.ts\n"),
            ("extensions/ignored.ts", b"export default true;\n"),
        ],
    );

    let dry_run = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "ignored-extension-gitignore", "--dry-run"],
    );

    assert_success(&dry_run);
    assert!(
        !agent_dir.exists(),
        "dry-run created the destination agent directory"
    );
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state for an ignored extension entrypoint"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_dry_run_reports_named_profile_and_resolved_path_without_writing() {
    let temp = TestDir::new();
    let target_profile = "extension-target";
    let home = temp.0.join("home");
    let default_agent_dir = home.join(".omp/agent");
    let other_agent_dir = home.join(".omp/profiles/other/agent");
    let target_agent_dir = home
        .join(".omp/profiles")
        .join(target_profile)
        .join("agent");
    fs::create_dir_all(&default_agent_dir).expect("failed to create global agent directory");
    fs::create_dir_all(&other_agent_dir).expect("failed to create other profile agent directory");
    let global_config = default_agent_dir.join("config.yml");
    let other_config = other_agent_dir.join("config.yml");
    let global_original = b"global: keep\n";
    let other_original = b"other-profile: keep\n";
    fs::write(&global_config, global_original).expect("failed to seed global config");
    fs::write(&other_config, other_original).expect("failed to seed other profile config");

    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/test-hook.ts\n",
        &[("extensions/test-hook.ts", b"export default true;\n")],
    );
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let expected_hook = target_agent_dir.join("extensions/test-hook.ts");
    let dry_run = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        target_profile,
        &target_agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_arg,
            "--target-profile",
            target_profile,
            "--install-id",
            "extension-target-install",
            "--dry-run",
        ],
    );
    assert_success(&dry_run);
    let plan = output_text(&dry_run);
    assert!(
        plan.contains(target_profile) && plan.contains(&target_agent_dir.display().to_string()),
        "dry-run omitted the selected named profile's target directory:\n{plan}"
    );
    assert!(
        plan.contains("test-hook.ts") && plan.contains(&expected_hook.display().to_string()),
        "dry-run omitted the copied hook or its resolved absolute target path:\n{plan}"
    );
    assert!(
        !target_agent_dir.exists(),
        "dry-run created the selected profile agent directory"
    );
    assert_eq!(
        fs::read(&global_config).expect("global config disappeared"),
        global_original,
        "dry-run changed the global config"
    );
    assert_eq!(
        fs::read(&other_config).expect("other profile config disappeared"),
        other_original,
        "dry-run changed another named profile config"
    );
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_install_only_changes_selected_named_profile() {
    let temp = TestDir::new();
    let target_profile = "extension-target";
    let home = temp.0.join("home");
    let default_agent_dir = home.join(".omp/agent");
    let other_agent_dir = home.join(".omp/profiles/other/agent");
    let target_agent_dir = home
        .join(".omp/profiles")
        .join(target_profile)
        .join("agent");
    fs::create_dir_all(&default_agent_dir).expect("failed to create global agent directory");
    fs::create_dir_all(&other_agent_dir).expect("failed to create other profile agent directory");
    let global_config = default_agent_dir.join("config.yml");
    let other_config = other_agent_dir.join("config.yml");
    let global_original = b"global: keep\n";
    let other_original = b"other-profile: keep\n";
    fs::write(&global_config, global_original).expect("failed to seed global config");
    fs::write(&other_config, other_original).expect("failed to seed other profile config");

    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/test-hook.ts\n  - /opt/omp/absolute-hook.ts\n",
        &[("extensions/test-hook.ts", b"export default true;\n")],
    );
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let install_id = "extension-target-install";
    let expected_hook = target_agent_dir.join("extensions/test-hook.ts");
    let installed = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        target_profile,
        &target_agent_dir,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_arg,
            "--target-profile",
            target_profile,
            "--install-id",
            install_id,
        ],
    );
    assert_success(&installed);
    let target_config = fs::read_to_string(target_agent_dir.join("config.yml"))
        .expect("selected profile config is missing");
    assert!(
        target_config.contains(&expected_hook.display().to_string()),
        "selected profile config retained a package-relative hook path:\n{target_config}"
    );
    assert!(
        target_config.contains("/opt/omp/absolute-hook.ts"),
        "install changed the package's absolute hook path:\n{target_config}"
    );
    assert_eq!(
        fs::read(&expected_hook).expect("selected profile hook was not copied"),
        b"export default true;\n"
    );
    assert_eq!(
        fs::read(&global_config).expect("global config disappeared"),
        global_original,
        "install changed the global config instead of the selected profile"
    );
    assert_eq!(
        fs::read(&other_config).expect("other profile config disappeared"),
        other_original,
        "install changed another named profile config"
    );

    let registry: serde_json::Value = serde_json::from_slice(
        &fs::read(temp.state_home().join("omp-profile/registry.json"))
            .expect("install registry is missing"),
    )
    .expect("install registry is not valid JSON");
    assert_eq!(
        registry["aliases"][install_id]["target_profile"], target_profile,
        "install registered the package against a profile other than the selected target"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_leave_global_and_other_named_profiles_untouched() {
    let temp = TestDir::new();
    let target_profile = "extension-target";
    let home = temp.0.join("home");
    let global_agent = home.join(".omp/agent");
    let other_agent = home.join(".omp/profiles/other/agent");
    let target_agent = home
        .join(".omp/profiles")
        .join(target_profile)
        .join("agent");
    fs::create_dir_all(&global_agent).expect("failed to create global agent directory");
    fs::create_dir_all(&other_agent).expect("failed to create other profile agent directory");
    let global_config = global_agent.join("config.yml");
    let other_config = other_agent.join("config.yml");
    let global_original = b"global: preserve\n";
    let other_original = b"other-profile: preserve\n";
    fs::write(&global_config, global_original).expect("failed to seed global config");
    fs::write(&other_config, other_original).expect("failed to seed other profile config");

    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/test-hook.ts\n",
        &[("extensions/test-hook.ts", b"hook\n")],
    );
    let source_arg = source.to_str().expect("source path is not UTF-8");
    let installed = run_cli_with_fake_omp(
        &temp,
        &global_agent,
        target_profile,
        &target_agent,
        &[
            "install",
            "--profile",
            PROFILE,
            "--source",
            source_arg,
            "--target-profile",
            target_profile,
            "--install-id",
            "extension-isolation",
        ],
    );
    assert_success(&installed);
    assert!(
        target_agent.join("config.yml").is_file(),
        "install did not write the selected profile config"
    );
    assert_eq!(
        fs::read(&global_config).expect("global config disappeared"),
        global_original,
        "install changed the global config"
    );
    assert_eq!(
        fs::read(&other_config).expect("other profile config disappeared"),
        other_original,
        "install changed another named profile config"
    );
}

#[test]
fn package_extensions_merge_and_repeated_updates_are_idempotent() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(
        &config,
        "extensions:\n  - /opt/omp/user-hook.ts\n  - /opt/omp/second-user-hook.ts\nlocal: preserve\n",
    )
    .expect("failed to seed existing profile config");
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/test-hook.ts\n  - /opt/omp/package-absolute-hook.ts\n",
        &[("extensions/test-hook.ts", b"export default true;\n")],
    );
    let expected_hook = agent_dir.join("extensions/test-hook.ts");

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "extension-merge", "--config-merge"],
    );
    assert_success(&installed);
    for _ in 0..2 {
        let updated = run_cli_without_agent_dir(
            &temp,
            &[
                "update",
                "--install-id",
                "extension-merge",
                "--config-merge",
            ],
        );
        assert_success(&updated);
    }

    let merged = fs::read_to_string(&config).expect("merged profile config is missing");
    let resolved_hook = expected_hook.display().to_string();
    assert_eq!(
        merged.matches(&resolved_hook).count(),
        1,
        "merge or update duplicated the package hook path:\n{merged}"
    );
    for preserved in [
        "/opt/omp/user-hook.ts",
        "/opt/omp/second-user-hook.ts",
        "/opt/omp/package-absolute-hook.ts",
        "local: preserve",
    ] {
        assert!(
            merged.contains(preserved),
            "merge or update dropped existing entry {preserved:?}:\n{merged}"
        );
    }
    assert!(
        !merged.contains("./extensions/test-hook.ts"),
        "merged config retained the package-relative hook path:\n{merged}"
    );
}

#[test]
fn package_extensions_preserve_candidate_and_update_contract() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create candidate agent directory");
    let active_config = agent_dir.join("config.yml");
    let active_original = b"local: keep\n";
    fs::write(&active_config, active_original).expect("failed to seed active config");
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/first-hook.ts\n",
        &[("extensions/first-hook.ts", b"first hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let candidate = agent_dir.join("config.yml.new");
    let first_hook = agent_dir.join("extensions/first-hook.ts");

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "extension-candidate"],
    );
    assert_success(&installed);
    let initial_active =
        fs::read_to_string(&active_config).expect("active config disappeared after install");
    assert!(
        initial_active.contains("local: keep"),
        "install dropped the user's unrelated active config value:\n{initial_active}"
    );
    assert!(
        initial_active.contains(&first_hook.display().to_string()),
        "install did not register the resolved first hook in active config:\n{initial_active}"
    );
    assert!(
        !initial_active.contains("./extensions/first-hook.ts"),
        "active config retained a package-relative hook path:\n{initial_active}"
    );
    let initial_candidate =
        fs::read_to_string(&candidate).expect("candidate install omitted config.yml.new");

    fs::write(
        source_agent.join("config.yml"),
        "extensions:\n  - ./extensions/updated-hook.ts\n",
    )
    .expect("failed to update package config");
    fs::write(
        source_agent.join("extensions/updated-hook.ts"),
        b"updated hook\n",
    )
    .expect("failed to add updated package hook");
    fs::remove_file(source_agent.join("extensions/first-hook.ts"))
        .expect("failed to remove replaced package hook");
    let updated =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "extension-candidate"]);
    assert_success(&updated);
    let updated_hook = agent_dir.join("extensions/updated-hook.ts");
    let updated_candidate = fs::read_to_string(&candidate).expect("update removed config.yml.new");

    assert!(
        initial_candidate.contains(&first_hook.display().to_string()),
        "initial candidate retained a package-relative hook path:\n{initial_candidate}"
    );
    assert!(
        updated_candidate.contains(&updated_hook.display().to_string()),
        "update did not refresh the candidate with the resolved hook path:\n{updated_candidate}"
    );
    let updated_active =
        fs::read_to_string(&active_config).expect("active config disappeared after update");
    assert!(
        updated_active.contains("local: keep"),
        "update dropped the user's unrelated active config value:\n{updated_active}"
    );
    assert!(
        !updated_active.contains(&first_hook.display().to_string()),
        "update retained the old package-owned hook:\n{updated_active}"
    );
    assert!(
        updated_active.contains(&updated_hook.display().to_string()),
        "update did not register the resolved updated hook in active config:\n{updated_active}"
    );
    assert!(
        !updated_active.contains("./extensions/updated-hook.ts"),
        "updated active config retained a package-relative hook path:\n{updated_active}"
    );
}

fn assert_package_extension_path_rejected(
    extension_path: &str,
    setup: impl FnOnce(&TestDir, &Path),
) {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("destination-agent");
    fs::create_dir_all(&agent_dir).expect("failed to create destination agent directory");
    fs::write(agent_dir.join("config.yml"), b"local: unchanged\n")
        .expect("failed to seed destination config");
    fs::write(agent_dir.join("local.txt"), b"keep me\n").expect("failed to seed destination file");
    let source = local_profile_source(&temp, &format!("extensions:\n  - {extension_path}\n"), &[]);
    let package_agent = source.join("profiles").join(PROFILE).join("agent");
    setup(&temp, &package_agent);
    let target_before = file_snapshot(&agent_dir);
    let state_before = file_snapshot(&temp.state_home());

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "invalid-extension", "--config-merge"],
    );
    assert!(
        !installed.status.success(),
        "installer accepted invalid package extension path {extension_path:?}:\n{}",
        output_text(&installed)
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "invalid package extension path changed destination files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "invalid package extension path changed installer state"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "invalid package extension path wrote an ownership manifest"
    );
    assert!(
        !temp.state_home().join("omp-profile/registry.json").exists(),
        "invalid package extension path registered an install"
    );
}

#[test]
fn package_extensions_reject_traversal_before_mutation() {
    assert_package_extension_path_rejected("../outside-hook.ts", |_, package_agent| {
        fs::write(
            package_agent
                .parent()
                .expect("package agent has no profile parent")
                .join("outside-hook.ts"),
            b"outside package agent\n",
        )
        .expect("failed to create traversal target");
    });
}

#[test]
fn package_extensions_reject_missing_paths_before_mutation() {
    assert_package_extension_path_rejected("./extensions/missing-hook.ts", |_, _| {});
}

#[cfg(unix)]
#[test]
fn package_extensions_reject_symlink_paths_before_mutation() {
    assert_package_extension_path_rejected("./extensions/linked-hook.ts", |temp, package_agent| {
        let external_hook = temp.0.join("external-hook.ts");
        fs::write(&external_hook, b"outside package agent\n")
            .expect("failed to create external hook");
        let extension_dir = package_agent.join("extensions");
        fs::create_dir_all(&extension_dir).expect("failed to create package extensions directory");
        symlink(&external_hook, extension_dir.join("linked-hook.ts"))
            .expect("failed to create package extension symlink");
    });
}

#[cfg(unix)]
fn install_package_into_named_profile(
    temp: &TestDir,
    default_agent_dir: &Path,
    profile_name: &str,
    profile_agent_dir: &Path,
    source: &Path,
    install_id: &str,
    dry_run: bool,
) -> Output {
    let source = source.to_str().expect("local source path is not UTF-8");
    let mut args = vec![
        "install",
        "--profile",
        PROFILE,
        "--source",
        source,
        "--target-profile",
        profile_name,
        "--install-id",
        install_id,
    ];
    if dry_run {
        args.push("--dry-run");
    }
    run_cli_with_fake_omp(
        temp,
        default_agent_dir,
        profile_name,
        profile_agent_dir,
        &args,
    )
}

#[cfg(unix)]
#[test]
fn edited_config_extension_install_appends_only_owned_hook_and_keeps_candidate_keys() {
    let temp = TestDir::new();
    let profile_name = "extension-edited-target";
    let default_agent = temp.0.join("home/.omp/agent");
    let other_agent = temp.0.join("home/.omp/profiles/other/agent");
    let target_agent = temp
        .0
        .join("home/.omp/profiles")
        .join(profile_name)
        .join("agent");
    fs::create_dir_all(&default_agent).expect("failed to create global agent directory");
    fs::create_dir_all(&other_agent).expect("failed to create other profile agent directory");
    fs::create_dir_all(&target_agent).expect("failed to create selected profile directory");
    let global_config = default_agent.join("config.yml");
    let other_config = other_agent.join("config.yml");
    let active_config = target_agent.join("config.yml");
    let global_original = b"global_setting: preserve\n";
    let other_original = b"other_profile_setting: preserve\n";
    let active_original = b"# user comment\nuser_setting: keep\nextensions:\n  - /user/first-hook.ts\n  - /user/second-hook.ts\n";
    fs::write(&global_config, global_original).expect("failed to seed global config");
    fs::write(&other_config, other_original).expect("failed to seed other profile config");
    fs::write(&active_config, active_original).expect("failed to seed selected profile config");

    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/package-hook.ts\npackage_setting: candidate-only\n",
        &[("extensions/package-hook.ts", b"package hook\n")],
    );
    let expected_hook = target_agent.join("extensions/package-hook.ts");
    let installed = install_package_into_named_profile(
        &temp,
        &default_agent,
        profile_name,
        &target_agent,
        &source,
        "edited-extension-profile",
        false,
    );
    assert_success(&installed);

    let active = fs::read_to_string(&active_config).expect("active config is missing");
    for preserved in [
        "# user comment",
        "user_setting: keep",
        "/user/first-hook.ts",
        "/user/second-hook.ts",
    ] {
        assert!(
            active.contains(preserved),
            "install dropped existing active config value {preserved:?}:\n{active}"
        );
    }
    let resolved = expected_hook.display().to_string();
    assert_eq!(
        active.matches(&resolved).count(),
        1,
        "install did not append exactly one resolved package hook:\n{active}"
    );
    assert!(
        !active.contains("./extensions/package-hook.ts"),
        "active config retained a package-relative hook path:\n{active}"
    );
    assert!(
        !active.contains("package_setting:"),
        "install copied an unrelated package key into the user-edited active config:\n{active}"
    );

    let candidate = fs::read_to_string(target_agent.join("config.yml.new"))
        .expect("install did not publish the package config candidate");
    assert!(
        candidate.contains("package_setting: candidate-only"),
        "candidate omitted the package's unrelated config key:\n{candidate}"
    );
    assert!(
        candidate.contains(&resolved),
        "candidate did not use the resolved package hook path:\n{candidate}"
    );
    assert_eq!(fs::read(&global_config).unwrap(), global_original);
    assert_eq!(fs::read(&other_config).unwrap(), other_original);

    let backed_up_configs = files_under(&temp.state_home())
        .into_iter()
        .filter(|path| {
            path.to_string_lossy().contains("backups")
                && path.file_name().is_some_and(|name| name == "config.yml")
        })
        .collect::<Vec<_>>();
    assert!(
        backed_up_configs
            .iter()
            .any(|path| fs::read(path).is_ok_and(|bytes| bytes == active_original)),
        "install did not retain the pre-edit active config in its backup"
    );
}

#[cfg(unix)]
#[test]
fn remove_cleans_owned_package_hook_from_edited_named_profile_config() {
    let temp = TestDir::new();
    let profile_name = "extension-remove-target";
    let install_id = "edited-extension-remove";
    let default_agent = temp.0.join("home/.omp/agent");
    let other_agent = temp.0.join("home/.omp/profiles/other/agent");
    let target_agent = temp
        .0
        .join("home/.omp/profiles")
        .join(profile_name)
        .join("agent");
    fs::create_dir_all(&default_agent).expect("failed to create global agent directory");
    fs::create_dir_all(&other_agent).expect("failed to create other profile agent directory");
    fs::create_dir_all(&target_agent).expect("failed to create selected profile directory");
    let global_config = default_agent.join("config.yml");
    let other_config = other_agent.join("config.yml");
    let active_config = target_agent.join("config.yml");
    fs::write(&global_config, b"global_setting: keep\n").expect("failed to seed global config");
    fs::write(&other_config, b"other_profile_setting: keep\n")
        .expect("failed to seed other profile config");
    fs::write(
        &active_config,
        b"# user config\nuser_setting: keep\nextensions:\n  - /user/first-hook.ts\n  - /user/second-hook.ts\n",
    )
    .expect("failed to seed selected profile config");
    let global_before = file_snapshot(&default_agent);
    let other_before = file_snapshot(&other_agent);

    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/remove-hook.ts\n",
        &[("extensions/remove-hook.ts", b"package hook\n")],
    );
    let package_hook = target_agent.join("extensions/remove-hook.ts");
    let installed = install_package_into_named_profile(
        &temp,
        &default_agent,
        profile_name,
        &target_agent,
        &source,
        install_id,
        false,
    );
    assert_success(&installed);
    let after_install =
        fs::read_to_string(&active_config).expect("active config disappeared after install");
    assert!(
        after_install.contains(&package_hook.display().to_string()),
        "install did not register the package hook in active config:\n{after_install}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-owned active config");
    assert!(
        !after_remove.contains(&package_hook.display().to_string()),
        "remove retained the package-owned hook registration:\n{after_remove}"
    );
    for preserved in [
        "# user config",
        "user_setting: keep",
        "/user/first-hook.ts",
        "/user/second-hook.ts",
    ] {
        assert!(
            after_remove.contains(preserved),
            "remove dropped user-owned config value {preserved:?}:\n{after_remove}"
        );
    }
    assert_eq!(
        file_snapshot(&default_agent),
        global_before,
        "install or remove changed global profile data"
    );
    assert_eq!(
        file_snapshot(&other_agent),
        other_before,
        "install or remove changed another named profile's data"
    );
}

#[cfg(unix)]
#[test]
fn edited_config_extension_update_replaces_only_the_owned_hook() {
    let temp = TestDir::new();
    let profile_name = "extension-update-target";
    let default_agent = temp.0.join("home/.omp/agent");
    let target_agent = temp
        .0
        .join("home/.omp/profiles")
        .join(profile_name)
        .join("agent");
    fs::create_dir_all(&default_agent).expect("failed to create global agent directory");
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/old-hook.ts\n",
        &[("extensions/old-hook.ts", b"old hook\n")],
    );
    let old_hook = target_agent.join("extensions/old-hook.ts");
    let first_install = install_package_into_named_profile(
        &temp,
        &default_agent,
        profile_name,
        &target_agent,
        &source,
        "edited-extension-update",
        false,
    );
    assert_success(&first_install);

    let active_config = target_agent.join("config.yml");
    let user_edit = format!(
        "# local edits\nuser_setting: keep\nextensions:\n  - {}\n  - /user/first-hook.ts\n  - /user/second-hook.ts\n",
        old_hook.display()
    );
    fs::write(&active_config, user_edit).expect("failed to add user extension entries");
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    fs::write(
        source_agent.join("config.yml"),
        "extensions:\n  - ./extensions/new-hook.ts\npackage_setting: updated-candidate\n",
    )
    .expect("failed to update package config");
    fs::write(source_agent.join("extensions/new-hook.ts"), b"new hook\n")
        .expect("failed to add updated package hook");
    fs::remove_file(source_agent.join("extensions/old-hook.ts"))
        .expect("failed to remove replaced package hook");

    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", "edited-extension-update"],
    );
    assert_success(&updated);
    let active = fs::read_to_string(&active_config).expect("active config is missing");
    let new_hook = target_agent.join("extensions/new-hook.ts");
    let resolved_new_hook = new_hook.display().to_string();
    assert!(
        !active.contains(&old_hook.display().to_string()),
        "update retained the old metadata-owned package hook:\n{active}"
    );
    assert_eq!(
        active.matches(&resolved_new_hook).count(),
        1,
        "update did not register exactly one new resolved package hook:\n{active}"
    );
    for preserved in [
        "# local edits",
        "user_setting: keep",
        "/user/first-hook.ts",
        "/user/second-hook.ts",
    ] {
        assert!(
            active.contains(preserved),
            "update dropped user-owned config value {preserved:?}:\n{active}"
        );
    }
}

#[cfg(unix)]
fn assert_named_extension_install_refused(
    target_config: &[u8],
    package_config: &str,
    install_id: &str,
) {
    let temp = TestDir::new();
    let profile_name = "extension-invalid-target";
    let default_agent = temp.0.join("home/.omp/agent");
    let target_agent = temp
        .0
        .join("home/.omp/profiles")
        .join(profile_name)
        .join("agent");
    fs::create_dir_all(&default_agent).expect("failed to create global agent directory");
    fs::create_dir_all(&target_agent).expect("failed to create selected profile directory");
    let active_config = target_agent.join("config.yml");
    fs::write(&active_config, target_config).expect("failed to seed selected profile config");
    let source = local_profile_source(
        &temp,
        package_config,
        &[("extensions/valid-hook.ts", b"hook\n")],
    );
    let target_before = file_snapshot(&target_agent);
    let state_before = file_snapshot(&temp.state_home());

    let installed = install_package_into_named_profile(
        &temp,
        &default_agent,
        profile_name,
        &target_agent,
        &source,
        install_id,
        false,
    );
    assert!(
        !installed.status.success(),
        "installer accepted malformed config or invalid extension shape:\n{}",
        output_text(&installed)
    );
    assert_eq!(
        fs::read(&active_config).expect("active config disappeared"),
        target_config,
        "refused install changed the active config bytes"
    );
    assert_eq!(
        file_snapshot(&target_agent),
        target_before,
        "refused install changed selected profile files"
    );
    assert_eq!(
        file_snapshot(&temp.state_home()),
        state_before,
        "refused install changed installer state"
    );
}

#[cfg(unix)]
#[test]
fn edited_config_extension_rejects_malformed_target_yaml_without_mutation() {
    assert_named_extension_install_refused(
        b"extensions:\n  - /user/hook.ts\nsettings: [unterminated\n",
        "extensions:\n  - ./extensions/valid-hook.ts\n",
        "malformed-target-config",
    );
}

#[cfg(unix)]
#[test]
fn edited_config_extension_rejects_invalid_package_extension_shapes_without_mutation() {
    for (index, package_config) in [
        "extensions: /not-a-sequence.ts\n",
        "extensions:\n  - 42\n",
        "extensions:\n  nested: true\n",
    ]
    .into_iter()
    .enumerate()
    {
        assert_named_extension_install_refused(
            b"user_setting: unchanged\nextensions:\n  - /user/hook.ts\n",
            package_config,
            &format!("invalid-package-extension-shape-{index}"),
        );
    }
}

#[cfg(unix)]
#[test]
fn edited_config_extension_rejects_mixed_type_active_extensions_without_mutation() {
    assert_named_extension_install_refused(
        b"user_setting: unchanged\nextensions:\n  - /user/hook.ts\n  - 42\n",
        "extensions:\n  - ./extensions/valid-hook.ts\n",
        "invalid-active-extension-shape",
    );
}

#[cfg(unix)]
#[test]
fn edited_config_extension_dry_run_reports_minimal_backup_plan_without_writes() {
    let temp = TestDir::new();
    let profile_name = "extension-dry-run-target";
    let default_agent = temp.0.join("home/.omp/agent");
    let other_agent = temp.0.join("home/.omp/profiles/other/agent");
    let target_agent = temp
        .0
        .join("home/.omp/profiles")
        .join(profile_name)
        .join("agent");
    fs::create_dir_all(&default_agent).expect("failed to create global agent directory");
    fs::create_dir_all(&other_agent).expect("failed to create other profile agent directory");
    fs::create_dir_all(&target_agent).expect("failed to create selected profile directory");
    let global_config = default_agent.join("config.yml");
    let other_config = other_agent.join("config.yml");
    let active_config = target_agent.join("config.yml");
    let global_original = b"global_setting: unchanged\n";
    let other_original = b"other_profile_setting: unchanged\n";
    let active_original = b"user_setting: keep\nextensions:\n  - /user/existing-hook.ts\n";
    fs::write(&global_config, global_original).expect("failed to seed global config");
    fs::write(&other_config, other_original).expect("failed to seed other profile config");
    fs::write(&active_config, active_original).expect("failed to seed selected profile config");
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/dry-hook.ts\npackage_only: do-not-activate\n",
        &[("extensions/dry-hook.ts", b"dry-run hook\n")],
    );
    let expected_hook = target_agent.join("extensions/dry-hook.ts");
    let target_before = file_snapshot(&target_agent);
    let state_before = file_snapshot(&temp.state_home());

    let planned = install_package_into_named_profile(
        &temp,
        &default_agent,
        profile_name,
        &target_agent,
        &source,
        "edited-extension-dry-run",
        true,
    );
    assert_success(&planned);
    let plan = output_text(&planned);
    let target_agent_display = target_agent.display().to_string();
    let active_config_display = active_config.display().to_string();
    let expected_hook_display = expected_hook.display().to_string();
    for expected in [
        profile_name,
        target_agent_display.as_str(),
        active_config_display.as_str(),
        expected_hook_display.as_str(),
        "user_setting: keep",
        "/user/existing-hook.ts",
    ] {
        assert!(
            plan.contains(expected),
            "dry-run omitted {expected:?} from the selected profile change plan:\n{plan}"
        );
    }
    let active_update = format!(
        "would update: {active_config_display} (target profile '{profile_name}'; backup before writing)"
    );
    assert!(
        plan.contains(&active_update),
        "dry-run did not identify the active config extension edit:\n{plan}"
    );
    assert!(
        plan.contains(&format!("+   - {expected_hook_display}")),
        "dry-run omitted the extension addition from the active-config diff:\n{plan}"
    );
    assert!(
        !plan.contains("package_only:"),
        "dry-run included an unrelated package setting instead of the minimal config change:\n{plan}"
    );
    assert!(
        plan.to_lowercase().contains("backup"),
        "dry-run did not describe the active config backup action:\n{plan}"
    );
    assert_eq!(file_snapshot(&target_agent), target_before);
    assert_eq!(file_snapshot(&temp.state_home()), state_before);
    assert_eq!(fs::read(&global_config).unwrap(), global_original);
    assert_eq!(fs::read(&other_config).unwrap(), other_original);
    assert!(
        !target_agent.join("config.yml.new").exists(),
        "dry-run published a config candidate"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_ownership_candidate_to_merge_update_and_remove_preserves_user_entries() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(
        &active_config,
        "# user config\nuser_setting: keep\nextensions:\n  - /user/user-hook.ts\n",
    )
    .expect("failed to seed active config");
    let install_id = "candidate-merge-extension-ownership";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/old-hook.ts\n",
        &[("extensions/old-hook.ts", b"old package hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let old_hook = agent_dir.join("extensions/old-hook.ts");
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    assert!(
        fs::read_to_string(&active_config)
            .expect("active config disappeared after candidate install")
            .contains(&old_hook.display().to_string()),
        "candidate install did not register its package hook"
    );

    fs::write(
        source_agent.join("config.yml"),
        "extensions:\n  - ./extensions/new-hook.ts\n",
    )
    .expect("failed to update package config");
    fs::remove_file(source_agent.join("extensions/old-hook.ts"))
        .expect("failed to drop old package hook");
    fs::write(
        source_agent.join("extensions/new-hook.ts"),
        b"new package hook\n",
    )
    .expect("failed to add new package hook");
    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&updated);

    let after_update =
        fs::read_to_string(&active_config).expect("active config disappeared after merge update");
    let new_hook = agent_dir.join("extensions/new-hook.ts");
    assert!(
        !after_update.contains(&old_hook.display().to_string()),
        "merge update left a dangling registration for the package's dropped hook:\n{after_update}"
    );
    assert!(
        after_update.contains(&new_hook.display().to_string()),
        "merge update omitted the new package hook:\n{after_update}"
    );
    for preserved in ["# user config", "user_setting: keep", "/user/user-hook.ts"] {
        assert!(
            after_update.contains(preserved),
            "merge update dropped user-owned config value {preserved:?}:\n{after_update}"
        );
    }

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-owned active config");
    for package_hook in [&old_hook, &new_hook] {
        assert!(
            !after_remove.contains(&package_hook.display().to_string()),
            "remove retained a package-owned hook registration:\n{after_remove}"
        );
    }
    for preserved in ["# user config", "user_setting: keep", "/user/user-hook.ts"] {
        assert!(
            after_remove.contains(preserved),
            "remove dropped user-owned config value {preserved:?}:\n{after_remove}"
        );
    }
    assert!(
        !new_hook.exists(),
        "remove retained the package-owned hook file"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_ownership_remove_preserves_duplicate_user_registration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(
        &active_config,
        "user_setting: keep\nextensions:\n  - /user/independent-hook.ts\n",
    )
    .expect("failed to seed active config");
    let install_id = "duplicate-extension-ownership";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/shared-hook.ts\n",
        &[("extensions/shared-hook.ts", b"shared package hook\n")],
    );
    let package_hook = agent_dir.join("extensions/shared-hook.ts");
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    let active = fs::read_to_string(&active_config).expect("active config is missing");
    fs::write(
        &active_config,
        format!("{active}  - {}\n", package_hook.display()),
    )
    .expect("failed to add a user-owned duplicate registration");
    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);

    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-owned active config");
    assert_eq!(
        after_remove
            .matches(&package_hook.display().to_string())
            .count(),
        1,
        "remove did not preserve the duplicate registration added by the user:\n{after_remove}"
    );
    assert!(
        after_remove.contains("/user/independent-hook.ts"),
        "remove dropped an unrelated user-owned extension:\n{after_remove}"
    );
    assert!(
        !package_hook.exists(),
        "remove retained the package-owned hook file"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_ownership_malformed_manifest_fails_closed_for_update_and_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let install_id = "malformed-extension-ownership";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/owned-hook.ts\n",
        &[("extensions/owned-hook.ts", b"owned package hook\n")],
    );
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    let manifest_file = manifest_path(&temp, &agent_dir);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_file).expect("ownership manifest is missing"))
            .expect("ownership manifest is invalid JSON");
    let owned_hook = manifest["config_extensions"][0]
        .as_str()
        .expect("install did not record its extension ownership")
        .to_string();
    manifest["config_extensions"] = serde_json::json!([owned_hook, 42]);
    fs::write(
        &manifest_file,
        serde_json::to_vec_pretty(&manifest).expect("failed to serialize malformed manifest"),
    )
    .expect("failed to corrupt extension ownership metadata");
    fs::write(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        "setting: updated\nextensions:\n  - ./extensions/owned-hook.ts\n",
    )
    .expect("failed to make the package config updateable");
    let target_before = file_snapshot(&agent_dir);
    let manifest_before = fs::read(&manifest_file).expect("ownership manifest disappeared");

    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", install_id]);
    assert!(
        !updated.status.success(),
        "update accepted malformed config_extensions metadata:\n{}",
        output_text(&updated)
    );
    assert!(
        output_text(&updated).contains("config_extensions"),
        "update refusal did not identify malformed extension ownership:\n{}",
        output_text(&updated)
    );
    assert_eq!(file_snapshot(&agent_dir), target_before);
    assert_eq!(
        fs::read(&manifest_file).expect("update removed the ownership manifest"),
        manifest_before
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert!(
        !removed.status.success(),
        "remove silently accepted and discarded malformed config_extensions metadata:\n{}",
        output_text(&removed)
    );
    assert_eq!(
        file_snapshot(&agent_dir),
        target_before,
        "refused remove changed target files"
    );
    assert_eq!(
        fs::read(&manifest_file).expect("refused remove removed the ownership manifest"),
        manifest_before,
        "refused remove changed ownership records"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_ownership_candidate_replace_remove_does_not_restore_dangling_path() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(
        &active_config,
        "# user config\nuser_setting: keep\nextensions:\n  - /user/user-hook.ts\n",
    )
    .expect("failed to seed active config");
    let install_id = "candidate-replace-extension-ownership";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/replaced-hook.ts\n",
        &[("extensions/replaced-hook.ts", b"replaced package hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let package_hook = agent_dir.join("extensions/replaced-hook.ts");
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    assert!(
        fs::read_to_string(&active_config)
            .expect("active config disappeared after candidate install")
            .contains(&package_hook.display().to_string()),
        "candidate install did not register its package hook"
    );

    fs::write(
        source_agent.join("config.yml"),
        "replacement: package-value\n",
    )
    .expect("failed to update package config");
    fs::remove_file(source_agent.join("extensions/replaced-hook.ts"))
        .expect("failed to drop package hook");
    let replaced = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-replace"],
    );
    assert_success(&replaced);
    let replacement =
        fs::read_to_string(&active_config).expect("replace update removed the active config");
    assert!(
        replacement.contains("replacement: package-value"),
        "replace update did not install the new package config:\n{replacement}"
    );
    assert!(
        !replacement.contains(&package_hook.display().to_string()),
        "replace update retained the old candidate-owned registration:\n{replacement}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-owned active config");
    assert!(
        !after_remove.contains(&package_hook.display().to_string()),
        "remove restored a dangling registration from the candidate-era config:\n{after_remove}"
    );
    for preserved in ["# user config", "user_setting: keep", "/user/user-hook.ts"] {
        assert!(
            after_remove.contains(preserved),
            "remove failed to preserve pre-existing config value {preserved:?}:\n{after_remove}"
        );
    }
    assert!(
        !package_hook.exists(),
        "remove retained the package-owned hook file"
    );
}
#[cfg(unix)]
#[test]
fn config_extension_regression_legacy_replace_backup_survives_candidate_update() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let install_id = "legacy-replace-backup-extension";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/legacy-hook.ts\n",
        &[("extensions/legacy-hook.ts", b"legacy package hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let hook_path = agent_dir
        .join("extensions/legacy-hook.ts")
        .display()
        .to_string();

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    let candidate_active =
        fs::read_to_string(&active_config).expect("candidate install removed active config");
    assert_eq!(
        candidate_active.matches(&hook_path).count(),
        1,
        "candidate install did not add exactly one package extension occurrence:\n{candidate_active}"
    );
    // This identical entry belongs to the user and must survive the later
    // replacement restore, while the candidate-added occurrence is scrubbed.
    fs::write(
        &active_config,
        format!(
            "user_setting: {{}}\nuser_other_setting: keep\n{candidate_active}  - {hook_path}\n"
        ),
    )
    .expect("failed to add a user-owned duplicate registration");

    fs::write(
        source_agent.join("config.yml"),
        "replacement_setting: package\n",
    )
    .expect("failed to drop the package extension from replacement config");
    fs::remove_file(source_agent.join("extensions/legacy-hook.ts"))
        .expect("failed to remove dropped package extension");
    let replaced = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-replace"],
    );
    assert_success(&replaced);
    let replacement =
        fs::read_to_string(&active_config).expect("replace update removed the active config");
    assert!(
        !replacement.contains(&hook_path),
        "replace update retained the dropped package extension:\n{replacement}"
    );

    // Recreate the parent-commit manifest: backup_text and the combined
    // ownership record exist, but config_replace.backup_extensions does not.
    let manifest_file = manifest_path(&temp, &agent_dir);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_file).expect("manifest is missing"))
            .expect("manifest is invalid JSON");
    manifest["config_replace"]
        .as_object_mut()
        .expect("replace update did not record its backup")
        .remove("backup_extensions");
    manifest["config_extensions"] = serde_json::json!([hook_path]);
    fs::write(
        &manifest_file,
        serde_json::to_vec_pretty(&manifest).expect("failed to serialize legacy manifest"),
    )
    .expect("failed to write legacy manifest");

    // The replacement is temporarily edited, so its legacy backup ownership
    // cannot yet be derived by the candidate update.
    let edited_replacement = format!("{replacement}user_edit: temporary\n");
    fs::write(&active_config, &edited_replacement)
        .expect("failed to temporarily edit the active replacement");

    fs::write(
        source_agent.join("config.yml"),
        "replacement_setting: updated\n",
    )
    .expect("failed to update replacement config");
    let updated = run_cli_without_agent_dir(&temp, &["update", "--install-id", install_id]);
    assert_success(&updated);
    let after_update =
        fs::read_to_string(&active_config).expect("candidate update removed active config");
    assert!(
        after_update.contains("replacement_setting: package"),
        "candidate update changed the active replacement:\n{after_update}"
    );
    assert_eq!(
        after_update, edited_replacement,
        "candidate update overwrote the temporarily edited replacement"
    );
    let candidate = fs::read_to_string(agent_dir.join("config.yml.new"))
        .expect("candidate update did not publish the updated config");
    assert!(
        candidate.contains("replacement_setting: updated"),
        "candidate does not contain the updated package config:\n{candidate}"
    );
    let migrated: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_file).expect("update removed manifest"))
            .expect("updated manifest is invalid JSON");
    assert!(
        migrated
            .get("config_extensions")
            .is_none_or(|owned| owned == &serde_json::json!([])),
        "candidate update should leave active-only extension ownership empty: {}",
        migrated
            .get("config_extensions")
            .unwrap_or(&serde_json::Value::Null)
    );
    assert_eq!(
        migrated["config_replace"]["backup_extensions_pending"],
        serde_json::json!([hook_path]),
        "candidate update should retain legacy ownership as pending while replacement restoration is ineligible"
    );
    assert!(
        migrated["config_replace"]
            .get("backup_extensions")
            .is_none(),
        "candidate update derived backup ownership before replacement restoration was eligible"
    );

    let backup = migrated["config_replace"]["backup_text"]
        .as_str()
        .expect("candidate update dropped the replacement backup");
    assert!(
        backup.contains("user_setting: {}"),
        "fixture's user-added empty-map setting was not retained in the replacement backup:\n{backup}"
    );

    assert_eq!(
        backup.matches(&hook_path).count(),
        2,
        "legacy backup no longer contains both the package and user occurrences:\n{backup}"
    );

    // Restore the exact replacement bytes so removal can derive the legacy
    // backup ownership from the recorded replacement hash.
    fs::write(&active_config, replacement.as_bytes())
        .expect("failed to restore the exact replacement config");

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove did not restore the prior config");
    assert_eq!(
        after_remove.matches(&hook_path).count(),
        1,
        "remove must scrub the candidate-owned backup occurrence while preserving the identical user registration:\n{after_remove}"
    );
    assert!(
        after_remove.contains("user_setting: {}"),
        "remove dropped the user's empty-map setting:\n{after_remove}"
    );
    assert!(
        after_remove.contains("user_other_setting: keep"),
        "remove dropped an unrelated user setting:\n{after_remove}"
    );
}
#[cfg(unix)]
#[test]
fn config_extension_regression_legacy_duplicate_declaration_preserves_user_registration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_hook = temp.0.join("user-owned-absolute-hook.ts");
    fs::write(&user_hook, b"user-owned hook\n").expect("failed to create user-owned hook");
    let hook_path = user_hook.display().to_string();
    fs::write(
        &active_config,
        format!("user_setting: keep\nextensions:\n  - {hook_path}\n"),
    )
    .expect("failed to seed the existing user registration");
    let source = local_profile_source(
        &temp,
        &format!("extensions:\n  - {hook_path}\n  - {hook_path}\n"),
        &[],
    );
    let install_id = "legacy-deduplicated-extension";
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&installed);
    let active = fs::read_to_string(&active_config).expect("merge install removed active config");
    assert_eq!(
        active.matches(&hook_path).count(),
        1,
        "merge install changed the pre-existing single user registration:\n{active}"
    );

    // Older merge manifests stored the full package list in `installed`,
    // even though registration had deduplicated against the user's entry.
    let manifest_file = manifest_path(&temp, &agent_dir);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_file).expect("manifest is missing"))
            .expect("manifest is invalid JSON");
    manifest["config"] = serde_json::json!({
        "file_existed": true,
        "prior": {
            "[\"extensions\"]": { "value": [hook_path.clone()] }
        },
        "installed": {
            "[\"extensions\"]": { "value": [hook_path.clone(), hook_path.clone()] }
        }
    });
    manifest
        .as_object_mut()
        .expect("manifest is not an object")
        .remove("config_extensions");
    fs::write(
        &manifest_file,
        serde_json::to_vec_pretty(&manifest).expect("failed to serialize legacy manifest"),
    )
    .expect("failed to write legacy manifest");

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-owned config");
    assert_eq!(
        after_remove.matches(&hook_path).count(),
        1,
        "remove withdrew a registration that the deduplicating merge install never added:\n{after_remove}"
    );
    assert!(user_hook.is_file(), "remove deleted the user-owned hook");
}

#[cfg(unix)]
#[test]
fn config_extension_regression_created_config_preserves_user_comment_on_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let install_id = "created-config-comment-extension";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/comment-hook.ts\n",
        &[("extensions/comment-hook.ts", b"comment package hook\n")],
    );
    let hook_path = agent_dir
        .join("extensions/comment-hook.ts")
        .display()
        .to_string();
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    assert!(
        active_config.is_file(),
        "install did not create its extension-only active config"
    );
    fs::write(
        &active_config,
        format!("# user comment\nextensions:\n  - {hook_path}\n"),
    )
    .expect("failed to add a user comment to the created config");

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    assert!(
        active_config.is_file(),
        "remove deleted the installer-created config and its user comment"
    );
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-commented config");
    assert!(
        after_remove.contains("# user comment"),
        "remove dropped the user's comment:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(&hook_path),
        "remove retained the package-owned extension registration:\n{after_remove}"
    );
}
#[cfg(unix)]
#[test]
fn config_extension_regression_created_config_preserves_empty_mapping_on_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let install_id = "created-config-empty-mapping-extension";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/only-hook.ts\n",
        &[("extensions/only-hook.ts", b"package hook\n")],
    );
    let hook_path = agent_dir
        .join("extensions/only-hook.ts")
        .display()
        .to_string();

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    let candidate_config =
        fs::read_to_string(&active_config).expect("candidate install removed active config");
    assert_eq!(
        candidate_config.matches(&hook_path).count(),
        1,
        "candidate config should contain only one owned extension registration:\n{candidate_config}"
    );
    assert!(
        !candidate_config.contains("user_setting"),
        "candidate config unexpectedly contains the user-owned setting:\n{candidate_config}"
    );

    fs::write(
        &active_config,
        format!("user_setting: {{}}\nextensions:\n  - {hook_path}\n"),
    )
    .expect("failed to add the sole user-owned empty mapping");

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    assert!(
        active_config.is_file(),
        "remove deleted the active config containing a user-owned empty mapping"
    );
    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the user-owned active config");
    assert!(
        after_remove.contains("user_setting: {}"),
        "remove dropped the user's empty mapping:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(&hook_path),
        "remove retained the package-owned extension registration:\n{after_remove}"
    );
}

#[cfg(unix)]
#[test]
fn config_extension_regression_replace_backup_restoring_absence_deletes_config() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let install_id = "created-config-replace-backup-extension";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/only-hook.ts\n",
        &[("extensions/only-hook.ts", b"only package hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let hook_path = agent_dir
        .join("extensions/only-hook.ts")
        .display()
        .to_string();
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    assert!(
        active_config.is_file(),
        "install did not create its extension-only active config"
    );

    fs::write(
        source_agent.join("config.yml"),
        "replacement_setting: package\n",
    )
    .expect("failed to drop the package extension from replacement config");
    fs::remove_file(source_agent.join("extensions/only-hook.ts"))
        .expect("failed to remove dropped package extension");
    let replaced = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-replace"],
    );
    assert_success(&replaced);
    let replacement =
        fs::read_to_string(&active_config).expect("replace update removed the active config");
    assert!(
        !replacement.contains(&hook_path),
        "replace update retained the dropped package extension:\n{replacement}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    assert!(
        !active_config.exists(),
        "remove restored an empty config instead of restoring the original absence"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_second_pass_legacy_migration_preserves_preexisting_registration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let install_id = "legacy-extension-migration";
    let hook = agent_dir.join("extensions/legacy-hook.ts");
    let hook_path = hook.display().to_string();
    fs::write(
        &active_config,
        format!("user_setting: keep\nextensions:\n  - {hook_path}\n"),
    )
    .expect("failed to seed prior user extension registration");
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/legacy-hook.ts\n",
        &[("extensions/legacy-hook.ts", b"legacy package hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    let manifest_file = manifest_path(&temp, &agent_dir);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_file).expect("manifest is missing"))
            .expect("manifest is invalid JSON");
    manifest["version"] = serde_json::json!(1);
    manifest["config"] = serde_json::json!({
        "file_existed": true,
        "prior": { "[\"extensions\"]": { "value": [hook_path] } },
        "installed": { "[\"extensions\"]": { "value": [hook_path] } }
    });
    manifest
        .as_object_mut()
        .expect("manifest is not an object")
        .remove("config_extensions");
    fs::write(
        &manifest_file,
        serde_json::to_vec_pretty(&manifest).expect("failed to serialize legacy manifest"),
    )
    .expect("failed to write legacy manifest");

    fs::write(
        source_agent.join("config.yml"),
        "package_setting: updated\n",
    )
    .expect("failed to drop the package-declared extension");
    fs::remove_file(source_agent.join("extensions/legacy-hook.ts"))
        .expect("failed to remove dropped package extension");
    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&updated);

    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(&hook_path).count(),
        1,
        "legacy migration withdrew a registration that was already present before install:\n{after_update}"
    );
    assert!(
        after_update.contains("user_setting: keep"),
        "legacy migration dropped unrelated user config:\n{after_update}"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_second_pass_replace_remove_restores_preexisting_absolute_registration() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let user_hook = temp.0.join("user-owned-absolute-hook.ts");
    fs::write(&user_hook, b"user-owned hook\n").expect("failed to create user-owned hook");
    let hook_path = user_hook.display().to_string();
    let original_config = format!("user_setting: keep\nextensions:\n  - {hook_path}\n");
    fs::write(&active_config, &original_config).expect("failed to seed prior user config");
    let source = local_profile_source(&temp, &format!("extensions:\n  - {hook_path}\n"), &[]);
    let install_id = "replace-absolute-extension";

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-replace"],
    );
    assert_success(&installed);
    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);

    assert_eq!(
        fs::read_to_string(&active_config).expect("remove deleted the prior config"),
        original_config,
        "replace/remove deleted the user's pre-existing absolute extension registration"
    );
    assert!(
        user_hook.is_file(),
        "remove deleted the user-owned absolute hook"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_second_pass_replace_remove_removes_only_candidate_inserted_occurrence() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "user_setting: keep\n").expect("failed to seed prior config");
    let install_id = "replace-candidate-extension-occurrence";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/candidate-hook.ts\n",
        &[("extensions/candidate-hook.ts", b"candidate package hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let hook_path = agent_dir
        .join("extensions/candidate-hook.ts")
        .display()
        .to_string();

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    let candidate_active =
        fs::read_to_string(&active_config).expect("candidate install removed active config");
    assert_eq!(
        candidate_active.matches(&hook_path).count(),
        1,
        "candidate install did not add exactly one package extension occurrence:\n{candidate_active}"
    );

    fs::write(
        &active_config,
        format!("{candidate_active}  - {hook_path}\n"),
    )
    .expect("failed to add a user-owned duplicate registration");
    fs::write(
        source_agent.join("config.yml"),
        "replacement_setting: package\n",
    )
    .expect("failed to drop the package extension");
    fs::remove_file(source_agent.join("extensions/candidate-hook.ts"))
        .expect("failed to remove dropped package extension");
    let replaced = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-replace"],
    );
    assert_success(&replaced);
    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);

    let after_remove =
        fs::read_to_string(&active_config).expect("remove deleted the restored user config");
    assert_eq!(
        after_remove.matches(&hook_path).count(),
        1,
        "remove did not withdraw only the candidate-era occurrence while preserving the user's duplicate:\n{after_remove}"
    );
    assert!(
        after_remove.contains("user_setting: keep"),
        "remove dropped unrelated user config:\n{after_remove}"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_second_pass_sibling_alias_cannot_replace_owned_extension_config() {
    let temp = TestDir::new();
    let shared_profile = "shared-extension-target";
    let default_agent_dir = temp.0.join("home/.omp/agent");
    let shared_agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(shared_profile)
        .join("agent");
    fs::create_dir_all(&default_agent_dir).expect("failed to create default agent directory");
    let owner_source = local_named_profile_source(
        &temp,
        "extension-owner-source",
        "extension-owner",
        "extensions:\n  - ./extensions/owned-hook.ts\n",
        &[("extensions/owned-hook.ts", b"owned extension hook\n")],
    );
    let owner_source_arg = owner_source
        .to_str()
        .expect("owner source path is not UTF-8");
    let owner_install = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        shared_profile,
        &shared_agent_dir,
        &[
            "install",
            "--profile",
            "extension-owner",
            "--source",
            owner_source_arg,
            "--target-profile",
            shared_profile,
            "--install-id",
            "extension-owner-alias",
        ],
    );
    assert_success(&owner_install);

    let active_config = shared_agent_dir.join("config.yml");
    let hook_path = shared_agent_dir
        .join("extensions/owned-hook.ts")
        .display()
        .to_string();
    let owner_config =
        fs::read_to_string(&active_config).expect("owner install omitted active config");
    assert_eq!(
        owner_config.matches(&hook_path).count(),
        1,
        "owner alias did not register its package extension:\n{owner_config}"
    );

    let replacement_source = local_named_profile_source(
        &temp,
        "replacement-source",
        "replacement",
        "replacement_setting: package\n",
        &[("replacement.txt", b"replacement profile payload\n")],
    );
    let replacement_source_arg = replacement_source
        .to_str()
        .expect("replacement source path is not UTF-8");
    let replacement_install = run_cli_with_fake_omp(
        &temp,
        &default_agent_dir,
        shared_profile,
        &shared_agent_dir,
        &[
            "install",
            "--profile",
            "replacement",
            "--source",
            replacement_source_arg,
            "--target-profile",
            shared_profile,
            "--install-id",
            "replacement-alias",
            "--config-replace",
        ],
    );

    assert!(
        !replacement_install.status.success(),
        "sibling alias replaced shared active config despite another alias owning an extension:\n{}",
        output_text(&replacement_install)
    );
    let after_refusal =
        fs::read_to_string(&active_config).expect("refused replacement removed active config");
    assert_eq!(
        after_refusal.matches(&hook_path).count(),
        1,
        "sibling alias replacement removed the other alias's owned extension:\n{after_refusal}"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_second_pass_reregistration_owns_single_occurrence() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    fs::write(&active_config, "user_setting: keep\n").expect("failed to seed user config");
    let install_id = "extension-reregistration";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/reregister-hook.ts\n",
        &[("extensions/reregister-hook.ts", b"re-registered hook\n")],
    );
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    let hook_path = agent_dir
        .join("extensions/reregister-hook.ts")
        .display()
        .to_string();
    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    fs::write(&active_config, "user_setting: keep\n")
        .expect("failed to remove the active package registration");
    let reregistered = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&reregistered);
    let after_update =
        fs::read_to_string(&active_config).expect("update removed the active config");
    assert_eq!(
        after_update.matches(&hook_path).count(),
        1,
        "update did not re-register exactly one package extension:\n{after_update}"
    );

    fs::write(&active_config, format!("{after_update}  - {hook_path}\n"))
        .expect("failed to add a user-owned duplicate after re-registration");
    fs::write(
        source_agent.join("config.yml"),
        "package_setting: dropped extension\n",
    )
    .expect("failed to drop the package extension");
    fs::remove_file(source_agent.join("extensions/reregister-hook.ts"))
        .expect("failed to remove dropped package extension");
    let dropped = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&dropped);

    let after_drop = fs::read_to_string(&active_config).expect("drop update removed active config");
    assert_eq!(
        after_drop.matches(&hook_path).count(),
        1,
        "package drop removed the user's duplicate or left an extra ownership occurrence:\n{after_drop}"
    );
    assert!(
        after_drop.contains("user_setting: keep"),
        "package drop removed unrelated user config:\n{after_drop}"
    );
}

#[cfg(unix)]
#[test]
fn package_extensions_second_pass_remove_deletes_empty_created_config() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let active_config = agent_dir.join("config.yml");
    let install_id = "empty-created-extension-config";
    let source = local_profile_source(
        &temp,
        "extensions:\n  - ./extensions/only-hook.ts\n",
        &[("extensions/only-hook.ts", b"only package hook\n")],
    );

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);
    let installed_config =
        fs::read_to_string(&active_config).expect("install did not create active config");
    assert!(
        installed_config.contains(
            &agent_dir
                .join("extensions/only-hook.ts")
                .display()
                .to_string()
        ),
        "install did not register the package extension in created config:\n{installed_config}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    assert!(
        !active_config.exists(),
        "remove retained an installer-created config after withdrawing its only content"
    );
}

#[test]
fn config_yaml_replace_restores_unchanged_replacement_and_preserves_later_edits() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original = b"# prior profile config\nprofileOnly: keep\n";
    fs::write(&config, original).expect("failed to seed profile config");
    let source = local_profile_source(&temp, "packageOnly: installed\n", &[]);

    let plan = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            "replace-lifecycle",
            "--config-replace",
            "--dry-run",
        ],
    );
    assert_success(&plan);
    let plan_text = output_text(&plan);
    assert!(
        plan_text.contains("packageOnly"),
        "dry-run did not show the planned config replacement:\n{plan_text}"
    );
    assert_eq!(
        fs::read(&config).expect("dry-run changed the active config"),
        original,
        "replacement dry-run modified config.yml"
    );

    let replaced = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "replace-lifecycle", "--config-replace"],
    );
    assert_success(&replaced);
    let replacement = fs::read_to_string(&config).expect("replacement config disappeared");
    assert!(
        replacement.contains("packageOnly: installed"),
        "replace did not publish the profile config:\n{replacement}"
    );
    assert!(
        !replacement.contains("profileOnly"),
        "replace retained unrelated profile config:\n{replacement}"
    );

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "replace-lifecycle"]);
    assert_success(&removed);
    assert_eq!(
        fs::read(&config).expect("remove did not restore the prior config"),
        original,
        "remove failed to restore the unchanged replacement's previous config"
    );

    let edited_temp = TestDir::new();
    let edited_agent = edited_temp.0.join("agent");
    fs::create_dir_all(&edited_agent).expect("failed to create isolated agent directory");
    let edited_config = edited_agent.join("config.yml");
    fs::write(&edited_config, original).expect("failed to seed profile config");
    let edited_source = local_profile_source(&edited_temp, "packageOnly: installed\n", &[]);
    let edited_install = install_from_source(
        &edited_temp,
        &edited_agent,
        &edited_source,
        &["--install-id", "edited-replacement", "--config-replace"],
    );
    assert_success(&edited_install);

    let local_config = b"profileOnly: edited-after-install\n";
    fs::write(&edited_config, local_config).expect("failed to edit replacement");
    let edited_remove = run_cli_without_agent_dir(
        &edited_temp,
        &["remove", "--install-id", "edited-replacement"],
    );
    assert_success(&edited_remove);
    assert_eq!(
        fs::read(&edited_config).expect("remove deleted a locally edited replacement"),
        local_config,
        "remove overwrote the user's post-replacement config edit"
    );
    assert!(
        output_text(&edited_remove)
            .to_lowercase()
            .contains("backup"),
        "remove did not report how to recover the prior config:\n{}",
        output_text(&edited_remove)
    );
}

#[cfg(unix)]
#[test]
fn main_to_profile_directory_symlink_updates_only_declared_files_and_survives_remove() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = profile_agent.join("sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&linked_target).expect("failed to create profile target directory");
    let user_file = linked_target.join("user-notes.md");
    fs::write(&user_file, b"leave this user data alone\n").expect("failed to seed user data");
    let link = agent_dir.join("sessions");
    symlink(&linked_target, &link).expect("failed to create main-to-profile directory link");

    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[("sessions/managed.md", b"source version one\n")],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "main-profile-link"],
    );
    assert_success(&installed);
    assert!(link.is_symlink(), "install replaced the main-profile link");
    assert_eq!(
        fs::read(linked_target.join("managed.md")).expect("managed file was not installed"),
        b"source version one\n"
    );
    assert_eq!(
        fs::read(&user_file).expect("unowned target file disappeared"),
        b"leave this user data alone\n",
        "install changed an undeclared file in the symlink target"
    );

    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    fs::write(
        source_agent.join("sessions/managed.md"),
        b"source version two\n",
    )
    .expect("failed to update the profile file");
    fs::write(source_agent.join("sessions/added.md"), b"newly declared\n")
        .expect("failed to add a profile file");
    let update = run_cli_without_agent_dir(&temp, &["update", "--install-id", "main-profile-link"]);
    assert_success(&update);
    assert!(link.is_symlink(), "update replaced the main-profile link");
    assert_eq!(
        fs::read(linked_target.join("managed.md")).expect("managed file disappeared"),
        b"source version two\n",
        "update did not write the declared file at the symlink target"
    );
    assert_eq!(
        fs::read(linked_target.join("added.md")).expect("new declared file was not installed"),
        b"newly declared\n"
    );
    assert_eq!(
        fs::read(&user_file).expect("unowned target file disappeared"),
        b"leave this user data alone\n"
    );

    fs::write(linked_target.join("managed.md"), b"user edit\n")
        .expect("failed to edit the installed target file");
    fs::remove_file(source_agent.join("sessions/managed.md"))
        .expect("failed to drop the managed source file");
    fs::remove_file(source_agent.join("sessions/added.md"))
        .expect("failed to drop the other managed source file");
    let dropped =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "main-profile-link"]);
    assert_success(&dropped);
    assert_eq!(
        fs::read(linked_target.join("managed.md")).expect("update deleted a user-edited file"),
        b"user edit\n",
        "update deleted a modified profile-owned file"
    );
    assert!(
        !linked_target.join("added.md").exists(),
        "update retained an unchanged profile-owned file dropped by the source"
    );
    assert_eq!(
        fs::read(&user_file).expect("unowned target file disappeared"),
        b"leave this user data alone\n"
    );

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "main-profile-link"]);
    assert_success(&removed);
    assert!(link.is_symlink(), "remove deleted the main-profile symlink");
    assert!(
        linked_target.is_dir(),
        "remove deleted the symlink's target directory"
    );
    assert_eq!(
        fs::read(linked_target.join("managed.md")).expect("remove deleted a user edit"),
        b"user edit\n"
    );
    assert_eq!(
        fs::read(&user_file).expect("remove deleted unowned target data"),
        b"leave this user data alone\n"
    );
}
#[cfg(unix)]
#[test]
fn update_dry_run_reports_resolved_directory_symlink_target_for_dropped_file() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = profile_agent.join("sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&linked_target).expect("failed to create selected-profile target");
    let link = agent_dir.join("sessions");
    symlink(&linked_target, &link).expect("failed to create main-to-profile directory link");

    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[("sessions/dropped.md", b"source file\n")],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "dry-run-linked-update"],
    );
    assert_success(&installed);

    let target_file = linked_target.join("dropped.md");
    let target_before = fs::read(&target_file).expect("installed target file is missing");
    let config = agent_dir.join("config.yml");
    let config_before = fs::read(&config).expect("installed config is missing");
    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");
    let source_agent = source.join("profiles").join(PROFILE).join("agent");
    fs::remove_file(source_agent.join("sessions/dropped.md"))
        .expect("failed to drop the declared source file");

    let dry_run = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "dry-run-linked-update",
            "--dry-run",
        ],
    );
    assert_success(&dry_run);
    let report = output_text(&dry_run);
    assert!(
        link.is_symlink(),
        "update dry-run replaced the directory symlink"
    );
    assert_eq!(
        fs::read(&target_file).expect("update dry-run deleted the target file"),
        target_before,
        "update dry-run mutated the target file"
    );
    assert_eq!(
        fs::read(&config).expect("update dry-run deleted config.yml"),
        config_before,
        "update dry-run mutated config.yml"
    );
    assert_eq!(
        fs::read(&manifest).expect("update dry-run deleted the ownership manifest"),
        manifest_before,
        "update dry-run mutated ownership state"
    );
    assert!(
        report.contains(&target_file.display().to_string()),
        "update dry-run did not report the resolved selected-profile deletion target {}:\n{report}",
        target_file.display()
    );
}

#[cfg(unix)]
#[test]
fn remove_dry_run_reports_resolved_directory_symlink_target() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = profile_agent.join("sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&linked_target).expect("failed to create selected-profile target");
    let link = agent_dir.join("sessions");
    symlink(&linked_target, &link).expect("failed to create main-to-profile directory link");

    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[("sessions/managed.md", b"managed file\n")],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "dry-run-linked-remove"],
    );
    assert_success(&installed);

    let target_file = linked_target.join("managed.md");
    let target_before = fs::read(&target_file).expect("installed target file is missing");
    let config = agent_dir.join("config.yml");
    let config_before = fs::read(&config).expect("installed config is missing");
    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");

    let dry_run = run_cli_without_agent_dir(
        &temp,
        &[
            "remove",
            "--install-id",
            "dry-run-linked-remove",
            "--dry-run",
        ],
    );
    assert_success(&dry_run);
    let report = output_text(&dry_run);
    assert!(
        link.is_symlink(),
        "remove dry-run replaced the directory symlink"
    );
    assert_eq!(
        fs::read(&target_file).expect("remove dry-run deleted the target file"),
        target_before,
        "remove dry-run mutated the target file"
    );
    assert_eq!(
        fs::read(&config).expect("remove dry-run deleted config.yml"),
        config_before,
        "remove dry-run mutated config.yml"
    );
    assert_eq!(
        fs::read(&manifest).expect("remove dry-run deleted the ownership manifest"),
        manifest_before,
        "remove dry-run mutated ownership state"
    );
    assert!(
        report.contains(&target_file.display().to_string()),
        "remove dry-run did not report the resolved selected-profile file target {}:\n{report}",
        target_file.display()
    );
}

#[cfg(unix)]
#[test]
fn main_to_profile_file_symlink_updates_declared_target_and_preserves_sibling() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = profile_agent.join("RULES.md");
    let initial_contents = b"source version one\n";
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&profile_agent).expect("failed to create profile agent directory");
    fs::write(&linked_target, initial_contents).expect("failed to seed profile target file");
    let user_file = profile_agent.join("user-notes.md");
    let user_contents = b"leave this user data alone\n";
    fs::write(&user_file, user_contents).expect("failed to seed target sibling data");
    let link = agent_dir.join("RULES.md");
    symlink(&linked_target, &link).expect("failed to create main-to-profile file link");

    let source = local_profile_source(&temp, "setting: value\n", &[("RULES.md", initial_contents)]);
    let source_file = source.join("profiles").join(PROFILE).join("agent/RULES.md");
    assert_eq!(
        fs::read(&linked_target).expect("profile target file disappeared"),
        fs::read(&source_file).expect("profile source file disappeared"),
        "target file must exist and match the profile source before install"
    );

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "main-profile-file-link"],
    );
    assert_success(&installed);
    assert!(
        link.is_symlink(),
        "install replaced the main-profile file link"
    );
    assert_eq!(
        fs::read_link(&link).expect("install removed the main-profile file link"),
        linked_target
    );
    assert_eq!(
        fs::read(&linked_target).expect("install removed the profile target file"),
        initial_contents
    );
    assert_eq!(
        fs::read(&user_file).expect("install removed unowned target sibling data"),
        user_contents,
        "install changed an undeclared sibling file in the symlink target"
    );

    let updated_contents = b"source version two\n";
    fs::write(&source_file, updated_contents).expect("failed to update the profile source");
    let update =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "main-profile-file-link"]);
    assert_success(&update);
    assert!(
        link.is_symlink(),
        "update replaced the main-profile file link"
    );
    assert_eq!(
        fs::read_link(&link).expect("update removed the main-profile file link"),
        linked_target
    );
    assert_eq!(
        fs::read(&linked_target).expect("profile target file disappeared"),
        updated_contents,
        "update did not write the declared file at the symlink target"
    );
    assert_eq!(
        fs::read(&user_file).expect("update removed unowned target sibling data"),
        user_contents,
        "update changed an undeclared sibling file in the symlink target"
    );
    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "main-profile-file-link"]);
    assert_success(&removed);
    assert!(
        link.is_symlink(),
        "remove deleted the main-profile file link"
    );
    assert_eq!(
        fs::read_link(&link).expect("remove deleted the main-profile file link"),
        linked_target
    );
    assert_eq!(
        fs::read(&linked_target).expect("remove deleted the pre-existing profile target file"),
        updated_contents,
        "remove changed the pre-existing target file from the latest profile version"
    );
    assert_eq!(
        fs::read(&user_file).expect("remove deleted unowned target sibling data"),
        user_contents,
        "remove changed an undeclared sibling file in the symlink target"
    );
    let manifest = manifest_path(&temp, &agent_dir);
    assert!(
        !manifest.exists(),
        "remove left ownership state after releasing all pre-existing files"
    );
}

#[cfg(unix)]
#[test]
fn remove_rejects_retargeted_adopted_file_symlink_before_mutation() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let old_target = profile_agent.join("RULES.md");
    let new_target = profile_agent.join("alternate-RULES.md");
    let old_contents = b"matching pre-existing profile file\n";
    let new_contents = b"replacement profile file\n";
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&profile_agent).expect("failed to create profile agent directory");
    fs::write(&old_target, old_contents).expect("failed to seed adopted target file");
    fs::write(&new_target, new_contents).expect("failed to seed replacement target file");
    let link = agent_dir.join("RULES.md");
    symlink(&old_target, &link).expect("failed to create main-to-profile file link");

    let source = local_profile_source(&temp, "setting: value\n", &[("RULES.md", old_contents)]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "remove-retargeted-adopted-file-link"],
    );
    assert_success(&installed);
    assert!(
        link.is_symlink(),
        "install replaced the main-profile file link"
    );
    assert_eq!(
        fs::read(&old_target).expect("install removed the adopted target file"),
        old_contents
    );
    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_before = fs::read(&manifest).expect("ownership manifest is missing");
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&manifest_before).expect("ownership manifest is not valid JSON");
    assert!(
        manifest_json
            .get("preexisting")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("RULES.md"))),
        "install did not record the matching file symlink target as pre-existing"
    );
    let config = agent_dir.join("config.yml");
    let config_before = fs::read(&config).expect("installed config is missing");
    let old_target_before = fs::read(&old_target).expect("adopted target file is missing");
    let new_target_before = fs::read(&new_target).expect("replacement target file is missing");

    fs::remove_file(&link).expect("failed to remove original link");
    symlink(&new_target, &link).expect("failed to retarget main-profile link");

    let removed = run_cli_without_agent_dir(
        &temp,
        &[
            "remove",
            "--install-id",
            "remove-retargeted-adopted-file-link",
        ],
    );
    assert!(
        !removed.status.success(),
        "remove accepted a retargeted adopted file symlink:\n{}",
        output_text(&removed)
    );
    assert_eq!(
        fs::read(&manifest).expect("remove deleted the ownership manifest"),
        manifest_before,
        "remove changed the ownership manifest before rejecting the retargeted link"
    );
    assert_eq!(
        fs::read(&config).expect("remove deleted the installed config"),
        config_before,
        "remove changed config before rejecting the retargeted link"
    );
    assert_eq!(
        fs::read(&old_target).expect("remove deleted the adopted target file"),
        old_target_before,
        "remove changed the previously recorded target"
    );
    assert_eq!(
        fs::read(&new_target).expect("remove deleted the replacement target file"),
        new_target_before,
        "remove changed the newly selected target"
    );
    assert!(link.is_symlink(), "remove deleted the retargeted symlink");
    assert_eq!(
        fs::read_link(&link).expect("remove removed the retargeted symlink"),
        new_target,
        "remove changed the retargeted symlink destination"
    );
}

#[cfg(unix)]
#[test]
fn remove_rejects_malformed_preexisting_manifest_without_mutation() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = profile_agent.join("RULES.md");
    let initial_contents = b"matching pre-existing profile file\n";
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&profile_agent).expect("failed to create profile agent directory");
    fs::write(&linked_target, initial_contents).expect("failed to seed profile target file");
    let link = agent_dir.join("RULES.md");
    symlink(&linked_target, &link).expect("failed to create main-to-profile file link");

    let source = local_profile_source(&temp, "setting: value\n", &[("RULES.md", initial_contents)]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "malformed-preexisting-file-link"],
    );
    assert_success(&installed);
    assert!(
        link.is_symlink(),
        "install replaced the main-profile file link"
    );
    assert_eq!(
        fs::read(&linked_target).expect("install removed the profile target file"),
        initial_contents
    );

    let manifest = manifest_path(&temp, &agent_dir);
    let mut manifest_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("ownership manifest is missing"))
            .expect("ownership manifest is not valid JSON");
    assert!(
        manifest_json
            .get("preexisting")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("RULES.md"))),
        "install did not record the adopted target as pre-existing"
    );
    manifest_json["preexisting"] = serde_json::json!({"RULES.md": true});
    fs::write(
        &manifest,
        serde_json::to_vec_pretty(&manifest_json).expect("failed to serialize malformed manifest"),
    )
    .expect("failed to corrupt preexisting manifest metadata");

    let target_before = fs::read(&linked_target).expect("profile target file is missing");
    let config = agent_dir.join("config.yml");
    let config_before = fs::read(&config).expect("installed config is missing");
    let manifest_before = fs::read(&manifest).expect("malformed ownership manifest is missing");
    let removed = run_cli_without_agent_dir(
        &temp,
        &["remove", "--install-id", "malformed-preexisting-file-link"],
    );
    assert!(
        !removed.status.success(),
        "remove accepted malformed preexisting metadata:\n{}",
        output_text(&removed)
    );
    assert_eq!(
        fs::read(&linked_target).expect("remove deleted the pre-existing profile target file"),
        target_before,
        "remove mutated the pre-existing target file"
    );
    assert_eq!(
        fs::read(&config).expect("remove deleted config.yml"),
        config_before,
        "remove mutated config after rejecting malformed metadata"
    );
    assert_eq!(
        fs::read(&manifest).expect("remove deleted the malformed ownership manifest"),
        manifest_before,
        "remove changed the malformed ownership manifest"
    );
}

#[cfg(unix)]
#[test]
fn main_to_different_profile_symlink_fails_before_config_or_target_mutation() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let selected_target = omp_home
        .join("profiles")
        .join(PROFILE)
        .join("agent/sessions");
    let other_target = omp_home
        .join("profiles")
        .join("another-profile")
        .join("agent/sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&selected_target).expect("failed to create selected profile target");
    fs::create_dir_all(&other_target).expect("failed to create other profile target");

    let config = agent_dir.join("config.yml");
    let original_config = b"existing: user config\n";
    fs::write(&config, original_config).expect("failed to seed main profile config");
    let selected_data = selected_target.join("user-data.md");
    let other_data = other_target.join("user-data.md");
    fs::write(&selected_data, b"selected profile data\n")
        .expect("failed to seed selected profile data");
    fs::write(&other_data, b"other profile data\n").expect("failed to seed other profile data");

    let link = agent_dir.join("sessions");
    symlink(&other_target, &link).expect("failed to link main agent path to other profile");
    let source = local_profile_source(
        &temp,
        "profile: config\n",
        &[("sessions/managed.md", b"must not be written\n")],
    );
    // Mirror the adjacent fixture: `--profile PROFILE` selects the installed
    // profile, while `--agent-dir` keeps the target at the main agent tree.
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "wrong-profile-link"],
    );

    assert!(
        !installed.status.success(),
        "install accepted a main-agent symlink into a different profile:\n{}",
        output_text(&installed)
    );
    assert!(
        link.is_symlink(),
        "failed install replaced the main-agent link"
    );
    assert_eq!(
        fs::read_link(&link).expect("failed install removed the link"),
        other_target
    );
    assert_eq!(
        fs::read(&config).expect("failed install removed the active config"),
        original_config,
        "failed install changed the active config"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "failed install wrote a config candidate before rejecting the link"
    );
    assert!(
        !selected_target.join("managed.md").exists(),
        "failed install wrote a managed file into the selected profile target"
    );
    assert_eq!(
        fs::read(&selected_data).expect("selected profile data disappeared"),
        b"selected profile data\n",
        "failed install changed data in the selected profile target"
    );
    assert!(
        !other_target.join("managed.md").exists(),
        "failed install wrote a managed file into a different profile"
    );
    assert_eq!(
        fs::read(&other_data).expect("other profile data disappeared"),
        b"other profile data\n",
        "failed install changed existing data in a different profile"
    );
}

#[cfg(unix)]
#[test]
fn install_rejects_selected_profile_agent_symlink_to_other_profile() {
    let temp = TestDir::new();
    let omp_home = temp.0.join("home/.omp");
    let agent_dir = omp_home.join("agent");
    let selected_profile_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let other_profile_agent = omp_home.join("profiles/other/agent");
    let other_sessions = other_profile_agent.join("sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(
        selected_profile_agent
            .parent()
            .expect("selected profile has no parent"),
    )
    .expect("failed to create selected profile directory");
    fs::create_dir_all(&other_sessions).expect("failed to create other profile sessions");
    symlink(&other_profile_agent, &selected_profile_agent)
        .expect("failed to link selected profile agent to other profile");

    let selected_target = selected_profile_agent.join("sessions");
    let existing_data = other_sessions.join("user-data.md");
    fs::write(&existing_data, b"other profile data\n")
        .expect("failed to seed other profile target data");
    let sessions_link = agent_dir.join("sessions");
    symlink(&selected_target, &sessions_link)
        .expect("failed to link main agent path into selected profile");
    let source = local_profile_source(
        &temp,
        "profile: config\n",
        &[("sessions/managed.md", b"must not be written\n")],
    );

    let installed = install_from_source(&temp, &agent_dir, &source, &[]);

    assert!(
        !installed.status.success(),
        "install accepted a selected-profile path redirected into another profile:\n{}",
        output_text(&installed)
    );
    assert!(
        selected_profile_agent.is_symlink(),
        "failed install replaced the selected profile agent symlink"
    );
    assert_eq!(
        fs::read_link(&selected_profile_agent).expect("selected profile agent link disappeared"),
        other_profile_agent
    );
    assert!(
        sessions_link.is_symlink(),
        "failed install replaced the main agent sessions symlink"
    );
    assert_eq!(
        fs::read_link(&sessions_link).expect("main agent sessions link disappeared"),
        selected_target
    );
    assert!(
        !agent_dir.join("config.yml").exists(),
        "failed install wrote the active config"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "failed install wrote a config candidate before rejecting the link"
    );
    assert!(
        !other_sessions.join("managed.md").exists(),
        "failed install wrote a managed file through the redirected profile symlink"
    );
    assert_eq!(
        fs::read(&existing_data).expect("other profile target data disappeared"),
        b"other profile data\n",
        "failed install changed existing data in the other profile"
    );
}

#[cfg(unix)]
#[test]
fn main_to_profile_symlink_retarget_fails_before_writing_new_destination() {
    let temp = TestDir::new();
    let omp_home = temp.0.join("home/.omp");
    let agent_dir = omp_home.join("agent");
    let old_target = omp_home
        .join("profiles")
        .join(PROFILE)
        .join("agent/sessions");
    let new_target = omp_home.join("profiles/other/agent/sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&old_target).expect("failed to create original profile target");
    fs::create_dir_all(&new_target).expect("failed to create replacement target");
    fs::write(old_target.join("old-data"), b"original target\n")
        .expect("failed to seed original target");
    fs::write(new_target.join("new-data"), b"replacement target\n")
        .expect("failed to seed replacement target");
    let link = agent_dir.join("sessions");
    symlink(&old_target, &link).expect("failed to create initial main-to-profile link");
    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[("sessions/managed.md", b"source version one\n")],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "retargeted-link"],
    );
    assert_success(&installed);

    fs::write(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/sessions/managed.md"),
        b"source version two\n",
    )
    .expect("failed to change profile source");
    fs::remove_file(&link).expect("failed to remove original link");
    symlink(&new_target, &link).expect("failed to retarget main-profile link");
    let update = run_cli_without_agent_dir(&temp, &["update", "--install-id", "retargeted-link"]);
    assert!(
        !update.status.success(),
        "update followed a link retargeted after installation"
    );
    assert_eq!(
        fs::read(old_target.join("managed.md")).expect("original owned file disappeared"),
        b"source version one\n",
        "retargeted update changed the previously recorded destination"
    );
    assert_eq!(
        fs::read(new_target.join("new-data")).expect("replacement target data disappeared"),
        b"replacement target\n",
        "retargeted update changed the new destination"
    );
    assert!(
        !new_target.join("managed.md").exists(),
        "retargeted update wrote a managed file into the new destination"
    );
    assert!(
        link.is_symlink(),
        "failed update replaced the retargeted link"
    );
}

#[cfg(unix)]
#[test]
fn remove_rejects_retargeted_main_to_selected_profile_symlink_before_mutation() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let selected_profile = omp_home.join("profiles").join(PROFILE);
    let old_target = selected_profile.join("agent/sessions");
    let new_target = selected_profile.join("agent/alternate-sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&old_target).expect("failed to create original selected-profile target");
    fs::create_dir_all(&new_target).expect("failed to create replacement selected-profile target");

    let old_unowned_data = old_target.join("user-data.md");
    let new_unowned_data = new_target.join("user-data.md");
    fs::write(&old_unowned_data, b"original target data\n")
        .expect("failed to seed original target data");
    fs::write(&new_unowned_data, b"replacement target data\n")
        .expect("failed to seed replacement target data");
    let link = agent_dir.join("sessions");
    symlink(&old_target, &link).expect("failed to create main-to-selected-profile link");

    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[
            ("sessions/managed.md", b"linked managed file\n"),
            ("agents/plain.md", b"plain managed file\n"),
        ],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "remove-retargeted-link"],
    );
    assert_success(&installed);
    assert_eq!(
        fs::read(old_target.join("managed.md")).expect("linked managed file was not installed"),
        b"linked managed file\n"
    );
    let plain_managed_file = agent_dir.join("agents/plain.md");
    assert_eq!(
        fs::read(&plain_managed_file).expect("plain managed file was not installed"),
        b"plain managed file\n"
    );
    let config = agent_dir.join("config.yml");
    let active_config = fs::read(&config).expect("active config was not installed");

    fs::remove_file(&link).expect("failed to remove original link");
    symlink(&new_target, &link).expect("failed to retarget main-profile link");

    let removed =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "remove-retargeted-link"]);

    assert!(
        !removed.status.success(),
        "remove followed a main-profile link retargeted within the selected profile:\n{}",
        output_text(&removed)
    );
    assert!(
        old_target.is_dir(),
        "remove deleted the original target directory"
    );
    assert!(
        new_target.is_dir(),
        "remove deleted the replacement target directory"
    );
    assert_eq!(
        fs::read(old_target.join("managed.md")).expect("remove deleted the linked managed file"),
        b"linked managed file\n",
        "remove changed the previously recorded linked file"
    );
    assert_eq!(
        fs::read(&old_unowned_data).expect("remove deleted original target data"),
        b"original target data\n",
        "remove changed unowned data in the original target"
    );
    assert_eq!(
        fs::read(&new_unowned_data).expect("remove deleted replacement target data"),
        b"replacement target data\n",
        "remove changed unowned data in the replacement target"
    );
    assert!(
        !new_target.join("managed.md").exists(),
        "remove touched the replacement target by deleting the linked managed file there"
    );
    assert_eq!(
        fs::read(&plain_managed_file).expect("remove deleted the plain managed file"),
        b"plain managed file\n",
        "remove changed a profile-owned file outside the retargeted link"
    );
    assert_eq!(
        fs::read(&config).expect("remove deleted the active config"),
        active_config,
        "remove changed the active config before rejecting the retargeted link"
    );
    assert!(link.is_symlink(), "remove deleted the retargeted symlink");
    assert_eq!(
        fs::read_link(&link).expect("remove removed the retargeted symlink"),
        new_target,
        "remove changed the retargeted symlink destination"
    );
}

#[cfg(unix)]
#[test]
fn main_to_profile_symlink_rejects_dangling_and_external_destinations() {
    for external in [false, true] {
        let temp = TestDir::new();
        let omp_home = temp.0.join("home/.omp");
        let agent_dir = omp_home.join("agent");
        fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
        let outside = temp.0.join("outside");
        if external {
            fs::create_dir_all(&outside).expect("failed to create external target");
            fs::write(outside.join("user-data"), b"outside data\n")
                .expect("failed to seed external target");
        }
        let target = if external {
            outside.clone()
        } else {
            omp_home
                .join("profiles")
                .join(PROFILE)
                .join("agent/missing")
        };
        let link = agent_dir.join("sessions");
        symlink(&target, &link).expect("failed to create unsafe target link");
        let source = local_profile_source(
            &temp,
            "setting: value\n",
            &[("sessions/managed.md", b"must not be written\n")],
        );

        let installed = install_from_source(&temp, &agent_dir, &source, &[]);
        assert!(
            !installed.status.success(),
            "install accepted a {} symlink target",
            if external { "external" } else { "dangling" }
        );
        assert!(
            link.is_symlink(),
            "failed install replaced the user symlink"
        );
        assert!(
            !agent_dir.join("config.yml").exists(),
            "failed install partially changed the active config"
        );
        if external {
            assert_eq!(
                fs::read(outside.join("user-data")).expect("external user data disappeared"),
                b"outside data\n",
                "failed install modified external user data"
            );
            assert!(
                !outside.join("managed.md").exists(),
                "failed install wrote the profile file outside ~/.omp"
            );
        }
    }
}
#[cfg(unix)]
#[test]
fn explicit_agent_dir_rejects_sibling_profiles_symlink_outside_omp_home() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    fs::create_dir_all(&home).expect("failed to create isolated HOME");

    let agent_parent = temp.0.join("custom-agent-layout");
    let agent_dir = agent_parent.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create explicit agent directory");
    assert!(
        !agent_dir.starts_with(home.join(".omp")),
        "explicit agent directory unexpectedly lies under HOME/.omp"
    );
    let target_sessions = agent_parent
        .join("profiles")
        .join(PROFILE)
        .join("agent/sessions");
    fs::create_dir_all(&target_sessions).expect("failed to create sibling profiles target");
    let unowned = target_sessions.join("unowned.md");
    let unowned_contents = b"user-owned data\n";
    fs::write(&unowned, unowned_contents).expect("failed to seed unowned target data");
    let sessions_link = agent_dir.join("sessions");
    symlink(&target_sessions, &sessions_link).expect("failed to link sessions to sibling profiles");

    let source = local_profile_source(
        &temp,
        "setting: value\n",
        &[("sessions/managed.md", b"profile-managed content\n")],
    );
    let installed = install_from_source(&temp, &agent_dir, &source, &[]);

    assert!(
        !installed.status.success(),
        "install accepted a sessions symlink to sibling profiles outside HOME/.omp:\n{}",
        output_text(&installed)
    );
    assert!(
        !agent_dir.join("config.yml").exists(),
        "failed install partially changed the active config"
    );
    assert!(
        !target_sessions.join("managed.md").exists(),
        "failed install wrote the profile-managed file through the symlink"
    );
    assert!(
        sessions_link.is_symlink(),
        "failed install replaced the sessions symlink"
    );
    assert_eq!(
        fs::read(&unowned)
            .expect("unowned target data disappeared")
            .as_slice(),
        unowned_contents,
        "failed install modified unowned target data"
    );
    assert_eq!(
        files_under(&target_sessions),
        vec![unowned],
        "failed install changed the sibling profiles target contents"
    );
}

#[cfg(unix)]
#[test]
fn install_rejects_profiles_root_symlink_outside_omp_home_before_mutation() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let external_profiles = temp.0.join("outside/profiles");
    let profiles_link = omp_home.join("profiles");
    let target_sessions = external_profiles.join(PROFILE).join("agent/sessions");
    let linked_sessions = profiles_link.join(PROFILE).join("agent/sessions");
    fs::create_dir_all(&agent_dir).expect("failed to create real main agent directory");
    fs::create_dir_all(&target_sessions).expect("failed to create external profile target");
    symlink(&external_profiles, &profiles_link).expect("failed to link profiles root outside");

    let original_config = b"existing: user config\n";
    let config = agent_dir.join("config.yml");
    fs::write(&config, original_config).expect("failed to seed active config");
    let sessions_link = agent_dir.join("sessions");
    symlink(&linked_sessions, &sessions_link)
        .expect("failed to link main-agent sessions through profiles root");
    let unowned = target_sessions.join("unowned.md");
    let unowned_contents = b"user-owned external data\n";
    fs::write(&unowned, unowned_contents).expect("failed to seed external profile data");

    let source = local_profile_source(
        &temp,
        "setting: profile\n",
        &[("sessions/managed.md", b"must not be written\n")],
    );
    let installed = install_from_source(&temp, &agent_dir, &source, &[]);

    assert!(
        !installed.status.success(),
        "install accepted a profiles root symlink outside HOME/.omp:\n{}",
        output_text(&installed)
    );
    assert!(
        profiles_link.is_symlink(),
        "failed install replaced profiles link"
    );
    assert_eq!(
        fs::read_link(&profiles_link).expect("failed install removed profiles link"),
        external_profiles
    );
    assert!(
        sessions_link.is_symlink(),
        "failed install replaced main-agent link"
    );
    assert_eq!(
        fs::read_link(&sessions_link).expect("failed install removed main-agent link"),
        linked_sessions
    );
    assert_eq!(
        fs::read(&config).expect("failed install removed active config"),
        original_config,
        "failed install changed active config"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "failed install wrote a config candidate before rejecting the external profiles root"
    );
    assert!(
        !target_sessions.join("managed.md").exists(),
        "failed install wrote a managed file outside HOME/.omp"
    );
    assert_eq!(
        fs::read(&unowned).expect("external profile data disappeared"),
        unowned_contents,
        "failed install changed external profile data"
    );
    assert_eq!(
        files_under(&target_sessions),
        vec![unowned],
        "failed install changed external profile target contents"
    );
}

#[cfg(unix)]
#[test]
fn install_and_update_merge_through_preexisting_selected_profile_config_link() {
    let temp = TestDir::new();
    let omp_home = temp.0.join("home/.omp");
    let agent_dir = omp_home.join("agent");
    let selected_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let config = agent_dir.join("config.yml");
    let linked_target = selected_agent.join("config.yml");
    let user_only = selected_agent.join("user-only.txt");
    let other_profile_sentinel = omp_home.join("profiles/other/agent/sentinel.txt");
    let outside_sentinel = temp.0.join("outside/config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&selected_agent).expect("failed to create selected profile agent directory");
    fs::create_dir_all(
        other_profile_sentinel
            .parent()
            .expect("other-profile sentinel has no parent"),
    )
    .expect("failed to create other profile agent directory");
    fs::create_dir_all(
        outside_sentinel
            .parent()
            .expect("outside sentinel has no parent"),
    )
    .expect("failed to create outside sentinel directory");

    fs::write(
        &linked_target,
        "task:\n  eager: never\nprofileOnly: preserve\n",
    )
    .expect("failed to seed selected profile config");
    let user_only_before = b"user-owned selected-profile data\n";
    fs::write(&user_only, user_only_before).expect("failed to seed user-only sentinel");
    let other_profile_before = b"other profile must remain untouched\n";
    fs::write(&other_profile_sentinel, other_profile_before)
        .expect("failed to seed other-profile sentinel");
    let outside_before = b"outside .omp must remain untouched\n";
    fs::write(&outside_sentinel, outside_before).expect("failed to seed outside sentinel");
    symlink(&linked_target, &config).expect("failed to create pre-install config symlink");

    let source = local_profile_source(&temp, "task:\n  eager: always\ninstallOnly: present\n", &[]);
    let alias = "preexisting-selected-profile-config-link";
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", alias, "--config-merge"],
    );
    assert_success(&installed);
    assert!(
        config.is_symlink(),
        "install replaced the preexisting config link"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "install published a config candidate instead of writing through the declared config link"
    );
    assert_eq!(
        fs::read_link(&config).expect("install removed the config link"),
        linked_target
    );
    let installed_config =
        fs::read_to_string(&linked_target).expect("install did not retain selected profile config");
    for expected in [
        "eager: never",
        "profileOnly: preserve",
        "installOnly: present",
    ] {
        assert!(
            installed_config.contains(expected),
            "install merge did not preserve/add {expected:?} through the selected profile link:\n{installed_config}"
        );
    }
    assert_eq!(
        fs::read(&user_only).expect("user-only selected-profile sentinel disappeared"),
        user_only_before,
        "install changed user-only selected-profile data"
    );
    assert_eq!(
        fs::read(&other_profile_sentinel).expect("other-profile sentinel disappeared"),
        other_profile_before,
        "install changed data in another profile"
    );
    assert_eq!(
        fs::read(&outside_sentinel).expect("outside sentinel disappeared"),
        outside_before,
        "install changed data outside .omp"
    );

    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(
        &source_config,
        "task:\n  eager: always\ninstallOnly: present\nupdateOnly: added\n",
    )
    .expect("failed to update profile config");
    let updated =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", alias, "--config-merge"]);
    assert_success(&updated);
    assert!(
        config.is_symlink(),
        "update replaced the preexisting config link"
    );
    assert!(
        !agent_dir.join("config.yml.new").exists(),
        "update published a config candidate instead of writing through the declared config link"
    );
    assert_eq!(
        fs::read_link(&config).expect("update removed the config link"),
        linked_target
    );
    let updated_config =
        fs::read_to_string(&linked_target).expect("update lost selected profile config");
    for expected in [
        "eager: never",
        "profileOnly: preserve",
        "installOnly: present",
        "updateOnly: added",
    ] {
        assert!(
            updated_config.contains(expected),
            "update merge did not preserve/add {expected:?} through the selected profile link:\n{updated_config}"
        );
    }
    assert_eq!(
        fs::read(&user_only).expect("user-only selected-profile sentinel disappeared"),
        user_only_before,
        "update changed user-only selected-profile data"
    );
    assert_eq!(
        fs::read(&other_profile_sentinel).expect("other-profile sentinel disappeared"),
        other_profile_before,
        "update changed data in another profile"
    );
    assert_eq!(
        fs::read(&outside_sentinel).expect("outside sentinel disappeared"),
        outside_before,
        "update changed data outside .omp"
    );
}

#[cfg(unix)]
#[test]
fn config_yaml_merge_update_after_default_update_preserves_profile_value_through_symlink() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let config = agent_dir.join("config.yml");
    let linked_target = omp_home
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(
        linked_target
            .parent()
            .expect("selected profile config has no parent"),
    )
    .expect("failed to create selected profile agent directory");

    let source = local_profile_source(&temp, "setting: initial\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "config-link-default-then-merge"],
    );
    assert_success(&installed);
    let active_bytes = b"setting: initial\nprofileOnly: preserve\n";
    fs::write(&config, active_bytes).expect("failed to seed active profile config");
    fs::rename(&config, &linked_target).expect("failed to move config into selected profile");
    symlink(&linked_target, &config).expect("failed to link main config to selected profile");

    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(&source_config, "setting: updated\n")
        .expect("failed to change profile config for safe-default update");
    let default_update = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", "config-link-default-then-merge"],
    );
    assert_success(&default_update);
    assert!(
        config.is_symlink(),
        "safe-default update replaced config link"
    );
    assert_eq!(
        fs::read(&linked_target).expect("safe-default update lost active config"),
        active_bytes,
        "safe-default update changed the active profile config"
    );

    fs::write(&source_config, "setting: updated\nnewProfile: added\n")
        .expect("failed to add profile config key for merge update");
    let merge_update = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "config-link-default-then-merge",
            "--config-merge",
        ],
    );
    assert_success(&merge_update);
    assert!(config.is_symlink(), "merge update replaced config link");
    assert_eq!(
        fs::read_link(&config).expect("merge update removed config link"),
        linked_target
    );
    let merged = fs::read_to_string(&linked_target).expect("failed to read merged target config");
    for expected in [
        "setting: initial",
        "profileOnly: preserve",
        "newProfile: added",
    ] {
        assert!(
            merged.contains(expected),
            "merge update did not preserve or add {expected:?} after safe-default update:\n{merged}"
        );
    }
}

#[cfg(unix)]
#[test]
fn linked_profile_config_adoption_after_plain_install_preserves_target_skills_root_on_remove() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let config = agent_dir.join("config.yml");
    let selected_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = selected_agent.join("config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&selected_agent).expect("failed to create selected profile directory");

    let user_root = temp.0.join("linked-profile-user-skills");
    let package_root = temp.0.join("linked-profile-package-skills");
    for root in [&user_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let package_root_path = resolve_test_path(&package_root);
    fs::write(
        &config,
        format!(
            "local: original-main-config\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
    )
    .expect("failed to seed the original plain config with the package root");

    let source = local_profile_source(
        &temp,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );
    let install_id = "linked-profile-config-adoption";
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&installed);
    let after_plain_install =
        fs::read_to_string(&config).expect("plain-config install removed active config");
    assert_eq!(
        after_plain_install
            .matches(package_root_path.as_str())
            .count(),
        1,
        "plain-config install lost or duplicated the preexisting package root:\n{after_plain_install}"
    );
    let initial_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir)).expect("ownership manifest is missing"),
    )
    .expect("ownership manifest is invalid JSON");
    for section in ["prior", "installed"] {
        assert_eq!(
            initial_ownership["config"][section]["[\"skills\", \"customDirectories\"]"]["value"],
            serde_json::json!([package_root_path.clone()]),
            "plain-config manifest did not record the same package root as {section}:\n{initial_ownership}"
        );
    }

    fs::rename(&config, &linked_target).expect("failed to move config into selected profile");
    symlink(&linked_target, &config).expect("failed to link main config to selected profile");
    fs::write(
        &linked_target,
        format!("local: target-user-edit\nskills:\n  customDirectories:\n    - {user_root_path}\n"),
    )
    .expect("failed to seed the edited linked profile config");

    let adopted = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&adopted);
    let after_adoption =
        fs::read_to_string(&linked_target).expect("install lost linked profile config");
    assert_eq!(
        after_adoption.matches(user_root_path.as_str()).count(),
        1,
        "install lost or duplicated the linked target user's skills root:\n{after_adoption}"
    );
    assert_eq!(
        after_adoption.matches(package_root_path.as_str()).count(),
        1,
        "install did not append the package root exactly once to the linked target:\n{after_adoption}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&linked_target).expect("remove deleted linked profile config");
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the linked target user's skills root:\n{after_remove}"
    );
    assert!(
        !after_remove.contains(package_root_path.as_str()),
        "remove left the appended package root in the linked target:\n{after_remove}"
    );
    assert!(
        config.is_symlink(),
        "remove replaced the active config link"
    );
    assert_eq!(
        fs::read_link(&config).expect("remove deleted the active config link"),
        linked_target
    );
    let active_after_remove =
        fs::read_to_string(&config).expect("failed to read the active config after remove");
    assert!(
        active_after_remove.contains("local: target-user-edit")
            && active_after_remove.contains(user_root_path.as_str()),
        "reading the active config after remove lost linked target user content:\n{active_after_remove}"
    );
}
#[cfg(unix)]
#[test]
fn linked_adoption_preserves_matching_target_root_across_update_and_remove() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let config = agent_dir.join("config.yml");
    let selected_agent = omp_home.join("profiles").join(PROFILE).join("agent");
    let linked_target = selected_agent.join("config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(&selected_agent).expect("failed to create selected profile directory");

    let user_root = temp.0.join("adopted-target-user-root");
    let package_root = temp.0.join("adopted-target-package-root");
    for root in [&user_root, &package_root] {
        fs::create_dir_all(root).expect("failed to create skills root");
    }
    let user_root_path = resolve_test_path(&user_root);
    let package_root_path = resolve_test_path(&package_root);
    fs::write(
        &config,
        format!(
            "local: original-plain-config\nskills:\n  customDirectories:\n    - {package_root_path}\n"
        ),
    )
    .expect("failed to seed the original plain config");
    let source = local_profile_source(
        &temp,
        &format!("skills:\n  customDirectories:\n    - {package_root_path}\n"),
        &[],
    );
    let install_id = "linked-adoption-matching-root";

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&installed);
    let initial_ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir)).expect("ownership manifest is missing"),
    )
    .expect("ownership manifest is invalid JSON");
    for section in ["prior", "installed"] {
        assert_eq!(
            initial_ownership["config"][section]["[\"skills\", \"customDirectories\"]"]["value"],
            serde_json::json!([package_root_path.clone()]),
            "plain-config manifest did not record the package root as {section}:\n{initial_ownership}"
        );
    }

    fs::rename(&config, &linked_target).expect("failed to move config into selected profile");
    symlink(&linked_target, &config).expect("failed to link main config to selected profile");
    fs::write(
        &linked_target,
        format!(
            "local: target-user-edit\nskills:\n  customDirectories:\n    - {package_root_path}\n    - {user_root_path}\n"
        ),
    )
    .expect("failed to seed the linked target's user-owned roots");

    let adopted = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-merge"],
    );
    assert_success(&adopted);
    let after_adoption =
        fs::read_to_string(&linked_target).expect("install lost linked profile config");
    assert_eq!(
        after_adoption.matches(package_root_path.as_str()).count(),
        1,
        "adoption lost or duplicated the linked target user's matching root:\n{after_adoption}"
    );
    assert_eq!(
        after_adoption.matches(user_root_path.as_str()).count(),
        1,
        "adoption lost or duplicated the linked target user's other root:\n{after_adoption}"
    );
    assert!(
        after_adoption.contains("local: target-user-edit")
            && !after_adoption.contains("local: original-plain-config"),
        "adoption did not preserve target content independently of the old plain config:\n{after_adoption}"
    );

    fs::write(
        source
            .join("profiles")
            .join(PROFILE)
            .join("agent/config.yml"),
        "skills:\n  customDirectories: []\n",
    )
    .expect("failed to remove the package root declaration");
    let updated = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-merge"],
    );
    assert_success(&updated);
    let after_update =
        fs::read_to_string(&linked_target).expect("update deleted linked profile config");
    assert_eq!(
        after_update.matches(package_root_path.as_str()).count(),
        1,
        "update withdrew or duplicated the linked target user's matching root:\n{after_update}"
    );
    assert_eq!(
        after_update.matches(user_root_path.as_str()).count(),
        1,
        "update lost or duplicated the linked target user's other root:\n{after_update}"
    );
    assert!(
        after_update.contains("local: target-user-edit")
            && !after_update.contains("local: original-plain-config"),
        "update lost target content or resurrected the old plain config:\n{after_update}"
    );

    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let after_remove =
        fs::read_to_string(&linked_target).expect("remove deleted linked profile config");
    assert_eq!(
        after_remove.matches(package_root_path.as_str()).count(),
        1,
        "remove withdrew or duplicated the linked target user's matching root:\n{after_remove}"
    );
    assert_eq!(
        after_remove.matches(user_root_path.as_str()).count(),
        1,
        "remove lost or duplicated the linked target user's other root:\n{after_remove}"
    );
    assert!(
        after_remove.contains("local: target-user-edit")
            && !after_remove.contains("local: original-plain-config"),
        "remove lost target content or resurrected the old plain config:\n{after_remove}"
    );
}

#[test]
fn replace_config_backup_survives_non_replace_update_and_remove() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("home/.omp/agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"# original user config\nprofileOnly: preserve\n";
    fs::write(&config, original_config).expect("failed to seed original config");
    let source = local_profile_source(&temp, "profileOnly: initial\n", &[]);
    let alias = "replace-backup-non-replace-update";
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", alias, "--config-replace"],
    );
    assert_success(&installed);

    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(&source_config, "profileOnly: updated\nnewProfile: added\n")
        .expect("failed to change profile config before update");
    let update = run_cli_without_agent_dir(&temp, &["update", "--install-id", alias]);
    assert_success(&update);

    let remove = run_cli_without_agent_dir(&temp, &["remove", "--install-id", alias]);
    assert_success(&remove);
    assert_eq!(
        fs::read(&config).expect("remove did not restore the pre-replacement config"),
        original_config,
        "non-replace update lost the config-replace backup"
    );
    assert!(
        !manifest_path(&temp, &agent_dir).exists(),
        "remove left the ownership manifest after restoring original config"
    );
}

#[test]
fn replace_remove_restores_backup_only_user_config_alongside_generic_restore() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let original_config = b"# original user config\nbackupOnly: preserve\nshared: original\n";
    fs::write(&config, original_config).expect("failed to seed original config");
    let managed_bytes = b"profile-managed file\n";
    let source = local_profile_source(
        &temp,
        "shared: package\npackageOnly: installed\n",
        &[("managed.txt", managed_bytes)],
    );
    let install_id = "replace-remove-generic-backup-composition";
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", install_id, "--config-replace"],
    );
    assert_success(&installed);
    assert_eq!(
        fs::read(&config).expect("replace install removed active config"),
        b"shared: package\npackageOnly: installed\n",
        "replace install did not activate the package config"
    );

    let managed = agent_dir.join("managed.txt");
    let local_edit = b"user-edited managed file\n";
    fs::write(&managed, local_edit).expect("failed to edit managed file");
    let removed = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&removed);
    let report = output_text(&removed);
    assert!(
        report.contains("partially removed"),
        "remove did not retain the manifest for the edited file:\n{report}"
    );
    assert_eq!(
        fs::read(&config).expect("remove deleted the restored config"),
        original_config,
        "generic key restoration displaced the replacement backup or lost backup-only user config"
    );
    assert_eq!(
        fs::read(&managed).expect("partial remove deleted the edited managed file"),
        local_edit,
        "partial remove overwrote the edited managed file"
    );
    let ownership: serde_json::Value = serde_json::from_slice(
        &fs::read(manifest_path(&temp, &agent_dir))
            .expect("partial removal did not retain the ownership manifest"),
    )
    .expect("partial ownership manifest is invalid JSON");
    assert!(
        ownership.get("config_replace").is_none(),
        "partial manifest retained replacement bookkeeping after the backup was restored:\n{ownership}"
    );
}
#[cfg(unix)]
#[test]
fn config_yaml_default_update_preserves_main_to_profile_symlink_and_publishes_candidate() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let config = agent_dir.join("config.yml");
    let linked_target = omp_home
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(
        linked_target
            .parent()
            .expect("selected profile config has no parent"),
    )
    .expect("failed to create selected profile agent directory");

    let profile_config = b"profile: updated candidate\n";
    let source = local_profile_source(&temp, "profile: initial\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "config-link-default"],
    );
    assert_success(&installed);

    let active_bytes = b"# active profile config\nlocal: keep-this\n";
    fs::write(&config, active_bytes).expect("failed to seed active config bytes");
    fs::rename(&config, &linked_target).expect("failed to move config into selected profile");
    symlink(&linked_target, &config).expect("failed to link main config to selected profile");
    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(&source_config, profile_config).expect("failed to update profile config");

    let update =
        run_cli_without_agent_dir(&temp, &["update", "--install-id", "config-link-default"]);
    assert_success(&update);
    assert!(
        config.is_symlink(),
        "update replaced the main-profile config link"
    );
    assert_eq!(
        fs::read_link(&config).expect("update removed the main-profile config link"),
        linked_target
    );
    assert_eq!(
        fs::read(&linked_target).expect("active config target disappeared"),
        active_bytes,
        "safe-default update changed active config bytes through the link"
    );
    assert_eq!(
        fs::read(agent_dir.join("config.yml.new"))
            .expect("safe-default update did not publish a config candidate"),
        profile_config,
        "candidate does not contain the profile config"
    );
}

#[cfg(unix)]
#[test]
fn config_yaml_merge_update_writes_through_main_to_profile_symlink() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let config = agent_dir.join("config.yml");
    let linked_target = omp_home
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(
        linked_target
            .parent()
            .expect("selected profile config has no parent"),
    )
    .expect("failed to create selected profile agent directory");

    let source = local_profile_source(&temp, "setting: initial\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "config-link-merge"],
    );
    assert_success(&installed);
    let active_bytes = b"setting: initial\nprofileOnly: preserve\n";
    fs::write(&config, active_bytes).expect("failed to seed profile config");
    fs::rename(&config, &linked_target).expect("failed to move config into selected profile");
    symlink(&linked_target, &config).expect("failed to link main config to selected profile");
    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(&source_config, "setting: updated\nnewProfile: added\n")
        .expect("failed to update profile config");

    let update = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "config-link-merge",
            "--config-merge",
        ],
    );
    assert_success(&update);
    assert!(
        config.is_symlink(),
        "merge update replaced the main-profile config link"
    );
    assert_eq!(
        fs::read_link(&config).expect("merge update removed the config link"),
        linked_target
    );
    let merged = fs::read_to_string(&linked_target).expect("failed to read merged target config");
    for preserved in [
        "setting: initial",
        "profileOnly: preserve",
        "newProfile: added",
    ] {
        assert!(
            merged.contains(preserved),
            "merge did not preserve or add {preserved:?} at the resolved target:\n{merged}"
        );
    }
}

#[cfg(unix)]
#[test]
fn config_yaml_replace_update_writes_through_main_to_profile_symlink() {
    let temp = TestDir::new();
    let home = temp.0.join("home");
    let omp_home = home.join(".omp");
    let agent_dir = omp_home.join("agent");
    let config = agent_dir.join("config.yml");
    let linked_target = omp_home
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::create_dir_all(&agent_dir).expect("failed to create main agent directory");
    fs::create_dir_all(
        linked_target
            .parent()
            .expect("selected profile config has no parent"),
    )
    .expect("failed to create selected profile agent directory");

    let source = local_profile_source(&temp, "setting: initial\n", &[]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "config-link-replace"],
    );
    assert_success(&installed);
    let active_bytes = b"# profile config before replacement\nprofileOnly: keep\n";
    fs::write(&config, active_bytes).expect("failed to seed profile config");
    fs::rename(&config, &linked_target).expect("failed to move config into selected profile");
    symlink(&linked_target, &config).expect("failed to link main config to selected profile");
    let replacement = b"setting: replaced\n";
    let source_config = source
        .join("profiles")
        .join(PROFILE)
        .join("agent/config.yml");
    fs::write(&source_config, replacement).expect("failed to update profile config");

    let update = run_cli_without_agent_dir(
        &temp,
        &[
            "update",
            "--install-id",
            "config-link-replace",
            "--config-replace",
        ],
    );
    assert_success(&update);
    assert!(
        config.is_symlink(),
        "replace update replaced the main-profile config link"
    );
    assert_eq!(
        fs::read_link(&config).expect("replace update removed the config link"),
        linked_target
    );
    assert_eq!(
        fs::read(&linked_target).expect("replacement target config disappeared"),
        replacement,
        "replace update did not write profile bytes at the resolved target"
    );
}

#[test]
fn replace_remove_retry_discharges_restored_skills_roots() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    fs::write(&config, "user_setting: preserve\n").expect("failed to seed user config");

    let root_p = temp.0.join("replace-skills-p");
    let root_q = temp.0.join("replace-skills-q");
    fs::create_dir_all(&root_p).expect("failed to create skills root P");
    fs::create_dir_all(&root_q).expect("failed to create skills root Q");
    let root_p_path = resolve_test_path(&root_p);
    let root_q_path = resolve_test_path(&root_q);
    let root_p_arg = root_p.to_str().expect("skills path is not UTF-8");
    let root_q_arg = root_q.to_str().expect("skills path is not UTF-8");
    let install_id = "replace-remove-restored-skills-roots";
    let managed_bytes = b"profile-managed file\n";
    let source = local_profile_source(&temp, "{}\n", &[("managed.txt", managed_bytes)]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &[
            "--install-id",
            install_id,
            "--config-merge",
            "--extra-skills-dir",
            root_p_arg,
            "--extra-skills-dir",
            root_q_arg,
        ],
    );
    assert_success(&installed);

    let after_merge = fs::read_to_string(&config).expect("merge removed active config");
    for path in [&root_p_path, &root_q_path] {
        assert_eq!(
            after_merge.matches(path.as_str()).count(),
            1,
            "merge did not register owned root {path} exactly once:\n{after_merge}"
        );
    }

    fs::write(
        &config,
        format!("user_setting: preserve\nskills:\n  customDirectories:\n    - {root_p_path}\n"),
    )
    .expect("failed to remove root Q before recording the replacement backup");
    let replaced = run_cli_without_agent_dir(
        &temp,
        &["update", "--install-id", install_id, "--config-replace"],
    );
    assert_success(&replaced);
    let replacement = fs::read_to_string(&config).expect("replace update removed active config");
    for path in [&root_p_path, &root_q_path] {
        assert_eq!(
            replacement.matches(path.as_str()).count(),
            1,
            "replace update did not retain owned root {path} exactly once:\n{replacement}"
        );
    }

    let manifest = manifest_path(&temp, &agent_dir);
    let replaced_ownership: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("replace manifest is missing"))
            .expect("replace manifest is invalid JSON");
    let backup_roots = replaced_ownership["config_replace"]["backup_skill_dirs"]
        .as_array()
        .expect("replace manifest omitted backup skills-root ownership");
    assert!(
        backup_roots
            .iter()
            .any(|root| root.as_str() == Some(root_p_path.as_str())),
        "replace backup did not record root P that it carries:\n{replaced_ownership}"
    );
    assert!(
        !backup_roots
            .iter()
            .any(|root| root.as_str() == Some(root_q_path.as_str())),
        "replace backup recorded root Q even though it was absent from the backup:\n{replaced_ownership}"
    );

    let managed = agent_dir.join("managed.txt");
    fs::write(&managed, b"user-edited managed file\n").expect("failed to edit the managed file");
    let first_remove = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&first_remove);
    let first_report = output_text(&first_remove);
    assert!(
        first_report.contains("partially removed"),
        "remove did not report its partial state:\n{first_report}"
    );
    let restored =
        fs::read_to_string(&config).expect("partial remove did not restore the backup config");
    assert!(
        restored.contains("user_setting: preserve")
            && !restored.contains(root_p_path.as_str())
            && !restored.contains(root_q_path.as_str()),
        "backup restoration resurrected an installer-owned skills root or lost user config:\n{restored}"
    );
    let partial_ownership: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("partial manifest is missing"))
            .expect("partial manifest is invalid JSON");
    assert!(
        partial_ownership.get("config_replace").is_none(),
        "partial manifest retained replace-backup bookkeeping after restoration:\n{partial_ownership}"
    );
    assert!(
        partial_ownership
            .get("config_skill_dirs")
            .is_none_or(|roots| { roots.as_array().is_some_and(|roots| roots.is_empty()) }),
        "partial manifest retained active skills-root ownership after restoring and scrubbing the backup:\n{partial_ownership}"
    );

    fs::write(
        &config,
        format!("user_setting: preserve\nskills:\n  customDirectories:\n    - {root_q_path}\n"),
    )
    .expect("failed to re-add root Q as a user registration");
    fs::write(&managed, managed_bytes).expect("failed to resolve managed-file conflict");
    let retry = run_cli_without_agent_dir(&temp, &["remove", "--install-id", install_id]);
    assert_success(&retry);
    let after_retry = fs::read_to_string(&config).expect("retry removed the user config");
    assert!(
        after_retry.contains("user_setting: preserve"),
        "retry did not preserve user config:\n{after_retry}"
    );
    assert_eq!(
        after_retry.matches(root_q_path.as_str()).count(),
        1,
        "retry removed or duplicated root Q after it became a user registration:\n{after_retry}"
    );
    assert!(
        !after_retry.contains(root_p_path.as_str()),
        "retry reintroduced or retained root P:\n{after_retry}"
    );
    assert!(
        !managed.exists(),
        "retry did not remove the restored managed file"
    );
    assert!(
        !manifest.exists(),
        "completed retry left the ownership manifest"
    );
}
#[test]
fn replace_remove_retry_clears_restored_config_bookkeeping() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).expect("failed to create isolated agent directory");
    let config = agent_dir.join("config.yml");
    let prior_config = b"# prior profile config\nprofileOnly: keep\n";
    fs::write(&config, prior_config).expect("failed to seed prior config");
    let managed_bytes = b"profile-managed file\n";
    let source = local_profile_source(
        &temp,
        "profileOnly: installed\n",
        &[("managed.txt", managed_bytes)],
    );
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "replace-retry", "--config-replace"],
    );
    assert_success(&installed);

    let managed = agent_dir.join("managed.txt");
    let local_edit = b"user-edited managed file\n";
    fs::write(&managed, local_edit).expect("failed to edit managed file");
    let first_remove =
        run_cli_without_agent_dir(&temp, &["remove", "--install-id", "replace-retry"]);
    assert_success(&first_remove);
    let first_report = output_text(&first_remove);
    assert!(
        first_report.contains("partially removed"),
        "first remove did not report its partial state:\n{first_report}"
    );
    assert_eq!(
        fs::read(&config).expect("first remove deleted the restored config"),
        prior_config,
        "first remove did not restore the pre-replacement config"
    );
    assert_eq!(
        fs::read(&managed).expect("first remove deleted the modified managed file"),
        local_edit,
        "first remove overwrote the modified managed file"
    );

    let manifest = manifest_path(&temp, &agent_dir);
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("partial manifest is missing"))
            .expect("partial manifest is not valid JSON");
    assert!(
        manifest_json.get("config_replace").is_none(),
        "partial manifest retained replacement metadata after restoring the prior config"
    );

    fs::write(&managed, managed_bytes).expect("failed to resolve managed-file conflict");
    let retry = run_cli_without_agent_dir(&temp, &["remove", "--install-id", "replace-retry"]);
    assert_success(&retry);
    assert!(
        !managed.exists(),
        "retry did not remove the now-unchanged managed file"
    );
    assert!(
        !manifest.exists(),
        "retry left the ownership manifest after all conflicts were resolved"
    );
    assert_eq!(
        fs::read(&config).expect("retry removed the restored config"),
        prior_config,
        "retry changed the already-restored prior config"
    );
}
#[cfg(unix)]
#[test]
fn install_alias_requires_profile_and_rejects_agent_dir_without_mutation() {
    let temp = TestDir::new();
    let bin_dir = temp.0.join("validation-bin");
    fs::create_dir_all(&bin_dir).expect("failed to create fake PATH");
    let omp_marker = temp.0.join("omp-invoked");
    let fake_omp = bin_dir.join("omp");
    fs::write(&fake_omp, "#!/bin/sh\n: > \"$OMP_TEST_MARKER\"\nexit 0\n")
        .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let source = source.to_str().expect("source path is not UTF-8");
    let target = temp.0.join("target");
    let target_text = target.to_str().expect("target path is not UTF-8");

    for (label, extra_args) in [
        (
            "profile with agent-dir",
            vec![
                "--target-profile",
                "demo",
                "--alias",
                "omp-demo",
                "--agent-dir",
                target_text,
            ],
        ),
        (
            "missing profile",
            vec!["--alias", "omp-demo", "--agent-dir", target_text],
        ),
    ] {
        let mut args = vec!["install", "--profile", PROFILE, "--source", source];
        args.extend(extra_args);
        let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
            .args(&args)
            .env("PATH", &bin_dir)
            .env("OMP_TEST_MARKER", &omp_marker)
            .output()
            .expect("failed to execute invalid install");
        assert_eq!(
            output.status.code(),
            Some(2),
            "{label} unexpectedly proceeded: {output:?}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        if label == "profile with agent-dir" {
            assert!(
                stderr.contains("--agent-dir"),
                "target-profile/agent-dir conflict was not identified:\n{stderr}"
            );
        } else {
            assert!(
                stderr.contains("--target-profile"),
                "{label} did not report its target-profile requirement:\n{stderr}"
            );
        }
        assert!(!omp_marker.exists(), "{label} invoked OMP");
        assert!(!target.exists(), "{label} created the target");
        assert!(
            !temp.state_home().exists(),
            "{label} created installer state"
        );
    }
}

#[cfg(unix)]
#[test]
fn installer_install_id_may_match_path_executable_without_shell_alias() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    add_path_executable(&path_dir, "teddy");
    let profile = "path-install-id";
    let agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile)
        .join("agent");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let source = source.to_str().expect("source path is not UTF-8");
    let omp_log = temp.0.join("omp-invocations.log");
    let alias_marker = temp.0.join("omp-alias-created");
    let fake_omp = path_dir.join("omp");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");
    let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            PROFILE,
            "--source",
            source,
            "--target-profile",
            profile,
            "--install-id",
            "teddy",
        ])
        .env("PATH", &path_dir)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_PROFILE_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_OMP_LOG", &omp_log)
        .env("OMP_TEST_ALIAS_MARKER", &alias_marker)
        .output()
        .expect("failed to execute install with PATH-matching install ID");
    assert_success(&output);
    assert_eq!(
        fs::read(agent_dir.join("payload.txt")).expect("install omitted the payload"),
        b"payload"
    );
    let registry: serde_json::Value = serde_json::from_slice(
        &fs::read(temp.state_home().join("omp-profile/registry.json"))
            .expect("install omitted registry"),
    )
    .expect("registry is not valid JSON");
    assert!(
        registry["aliases"]["teddy"].is_object(),
        "install ID matching the PATH executable was not registered"
    );
    assert_eq!(
        fs::read_to_string(&omp_log).expect("OMP config path resolution was not recorded"),
        format!("--profile {profile} config path\n"),
        "install ID incorrectly invoked OMP shell-alias creation"
    );
    assert!(
        !alias_marker.exists(),
        "install ID matching a PATH executable created a shell alias"
    );
}

#[cfg(unix)]
#[test]
fn lifecycle_commands_reject_old_alias_flag_without_state_mutation() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);
    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "legacy-flag-check"],
    );
    assert_success(&installed);
    let registry_path = temp.state_home().join("omp-profile/registry.json");
    let registry_before = fs::read(&registry_path).expect("registry is missing");
    let state_before = file_snapshot(&temp.state_home());
    let target_before = file_snapshot(&agent_dir);

    for args in [
        vec!["update", "--alias", "legacy-flag-check"],
        vec!["remove", "--alias", "legacy-flag-check"],
        vec!["status", "--alias", "legacy-flag-check"],
    ] {
        let output = run_cli_without_agent_dir(&temp, &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "legacy lifecycle option unexpectedly succeeded for {args:?}: {output:?}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("--alias"),
            "clap error did not identify the removed lifecycle option for {args:?}:\n{stderr}"
        );
        assert_eq!(
            fs::read(&registry_path).expect("registry disappeared"),
            registry_before,
            "{args:?} changed the registry"
        );
        assert_eq!(
            file_snapshot(&temp.state_home()),
            state_before,
            "{args:?} changed installer state"
        );
        assert_eq!(
            file_snapshot(&agent_dir),
            target_before,
            "{args:?} changed the install target"
        );
    }
}

#[cfg(unix)]
#[test]
fn shell_alias_dry_run_never_invokes_omp_alias_creation_or_mutates_state() {
    let temp = TestDir::new();
    let path_dir = create_path_dir(&temp);
    let profile = "dry-run-alias";
    let agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile)
        .join("agent");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);

    let output = run_install_from_source_with_path(
        &temp,
        &agent_dir,
        &source,
        "omp-dry-run",
        true,
        &path_dir,
    );
    assert_success(&output);
    assert!(
        !temp.0.join("omp-alias-created").exists(),
        "dry-run created the OMP shell alias"
    );
    let invocation_log = temp.0.join("omp-invocations.log");
    assert!(
        !invocation_log.exists()
            || fs::read_to_string(&invocation_log)
                .expect("failed to read OMP invocation log")
                .lines()
                .all(|line| line.ends_with("config path")),
        "dry-run invoked OMP shell-alias creation"
    );
    assert!(!agent_dir.exists(), "dry-run created the profile target");
    assert!(
        !temp.state_home().exists(),
        "dry-run created installer state"
    );
}

#[cfg(unix)]
#[test]
fn failed_omp_alias_creation_reports_partial_install_without_corrupting_json() {
    let temp = TestDir::new();
    let profile = "partial-alias";
    let shell_alias = "omp-recovery";
    let install_id = "retained-install";
    let agent_dir = temp
        .0
        .join("home/.omp/profiles")
        .join(profile)
        .join("agent");
    let source = local_named_profile_source(
        &temp,
        "source",
        "alpha",
        "fixture: true\n",
        &[("payload.txt", b"committed payload")],
    );
    let source = source.to_str().expect("source path is not UTF-8");
    let bin_dir = temp.0.join("failure-omp-bin");
    fs::create_dir_all(&bin_dir).expect("failed to create fake PATH");
    let invocation_log = temp.0.join("omp-invocations.log");
    let fake_omp = bin_dir.join("omp");
    fs::write(
        &fake_omp,
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> \"$OMP_TEST_OMP_LOG\"\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"config\" ] && [ \"$4\" = \"path\" ]; then\n\
         \tprintf '%s\\n' \"$OMP_TEST_PROFILE_AGENT_DIR\"\n\
         \texit 0\n\
         fi\n\
         if [ \"$#\" -eq 4 ] && [ \"$1\" = \"--profile\" ] && [ \"$2\" = \"$OMP_TEST_PROFILE\" ] && [ \"$3\" = \"--alias\" ] && [ \"$4\" = \"$OMP_TEST_ALIAS\" ]; then\n\
         \tprintf 'FAKE_OMP_STDOUT_MUST_NOT_LEAK\\n'\n\
         \tprintf 'FAKE_OMP_STDERR_MUST_NOT_LEAK\\n' >&2\n\
         \texit 23\n\
         fi\n\
         exit 64\n",
    )
    .expect("failed to write fake omp");
    fs::set_permissions(&fake_omp, fs::Permissions::from_mode(0o755))
        .expect("failed to make fake omp executable");

    let output = cli_command(&temp, Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "install",
            "--profile",
            "alpha",
            "--source",
            source,
            "--target-profile",
            profile,
            "--install-id",
            install_id,
            "--alias",
            shell_alias,
            "--json",
        ])
        .env("PATH", &bin_dir)
        .env("OMP_TEST_PROFILE", profile)
        .env("OMP_TEST_ALIAS", shell_alias)
        .env("OMP_TEST_PROFILE_AGENT_DIR", &agent_dir)
        .env("OMP_TEST_OMP_LOG", &invocation_log)
        .output()
        .expect("failed to execute installer with failing OMP alias");
    assert!(
        !output.status.success(),
        "install reported success despite OMP alias failure: {output:?}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.is_empty(),
        "failed JSON install wrote non-JSON or partial JSON to stdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("FAKE_OMP_STDOUT_MUST_NOT_LEAK")
            && !stderr.contains("FAKE_OMP_STDOUT_MUST_NOT_LEAK")
            && !stderr.contains("FAKE_OMP_STDERR_MUST_NOT_LEAK"),
        "captured OMP output escaped into installer output:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.contains("profile install is complete")
            && stderr.contains("shell alias could not be created"),
        "failure omitted explicit partial-completion diagnostics:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "recover by running 'omp --profile {profile} --alias {shell_alias}' manually"
        )),
        "failure omitted the exact manual recovery command:\n{stderr}"
    );
    assert!(
        fs::read(agent_dir.join("payload.txt"))
            .is_ok_and(|payload| payload == b"committed payload"),
        "failed shell-alias creation rolled back the committed profile payload"
    );
    let registry: serde_json::Value = serde_json::from_slice(
        &fs::read(temp.state_home().join("omp-profile/registry.json"))
            .expect("committed install registry is missing"),
    )
    .expect("committed registry is not valid JSON");
    assert!(
        registry["aliases"][install_id].is_object(),
        "failed shell-alias creation removed the committed install registry entry"
    );
    assert_eq!(
        fs::read_to_string(&invocation_log).expect("fake OMP invocation log is missing"),
        format!("--profile {profile} config path\n--profile {profile} --alias {shell_alias}\n"),
        "OMP alias creation did not follow profile resolution after install commit"
    );
}

#[test]
fn public_install_status_and_profiles_json_use_install_id_terminology() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("custom-agent");
    let source = local_profile_source(&temp, "fixture: true\n", &[("payload.txt", b"payload")]);

    let installed = install_from_source(
        &temp,
        &agent_dir,
        &source,
        &["--install-id", "json-install-id", "--json"],
    );
    assert_success(&installed);
    let install_json: serde_json::Value =
        serde_json::from_slice(&installed.stdout).expect("install JSON is invalid");
    assert_eq!(install_json["command"], "install");
    assert!(
        install_json["lines"]
            .as_array()
            .is_some_and(|lines| lines.iter().any(|line| {
                line.as_str()
                    .is_some_and(|line| line.contains("install ID 'json-install-id'"))
            })),
        "install JSON did not report the public install ID: {install_json}"
    );
    assert!(
        install_json.get("alias").is_none(),
        "install JSON exposed the legacy registry alias property: {install_json}"
    );

    let status = run_cli_without_agent_dir(
        &temp,
        &["status", "--install-id", "json-install-id", "--json"],
    );
    assert_success(&status);
    let status_json: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("status JSON is invalid");
    assert_eq!(status_json["install_id"], "json-install-id");
    assert!(
        status_json.get("alias").is_none(),
        "status JSON exposed the legacy registry alias property: {status_json}"
    );

    let profiles = run_cli_without_agent_dir(&temp, &["profiles", "list", "--json"]);
    assert_success(&profiles);
    let profiles_json: serde_json::Value =
        serde_json::from_slice(&profiles.stdout).expect("profiles JSON is invalid");
    let managed = profiles_json["target_profiles"]
        .as_array()
        .expect("profiles JSON omitted its target_profiles array")
        .iter()
        .flat_map(|profile| profile["managed"].as_array().into_iter().flatten())
        .collect::<Vec<_>>();
    assert!(
        managed
            .iter()
            .any(|install| install["install_id"] == "json-install-id"),
        "profiles JSON omitted the install ID: {profiles_json}"
    );
    assert!(
        managed.iter().all(|install| install.get("alias").is_none()),
        "profiles JSON exposed the legacy registry alias property: {profiles_json}"
    );
}

#[test]
fn status_json_reports_installed_profile_version() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let install_id = "status-version-json";
    let version = "1.2.3";
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"payload")],
        version,
    );

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    let status =
        run_cli_without_agent_dir(&temp, &["status", "--install-id", install_id, "--json"]);
    assert_success(&status);
    let status_json: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("status JSON is invalid");
    assert_eq!(
        status_json["installed_version"], version,
        "status JSON omitted the installed profile version: {status_json}"
    );
}

#[test]
fn status_human_reports_installed_profile_version() {
    let temp = TestDir::new();
    let agent_dir = temp.0.join("agent");
    let install_id = "status-version-human";
    let version = "1.2.3";
    let source = local_profile_source_with_version(
        &temp,
        "fixture: true\n",
        &[("payload.txt", b"payload")],
        version,
    );

    let installed = install_from_source(&temp, &agent_dir, &source, &["--install-id", install_id]);
    assert_success(&installed);

    let status = run_cli_without_agent_dir(&temp, &["status", "--install-id", install_id]);
    assert_success(&status);
    let status_text = output_text(&status);
    assert!(
        status_text.contains(&format!("installed version: {version}")),
        "status output omitted the installed profile version:\n{status_text}"
    );
}
