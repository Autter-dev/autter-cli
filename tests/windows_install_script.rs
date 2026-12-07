#![cfg(windows)]

#[macro_use]
#[path = "integration/repos/mod.rs"]
mod repos;

use repos::test_repo::{
    DaemonTestScope, GitTestMode, TestRepo, get_binary_path, real_git_executable,
};
use serde_json::Value;
use serial_test::serial;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

struct CommandResult {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn install_script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("install.ps1")
}

fn installed_autter_path(repo: &TestRepo) -> PathBuf {
    repo.test_home_path()
        .join(".autter")
        .join("bin")
        .join("autter.exe")
}

fn installed_git_wrapper_path(repo: &TestRepo) -> PathBuf {
    repo.test_home_path()
        .join(".autter")
        .join("bin")
        .join("git.exe")
}

fn foreground_daemon_stdout_path(repo: &TestRepo) -> PathBuf {
    repo.test_home_path().join("foreground-daemon.stdout.log")
}

fn foreground_daemon_stderr_path(repo: &TestRepo) -> PathBuf {
    repo.test_home_path().join("foreground-daemon.stderr.log")
}

fn foreground_daemon_logs(repo: &TestRepo) -> (String, String) {
    let stdout = fs::read_to_string(foreground_daemon_stdout_path(repo)).unwrap_or_default();
    let stderr = fs::read_to_string(foreground_daemon_stderr_path(repo)).unwrap_or_default();
    (stdout, stderr)
}

fn daemon_log_dir(repo: &TestRepo) -> PathBuf {
    repo.test_home_path()
        .join(".autter")
        .join("internal")
        .join("daemon")
        .join("logs")
}

fn wait_for_daemon_log_file(repo: &TestRepo, timeout: Duration) -> PathBuf {
    let deadline = Instant::now() + timeout;
    let pid_meta_path = repo
        .test_home_path()
        .join(".autter")
        .join("internal")
        .join("daemon")
        .join("daemon.pid.json");

    loop {
        if pid_meta_path.exists() {
            let meta_raw =
                fs::read_to_string(&pid_meta_path).expect("failed to read daemon pid metadata");
            let meta: Value =
                serde_json::from_str(&meta_raw).expect("failed to parse daemon pid metadata");
            let pid = meta
                .get("pid")
                .and_then(Value::as_u64)
                .expect("daemon pid metadata missing pid");
            let log_path = daemon_log_dir(repo).join(format!("{}.log", pid));
            if log_path.exists() {
                return log_path;
            }
        }

        if Instant::now() >= deadline {
            panic!(
                "daemon log file was not created within {:?} under {}",
                timeout,
                daemon_log_dir(repo).display()
            );
        }

        thread::sleep(Duration::from_millis(100));
    }
}

fn wait_for_file_to_contain(path: &PathBuf, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let contents = fs::read_to_string(path).unwrap_or_default();
        if contents.contains(needle) {
            return;
        }

        if Instant::now() >= deadline {
            panic!(
                "file {} did not contain {:?} within {:?}\ncontents:\n{}",
                path.display(),
                needle,
                timeout,
                contents
            );
        }

        thread::sleep(Duration::from_millis(100));
    }
}

fn configure_install_env(command: &mut Command, repo: &TestRepo) {
    let home = repo.test_home_path().to_string_lossy().to_string();
    let (home_drive, home_path) = if home.len() >= 2 && home.as_bytes()[1] == b':' {
        (home[..2].to_string(), home[2..].to_string())
    } else {
        ("".to_string(), home.clone())
    };
    let git_dir = PathBuf::from(real_git_executable())
        .parent()
        .expect("real git executable should have a parent")
        .to_path_buf();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path_with_git = if path.is_empty() {
        git_dir.into_os_string()
    } else {
        let mut combined = git_dir.into_os_string();
        combined.push(";");
        combined.push(path);
        combined
    };

    command.env("AUTTER_LOCAL_BINARY", get_binary_path());
    command.env("AUTTER_SKIP_PATH_UPDATE", "1");
    command.env("PATH", path_with_git);
    command.env("HOME", repo.test_home_path());
    command.env("USERPROFILE", repo.test_home_path());
    command.env("HOMEDRIVE", home_drive);
    command.env("HOMEPATH", home_path);
    command.env(
        "GIT_CONFIG_GLOBAL",
        repo.test_home_path().join(".gitconfig"),
    );
    command.env(
        "APPDATA",
        repo.test_home_path().join("AppData").join("Roaming"),
    );
    command.env(
        "LOCALAPPDATA",
        repo.test_home_path().join("AppData").join("Local"),
    );
    command.env("AUTTER_TEST_DB_PATH", repo.test_db_path());
    command.env("AUTTER_TEST_DB_PATH", repo.test_db_path());
    command.env("AUTTER_DAEMON_HOME", repo.daemon_home_path());
    command.env(
        "AUTTER_DAEMON_CONTROL_SOCKET",
        repo.daemon_control_socket_path(),
    );
    command.env(
        "AUTTER_DAEMON_TRACE_SOCKET",
        repo.daemon_trace_socket_path(),
    );
}

fn run_command_with_timeout(command: &mut Command, timeout: Duration) -> CommandResult {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("failed to spawn command");
    let deadline = Instant::now() + timeout;

    loop {
        match child.try_wait().expect("failed to poll child status") {
            Some(status) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut handle) = child.stdout.take() {
                    let _ = handle.read_to_string(&mut stdout);
                }
                if let Some(mut handle) = child.stderr.take() {
                    let _ = handle.read_to_string(&mut stderr);
                }
                return CommandResult {
                    status,
                    stdout,
                    stderr,
                };
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();

                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut handle) = child.stdout.take() {
                    let _ = handle.read_to_string(&mut stdout);
                }
                if let Some(mut handle) = child.stderr.take() {
                    let _ = handle.read_to_string(&mut stderr);
                }

                panic!(
                    "command timed out after {:?}\nstdout:\n{}\nstderr:\n{}",
                    timeout, stdout, stderr
                );
            }
            None => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn run_install_script(repo: &TestRepo, timeout: Duration) -> CommandResult {
    let mut command = Command::new("powershell");
    command
        .arg("-NoProfile")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(install_script_path())
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    configure_install_env(&mut command, repo);
    run_command_with_timeout(&mut command, timeout)
}

fn run_installed_autter(repo: &TestRepo, args: &[&str], timeout: Duration) -> CommandResult {
    let mut command = Command::new(installed_autter_path(repo));
    command.args(args).current_dir(repo.test_home_path());
    configure_install_env(&mut command, repo);
    run_command_with_timeout(&mut command, timeout)
}

fn run_installed_git_wrapper(repo: &TestRepo, args: &[&str], timeout: Duration) -> CommandResult {
    let mut command = Command::new(installed_git_wrapper_path(repo));
    command.args(args).current_dir(repo.path());
    configure_install_env(&mut command, repo);
    run_command_with_timeout(&mut command, timeout)
}

fn spawn_installed_daemon(repo: &TestRepo) -> Child {
    let stdout_log = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(foreground_daemon_stdout_path(repo))
        .expect("failed to create daemon stdout log");
    let stderr_log = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(foreground_daemon_stderr_path(repo))
        .expect("failed to create daemon stderr log");
    let mut command = Command::new(installed_autter_path(repo));
    command
        .args(["bg", "run"])
        .current_dir(repo.test_home_path())
        .stdout(Stdio::from(stdout_log))
        .stderr(Stdio::from(stderr_log));
    configure_install_env(&mut command, repo);
    command.spawn().expect("failed to spawn installed daemon")
}

fn kill_installed_processes(repo: &TestRepo) {
    let script = format!(
        "$targets = @('{}','{}'); \
         Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | \
         Where-Object {{ $_.ExecutablePath -and ($targets -contains $_.ExecutablePath) }} | \
         ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
        installed_autter_path(repo).display(),
        repo.test_home_path()
            .join(".autter")
            .join("bin")
            .join("git.exe")
            .display()
    );
    let _ = Command::new("powershell")
        .arg("-NoProfile")
        .arg("-Command")
        .arg(script)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn wait_for_child_to_stay_alive(repo: &TestRepo, child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("failed to poll foreground daemon") {
            Some(status) => {
                let (stdout, stderr) = foreground_daemon_logs(repo);
                panic!(
                    "foreground daemon exited before reinstall started: {}\nstdout:\n{}\nstderr:\n{}",
                    status, stdout, stderr
                );
            }
            None if Instant::now() >= deadline => return,
            None => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn wait_for_child_exit(repo: &TestRepo, child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("failed to poll foreground daemon") {
            Some(_) => return,
            None if Instant::now() >= deadline => {
                let (stdout, stderr) = foreground_daemon_logs(repo);
                panic!(
                    "foreground daemon was not stopped by reinstall within {:?}\nstdout:\n{}\nstderr:\n{}",
                    timeout, stdout, stderr
                );
            }
            None => thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[test]
#[serial]
fn windows_install_script_reinstall_stops_running_daemon() {
    let repo =
        TestRepo::new_with_mode_and_daemon_scope(GitTestMode::Daemon, DaemonTestScope::NoDaemon);

    let initial_install = run_install_script(&repo, Duration::from_secs(90));
    assert!(
        initial_install.status.success(),
        "initial install should succeed\nstdout:\n{}\nstderr:\n{}",
        initial_install.stdout,
        initial_install.stderr
    );

    let installed_autter = installed_autter_path(&repo);
    assert!(
        installed_autter.exists(),
        "autter.exe should be installed at {}",
        installed_autter.display()
    );

    let mut daemon = spawn_installed_daemon(&repo);
    wait_for_child_to_stay_alive(&repo, &mut daemon, Duration::from_secs(2));

    let reinstall = run_install_script(&repo, Duration::from_secs(90));
    assert!(
        reinstall.status.success(),
        "reinstall with daemon running should succeed\nstdout:\n{}\nstderr:\n{}",
        reinstall.stdout,
        reinstall.stderr
    );

    wait_for_child_exit(&repo, &mut daemon, Duration::from_secs(20));

    let version = run_installed_autter(&repo, &["--version"], Duration::from_secs(15));
    assert!(
        version.status.success(),
        "installed autter should remain usable after reinstall\nstdout:\n{}\nstderr:\n{}",
        version.stdout,
        version.stderr
    );

    kill_installed_processes(&repo);
}

#[test]
#[serial]
fn windows_daemon_creates_log_file() {
    let repo =
        TestRepo::new_with_mode_and_daemon_scope(GitTestMode::Daemon, DaemonTestScope::NoDaemon);

    let initial_install = run_install_script(&repo, Duration::from_secs(90));
    assert!(
        initial_install.status.success(),
        "initial install should succeed\nstdout:\n{}\nstderr:\n{}",
        initial_install.stdout,
        initial_install.stderr
    );

    let mut daemon = spawn_installed_daemon(&repo);
    wait_for_child_to_stay_alive(&repo, &mut daemon, Duration::from_secs(2));

    let log_path = wait_for_daemon_log_file(&repo, Duration::from_secs(15));
    wait_for_file_to_contain(&log_path, "daemon log initialized", Duration::from_secs(15));

    kill_installed_processes(&repo);
    let _ = daemon.wait();
}

fn seed_existing_wrapper(repo: &TestRepo) {
    let bin_dir = repo.test_home_path().join(".autter").join("bin");
    fs::create_dir_all(&bin_dir).expect("failed to create install dir");
    fs::write(bin_dir.join("autter.exe"), b"").expect("failed to create autter.exe stub");
    fs::write(bin_dir.join("git.exe"), b"").expect("failed to create git.exe stub");
}

#[test]
#[serial]
fn windows_git_extension_upgrade_requires_direct_autter_binary() {
    let repo =
        TestRepo::new_with_mode_and_daemon_scope(GitTestMode::Daemon, DaemonTestScope::NoDaemon);

    // Pre-seed wrapper state so the installer treats this as an existing-user
    // upgrade and refreshes git.exe — this test exercises wrapper behavior.
    seed_existing_wrapper(&repo);

    let initial_install = run_install_script(&repo, Duration::from_secs(90));
    assert!(
        initial_install.status.success(),
        "initial install should succeed\nstdout:\n{}\nstderr:\n{}",
        initial_install.stdout,
        initial_install.stderr
    );

    let result = run_installed_git_wrapper(
        &repo,
        &["ai", "upgrade", "--force"],
        Duration::from_secs(15),
    );
    let combined = format!("{}{}", result.stdout, result.stderr);

    assert!(
        !result.status.success(),
        "`autter upgrade` should fail fast on Windows\nstdout:\n{}\nstderr:\n{}",
        result.stdout,
        result.stderr
    );
    assert!(
        combined.contains("`autter upgrade` is not supported on Windows"),
        "expected Windows upgrade guard message, got:\n{}",
        combined
    );
    assert!(
        combined.contains("autter upgrade"),
        "expected direct command hint, got:\n{}",
        combined
    );
}

#[test]
#[serial]
fn windows_install_script_skips_wrapper_for_new_users() {
    let repo =
        TestRepo::new_with_mode_and_daemon_scope(GitTestMode::Daemon, DaemonTestScope::NoDaemon);

    let install = run_install_script(&repo, Duration::from_secs(90));
    assert!(
        install.status.success(),
        "fresh install should succeed\nstdout:\n{}\nstderr:\n{}",
        install.stdout,
        install.stderr
    );

    assert!(
        installed_autter_path(&repo).exists(),
        "autter.exe should be installed at {}",
        installed_autter_path(&repo).display()
    );

    let bin_dir = repo.test_home_path().join(".autter").join("bin");
    assert!(
        !bin_dir.join("git.exe").exists(),
        "fresh install should NOT create the git.exe wrapper"
    );
    assert!(
        !bin_dir.join("git-og.cmd").exists(),
        "fresh install should NOT create git-og.cmd"
    );
}

#[test]
#[serial]
fn windows_install_script_refreshes_wrapper_for_existing_users() {
    let repo =
        TestRepo::new_with_mode_and_daemon_scope(GitTestMode::Daemon, DaemonTestScope::NoDaemon);

    seed_existing_wrapper(&repo);

    let install = run_install_script(&repo, Duration::from_secs(90));
    assert!(
        install.status.success(),
        "existing-wrapper install should succeed\nstdout:\n{}\nstderr:\n{}",
        install.stdout,
        install.stderr
    );

    assert!(
        installed_git_wrapper_path(&repo).exists(),
        "git.exe wrapper should be refreshed for existing users"
    );
}

#[test]
fn windows_install_script_does_not_shadow_reserved_pid_variable() {
    let script = fs::read_to_string(install_script_path()).expect("failed to read install.ps1");
    assert!(
        !script.contains("foreach ($pid in"),
        "install.ps1 should not iterate with the reserved $PID variable name"
    );
}

#[test]
fn windows_install_script_restarts_the_service_it_stopped_or_on_self_update() {
    let script = fs::read_to_string(install_script_path()).expect("failed to read install.ps1");
    assert!(
        script.contains(
            "$env:AUTTER_RESTART_DAEMON_AFTER_INSTALL -ne '1' -and -not $serviceWasRunning"
        ),
        "install.ps1 should restart the service only for a self-update or when it stopped a running one"
    );
    assert!(
        script.contains("$serviceWasRunning = Stop-ServiceForReplace -AutterExe $finalExe"),
        "install.ps1 should stop the background service before replacing its binary"
    );
    assert!(
        script.contains("Start-DaemonIfRequested"),
        "install.ps1 should funnel daemon restart attempts through the gated helper"
    );
}

#[test]
fn windows_install_script_renames_a_running_binary_aside_and_fails_loudly() {
    let script = fs::read_to_string(install_script_path()).expect("failed to read install.ps1");
    assert!(script.contains("[IO.File]::Move($Destination, $aside)"));
    assert!(
        script.contains("$swap = Install-ExecutableFile -Source $tmpFile -Destination $finalExe")
    );
    assert!(script.contains("Fix: run 'autter bg shutdown', then run the installer again."));
    assert!(
        !script.contains("Move-Item -Force -Path $tmpFile -Destination $finalExe"),
        "a plain Move-Item over a running binary fails on Windows"
    );
}

#[test]
fn windows_install_script_removes_the_npm_marker_after_installing() {
    let script = fs::read_to_string(install_script_path()).expect("failed to read install.ps1");
    let moved = script
        .find("$swap = Install-ExecutableFile -Source $tmpFile -Destination $finalExe")
        .expect("install.ps1 moves the new binary into place");
    let removed = script
        .find(r"Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $HOME '.autter\npm-install.json')")
        .expect("install.ps1 must remove the npm package's marker");
    assert!(
        removed > moved,
        "the marker goes once this installer owns the binary"
    );
}

/// A stand-in for autter.exe, built with the toolchain that runs the tests:
/// it answers `--version`, appends every other invocation to the file named
/// by `FAKE_AUTTER_CALLS`, and fails `exchange-nonce` when
/// `FAKE_EXCHANGE_FAILS=1`. None when `rustc` is not on PATH.
fn fake_autter_exe(dir: &std::path::Path) -> Option<PathBuf> {
    let source = dir.join("fake_autter.rs");
    fs::write(
        &source,
        r#"use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first().map(String::as_str);
    if first == Some("--version") {
        println!("9.9.9");
        return;
    }
    if let Ok(log) = std::env::var("FAKE_AUTTER_CALLS") {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(file, "{}", args.join(" "));
        }
    }
    if first == Some("exchange-nonce") && std::env::var("FAKE_EXCHANGE_FAILS").as_deref() == Ok("1") {
        std::process::exit(1);
    }
}
"#,
    )
    .expect("write the stand-in's source");
    let exe = dir.join("fake-autter.exe");
    let built = Command::new("rustc")
        .arg("--edition=2021")
        .arg("-o")
        .arg(&exe)
        .arg(&source)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    (built.success() && exe.is_file()).then_some(exe)
}

/// Run install.ps1 with the stand-in binary in a temporary home, with an
/// install token in the environment whose exchange fails (so a normal install
/// goes on to `login`, then `onboard`). Returns the result and the
/// sign-in/onboarding commands the installer ran. None when the stand-in
/// could not be built.
fn install_stand_in(envs: &[(&str, &str)]) -> Option<(CommandResult, Vec<String>)> {
    let home = tempfile::tempdir().expect("temporary home");
    let tools = tempfile::tempdir().expect("temporary tools dir");
    let binary = fake_autter_exe(tools.path())?;
    let calls_log = tools.path().join("calls.log");
    let home_text = home.path().to_string_lossy().to_string();
    let (home_drive, home_path) = if home_text.len() >= 2 && home_text.as_bytes()[1] == b':' {
        (home_text[..2].to_string(), home_text[2..].to_string())
    } else {
        (String::new(), home_text.clone())
    };
    let mut command = Command::new("powershell");
    command
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(install_script_path())
        .current_dir(home.path())
        .stdin(Stdio::null())
        .env("AUTTER_LOCAL_BINARY", &binary)
        .env("AUTTER_SKIP_PATH_UPDATE", "1")
        .env("AUTTER_NO_INSTALL_PING", "1")
        .env("FAKE_AUTTER_CALLS", &calls_log)
        .env("FAKE_EXCHANGE_FAILS", "1")
        .env("INSTALL_NONCE", "unused")
        .env("API_BASE", "http://127.0.0.1:9")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("HOMEDRIVE", home_drive)
        .env("HOMEPATH", home_path)
        .env("GIT_CONFIG_GLOBAL", home.path().join(".gitconfig"))
        .env("APPDATA", home.path().join("AppData").join("Roaming"))
        .env("LOCALAPPDATA", home.path().join("AppData").join("Local"))
        .env_remove("AUTTER_INSTALL_ONLY")
        .env_remove("AUTTER_INSTALL_DRY_RUN")
        .env_remove("AUTTER_RESTART_DAEMON_AFTER_INSTALL");
    for (key, value) in envs {
        command.env(key, value);
    }
    let result = run_command_with_timeout(&mut command, Duration::from_secs(120));
    assert!(
        home.path()
            .join(".autter")
            .join("bin")
            .join("autter.exe")
            .is_file(),
        "the binary must be installed\nstdout:\n{}\nstderr:\n{}",
        result.stdout,
        result.stderr
    );
    let calls = fs::read_to_string(&calls_log)
        .unwrap_or_default()
        .lines()
        .map(|line| line.split(' ').next().unwrap_or_default().to_string())
        .filter(|call| matches!(call.as_str(), "exchange-nonce" | "login" | "onboard"))
        .collect();
    Some((result, calls))
}

#[test]
fn windows_install_only_skips_sign_in_and_onboarding() {
    // Without the variable the stand-in sees all three, which shows the
    // stand-in records what the installer runs.
    let Some((result, calls)) = install_stand_in(&[]) else {
        eprintln!("skipped: rustc is not on PATH to build the stand-in autter.exe");
        return;
    };
    assert!(
        result.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        result.stdout,
        result.stderr
    );
    assert_eq!(calls, vec!["exchange-nonce", "login", "onboard"]);

    let (result, calls) =
        install_stand_in(&[("AUTTER_INSTALL_ONLY", "1")]).expect("the stand-in built once already");
    assert!(
        result.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        result.stdout,
        result.stderr
    );
    assert!(calls.is_empty(), "install-only ran {calls:?}");
    assert!(
        !result.stdout.contains("Launching login"),
        "{}",
        result.stdout
    );
    let last = result
        .stdout
        .lines()
        .map(str::trim_end)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string();
    assert!(
        last.starts_with("autter 9.9.9 installed at ")
            && last.ends_with(r"\.autter\bin\autter.exe"),
        "the last line must be `autter <version> installed at <path>`, got {last:?}\nstdout:\n{}",
        result.stdout
    );
}

#[test]
fn windows_install_only_guards_every_sign_in_and_onboarding_call() {
    let script = fs::read_to_string(install_script_path()).expect("failed to read install.ps1");
    assert!(script.contains("$installOnly = ($env:AUTTER_INSTALL_ONLY -eq '1')"));
    assert!(script.contains("if (-not $installOnly -and $env:INSTALL_NONCE -and $env:API_BASE) {"));
    assert!(script.contains("if ($needLogin -and -not $installOnly) {"));
    let onboard = script
        .find("& $finalExe onboard")
        .expect("install.ps1 runs onboarding");
    let guard = script[..onboard]
        .rfind("if (-not $installOnly) {")
        .expect("onboarding is inside the install-only guard");
    assert!(
        !script[guard..onboard].contains("\n}"),
        "the guard must still be open where onboarding runs"
    );
    assert_eq!(script.matches("& $finalExe onboard").count(), 1);
    assert_eq!(script.matches("& $finalExe login").count(), 1);
    assert_eq!(script.matches("& $finalExe exchange-nonce").count(), 1);
}
