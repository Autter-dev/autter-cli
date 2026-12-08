use crate::authorship::imara_diff_utils::{LineChangeTag, compute_line_changes};
use crate::error::AutterError;
use crate::process_timeout::{is_timeout, output_bounded};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::CstRootNode;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

// Minimum version requirements
pub const MIN_CURSOR_VERSION: (u32, u32) = (1, 7);
pub const MIN_CODE_VERSION: (u32, u32) = (1, 99);
pub const MIN_CLAUDE_VERSION: (u32, u32) = (2, 0);
pub const MIN_CODEX_VERSION: (u32, u32) = (0, 124);

/// First VS Code version whose built-in Copilot agent fires native agent hooks.
/// At/above this version the autter-vscode extension stops its own AI-edit
/// capture and defers to VS Code hooks, so the settings written by
/// `update_vscode_chat_hook_settings` become load-bearing. Must stay in sync
/// with MIN_VSCODE_NATIVE_HOOKS_VERSION in agent-support/vscode/src/consts.ts.
pub const MIN_VSCODE_NATIVE_HOOKS_VERSION: (u32, u32, u32) = (1, 109, 3);

/// The user-level hook directory VS Code loads native agent hooks from
/// (shared with Copilot CLI). `autter install-hooks` writes autter.json there.
pub const VSCODE_USER_COPILOT_HOOKS_LOCATION: &str = "~/.copilot/hooks";

/// Parse a version string into (major, minor, patch), tolerating trailing
/// text and missing patch components (e.g. "1.109.3", "1.110", "1.99.0-insider").
pub fn parse_version_triple(version_str: &str) -> Option<(u32, u32, u32)> {
    let (major, minor) = parse_version(version_str)?;
    let patch = version_str
        .split_whitespace()
        .find_map(|token| {
            let cleaned = token
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.')
                .trim_start_matches('v');
            let parts: Vec<&str> = cleaned.split('.').collect();
            if parts.len() < 2 || parts[0].parse::<u32>().is_err() {
                return None;
            }
            parts.get(2).and_then(|p| {
                p.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u32>()
                    .ok()
            })
        })
        .unwrap_or(0);
    Some((major, minor, patch))
}

/// Get version from a binary's --version output
pub fn get_binary_version(binary: &str) -> Result<String, AutterError> {
    let output = output_bounded(Command::new(binary).arg("--version"))
        .map_err(|e| AutterError::Generic(format!("Failed to run {} --version: {}", binary, e)))?;

    if !output.status.success() {
        return Err(AutterError::Generic(format!(
            "{} --version failed with status: {}",
            binary, output.status
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.trim().to_string())
}

/// Get version from an editor CLI command's --version output
pub fn get_editor_version(cli: &EditorCliCommand) -> Result<String, AutterError> {
    // A program that already answered `--version` with nothing is the
    // editor's window: running it again opens another window. The VS Code
    // and GitHub Copilot checks of one `install-hooks` each asked it.
    if editor_cli_known_answer(&cli.program) == Some(false) {
        return Err(editor_cli_silent_error(cli));
    }
    let output = output_bounded(&mut cli.command(&["--version"])).map_err(|e| {
        AutterError::Generic(format!("Failed to run {} --version: {}", cli.program, e))
    })?;

    if !output.status.success() {
        return Err(AutterError::Generic(format!(
            "{} --version failed with status: {}",
            cli.program, output.status
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = stdout.trim().to_string();
    record_editor_cli_answer(&cli.program, !version.is_empty());
    if version.is_empty() {
        return Err(editor_cli_silent_error(cli));
    }
    Ok(version)
}

/// Editor CLIs this process has asked for `--version`, and whether each
/// answered. A program that exits 0 and prints nothing is the editor's window
/// executable, not its command line (on Windows, `Code.exe` ahead of
/// `bin\code.cmd` on PATH): every further call opens another window, so once
/// one is seen no later call in this process runs it.
fn editor_cli_answers() -> &'static std::sync::Mutex<std::collections::HashMap<String, bool>> {
    static ANSWERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> =
        std::sync::OnceLock::new();
    ANSWERS.get_or_init(Default::default)
}

/// Whether `program` answered `--version` in this process, if it was asked.
fn editor_cli_known_answer(program: &str) -> Option<bool> {
    editor_cli_answers()
        .lock()
        .ok()
        .and_then(|answers| answers.get(program).copied())
}

fn record_editor_cli_answer(program: &str, answered: bool) {
    if let Ok(mut answers) = editor_cli_answers().lock() {
        answers.insert(program.to_string(), answered);
    }
}

fn editor_cli_silent_error(cli: &EditorCliCommand) -> AutterError {
    AutterError::Generic(format!(
        "`{} --version` printed nothing, so it is not the editor's command line (it may have opened the editor instead); autter will not call it again. Install the autter extension manually: download the .vsix from https://open-vsx.org/extension/autter/autter-vscode and choose \"Extensions: Install from VSIX...\" in the editor's command palette",
        cli.program
    ))
}

/// Make sure `cli` is a command line that answers before asking it anything
/// that would open a window if it is not. Asks `--version` until the program
/// has answered once in this process.
pub fn ensure_editor_cli_answers(cli: &EditorCliCommand) -> Result<(), AutterError> {
    let known = || editor_cli_known_answer(&cli.program);
    if known().is_none() {
        // Only a silent answer rules the program out. A `--version` that
        // fails outright (the editor CLI is flaky) is left to the caller's
        // own retries, as before.
        let _ = get_editor_version(cli);
    }
    match known() {
        Some(false) => Err(editor_cli_silent_error(cli)),
        _ => Ok(()),
    }
}

/// Parse version string to extract major.minor version
/// Handles formats like "1.7.38", "1.104.3", "2.0.8 (Claude Code)"
pub fn parse_version(version_str: &str) -> Option<(u32, u32)> {
    for token in version_str.split_whitespace() {
        let version_part = token
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.')
            .trim_start_matches('v');

        let parts: Vec<&str> = version_part.split('.').collect();
        if parts.len() < 2 {
            continue;
        }

        let Ok(major) = parts[0].parse::<u32>() else {
            continue;
        };
        let Ok(minor) = parts[1].parse::<u32>() else {
            continue;
        };

        return Some((major, minor));
    }
    None
}

/// Compare version against minimum requirement
/// Returns true if version >= min_version
pub fn version_meets_requirement(version: (u32, u32), min_version: (u32, u32)) -> bool {
    if version.0 > min_version.0 {
        return true;
    }
    if version.0 == min_version.0 && version.1 >= min_version.1 {
        return true;
    }
    false
}

/// Check if a binary with the given name exists in the system PATH
pub fn binary_exists(name: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            // First check exact name as provided
            let candidate = dir.join(name);
            if candidate.exists() && candidate.is_file() {
                return true;
            }

            // On Windows, executables usually have extensions listed in PATHEXT
            #[cfg(windows)]
            {
                let pathext =
                    std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.BAT;.CMD;.COM".to_string());
                for ext in pathext.split(';') {
                    let ext = ext.trim();
                    if ext.is_empty() {
                        continue;
                    }
                    let ext = if ext.starts_with('.') {
                        ext.to_string()
                    } else {
                        format!(".{}", ext)
                    };
                    let candidate = dir.join(format!("{}{}", name, ext));
                    if candidate.exists() && candidate.is_file() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Represents a resolved command for running an editor's CLI.
/// When the editor CLI (e.g. `code`, `cursor`) is in PATH, this wraps that simple command.
/// When the CLI is not in PATH, this wraps a fallback that calls Electron with `cli.js` directly,
/// mimicking what the shell script wrappers do.
pub struct EditorCliCommand {
    pub program: String,
    pub args_prefix: Vec<String>,
    pub env_vars: Vec<(String, String)>,
    /// Whether the program needs to be wrapped in `cmd /C` on Windows (for .cmd/.bat files)
    #[cfg(windows)]
    pub use_cmd_wrapper: bool,
}

impl EditorCliCommand {
    /// Create a command from a CLI binary found in PATH
    #[cfg_attr(windows, allow(dead_code))]
    fn from_path(program: &str) -> Self {
        Self {
            program: program.to_string(),
            args_prefix: vec![],
            env_vars: vec![],
            #[cfg(windows)]
            use_cmd_wrapper: true,
        }
    }

    /// Create a command that runs the file at `program` directly. A `.cmd`
    /// or `.bat` path is run through `cmd.exe` by the standard library, which
    /// quotes its arguments safely; `cmd /C <name>` is not used, so PATH is
    /// not searched a second time.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn from_program(program: &Path) -> Self {
        Self {
            program: program.to_string_lossy().to_string(),
            args_prefix: vec![],
            env_vars: vec![],
            #[cfg(windows)]
            use_cmd_wrapper: false,
        }
    }

    /// The command for what [`plan_windows_editor_cli`] found.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn from_windows_plan(plan: &WindowsEditorCli) -> Self {
        match plan {
            WindowsEditorCli::Wrapper(path) | WindowsEditorCli::Executable(path) => {
                Self::from_program(path)
            }
            WindowsEditorCli::CliJs { electron, cli_js } => Self::from_cli_js(electron, cli_js),
        }
    }

    /// Create a command from an Electron binary and cli.js path
    fn from_cli_js(electron_path: &Path, cli_js_path: &Path) -> Self {
        Self {
            program: electron_path.to_string_lossy().to_string(),
            args_prefix: vec![cli_js_path.to_string_lossy().to_string()],
            env_vars: vec![("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string())],
            #[cfg(windows)]
            use_cmd_wrapper: false,
        }
    }

    /// Build a std::process::Command with the given extra arguments
    pub fn command(&self, extra_args: &[&str]) -> Command {
        #[cfg(windows)]
        if self.use_cmd_wrapper {
            let mut cmd = Command::new("cmd");
            let mut args: Vec<&str> = vec!["/C", &self.program];
            args.extend(self.args_prefix.iter().map(|s| s.as_str()));
            args.extend(extra_args);
            cmd.args(&args);
            for (key, val) in &self.env_vars {
                cmd.env(key, val);
            }
            return cmd;
        }

        let mut cmd = Command::new(&self.program);
        for arg in &self.args_prefix {
            cmd.arg(arg);
        }
        cmd.args(extra_args);
        for (key, val) in &self.env_vars {
            cmd.env(key, val);
        }
        cmd
    }
}

/// Try to resolve the editor CLI command, first checking PATH, then falling back
/// to finding the Electron binary and `cli.js` directly in known install locations.
pub fn resolve_editor_cli(cli_name: &str) -> Option<EditorCliCommand> {
    // Windows: `cmd /C code` runs the first `code.*` on PATH, and when the
    // editor's install folder comes before its `bin` folder that is
    // `Code.exe`, the window, which opens a new window per call and prints
    // nothing. Work out which file PATH gives and use the command line that
    // belongs to it.
    #[cfg(windows)]
    {
        let dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        let pathext = windows_pathext(std::env::var("PATHEXT").ok().as_deref());
        if let Some(plan) =
            plan_windows_editor_cli(cli_name, &dirs, &pathext, &|path: &Path| path.is_file())
        {
            return Some(EditorCliCommand::from_windows_plan(&plan));
        }
        find_editor_cli_js(cli_name)
    }

    #[cfg(not(windows))]
    {
        if binary_exists(cli_name) {
            return Some(EditorCliCommand::from_path(cli_name));
        }

        find_editor_cli_js(cli_name)
    }
}

/// What an editor's CLI name (`code`, `cursor`, `windsurf`) resolves to on a
/// Windows PATH.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum WindowsEditorCli {
    /// The editor's `.cmd`/`.bat` command line.
    Wrapper(PathBuf),
    /// The editor's window executable and its `cli.js`, run as Node
    /// (`ELECTRON_RUN_AS_NODE`), which is what the `.cmd` wrapper does.
    CliJs { electron: PathBuf, cli_js: PathBuf },
    /// An executable with the CLI's name and nothing beside it that marks it
    /// as an editor install. Used only when PATH has no wrapper at all.
    Executable(PathBuf),
}

/// The extensions `cmd.exe` tries for a bare command name, in order, lower
/// case with their dot. `raw` is `%PATHEXT%`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn windows_pathext(raw: Option<&str>) -> Vec<String> {
    let parsed: Vec<String> = raw
        .unwrap_or("")
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            let ext = ext.to_ascii_lowercase();
            if ext.starts_with('.') {
                ext
            } else {
                format!(".{ext}")
            }
        })
        .collect();
    if parsed.is_empty() {
        [".com", ".exe", ".bat", ".cmd"]
            .iter()
            .map(|ext| ext.to_string())
            .collect()
    } else {
        parsed
    }
}

/// Decide how to run an editor's command line on Windows from what PATH
/// holds. Directories are searched in PATH order and, inside each, the
/// extensions in `pathext` order, as `cmd.exe` does. A `.cmd`/`.bat` hit is
/// the command line. An `.exe` hit is the editor's window when its folder
/// holds `bin\<name>.cmd`, `resources\app\bin\<name>.cmd` or
/// `resources\app\out\cli.js`; the command line beside it is used and the
/// window executable is never run on its own. Any other `.exe` is kept as a
/// last resort while the rest of PATH is searched for a wrapper.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn plan_windows_editor_cli(
    cli_name: &str,
    path_dirs: &[PathBuf],
    pathext: &[String],
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<WindowsEditorCli> {
    let mut last_resort: Option<WindowsEditorCli> = None;
    for dir in path_dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let Some((hit, ext)) = pathext.iter().find_map(|ext| {
            let candidate = dir.join(format!("{cli_name}{ext}"));
            is_file(&candidate).then_some((candidate, ext.as_str()))
        }) else {
            continue;
        };
        if matches!(ext, ".cmd" | ".bat") {
            return Some(WindowsEditorCli::Wrapper(hit));
        }
        let wrapper_name = format!("{cli_name}.cmd");
        let wrappers = [
            dir.join("bin").join(&wrapper_name),
            dir.join("resources")
                .join("app")
                .join("bin")
                .join(&wrapper_name),
        ];
        if let Some(wrapper) = wrappers.into_iter().find(|path| is_file(path)) {
            return Some(WindowsEditorCli::Wrapper(wrapper));
        }
        let cli_js = dir.join("resources").join("app").join("out").join("cli.js");
        if is_file(&cli_js) {
            return Some(WindowsEditorCli::CliJs {
                electron: hit,
                cli_js,
            });
        }
        if last_resort.is_none() {
            last_resort = Some(WindowsEditorCli::Executable(hit));
        }
    }
    last_resort
}

/// Search known installation directories for the Electron binary and cli.js
fn find_editor_cli_js(cli_name: &str) -> Option<EditorCliCommand> {
    let candidates = get_editor_cli_candidates(cli_name);

    for (electron_path, cli_js_path) in candidates {
        if electron_path.is_file() && cli_js_path.is_file() {
            tracing::debug!(
                "{}: CLI not in PATH, using cli.js fallback at {}",
                cli_name,
                cli_js_path.display()
            );
            return Some(EditorCliCommand::from_cli_js(&electron_path, &cli_js_path));
        }
    }

    None
}

/// Return candidate (electron_binary, cli_js) paths for a given editor
fn get_editor_cli_candidates(cli_name: &str) -> Vec<(PathBuf, PathBuf)> {
    let mut candidates = Vec::new();
    #[cfg(not(windows))]
    let home = home_dir();

    match cli_name {
        "cursor" => {
            #[cfg(target_os = "macos")]
            {
                for apps_dir in [PathBuf::from("/Applications"), home.join("Applications")] {
                    let app = apps_dir.join("Cursor.app");
                    candidates.push((
                        app.join("Contents").join("MacOS").join("Cursor"),
                        app.join("Contents")
                            .join("Resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }

            #[cfg(all(unix, not(target_os = "macos")))]
            {
                for base in [
                    PathBuf::from("/opt/Cursor"),
                    PathBuf::from("/usr/share/cursor"),
                    home.join(".local").join("share").join("cursor"),
                    // Extracted AppImage location
                    home.join(".local").join("share").join("Cursor"),
                ] {
                    candidates.push((
                        base.join("cursor"),
                        base.join("resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }

            #[cfg(windows)]
            {
                if let Ok(localappdata) = std::env::var("LOCALAPPDATA") {
                    let base = PathBuf::from(&localappdata).join("Programs").join("Cursor");
                    candidates.push((
                        base.join("Cursor.exe"),
                        base.join("resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }
        }
        "windsurf" => {
            #[cfg(target_os = "macos")]
            {
                for apps_dir in [PathBuf::from("/Applications"), home.join("Applications")] {
                    let app = apps_dir.join("Windsurf.app");
                    candidates.push((
                        app.join("Contents").join("MacOS").join("Windsurf"),
                        app.join("Contents")
                            .join("Resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                for base in [
                    PathBuf::from("/opt/Windsurf"),
                    home.join(".local").join("share").join("windsurf"),
                    home.join(".local").join("share").join("Windsurf"),
                ] {
                    candidates.push((
                        base.join("windsurf"),
                        base.join("resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }
            #[cfg(windows)]
            {
                if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
                    let base = PathBuf::from(local_app_data)
                        .join("Programs")
                        .join("Windsurf");
                    candidates.push((
                        base.join("Windsurf.exe"),
                        base.join("resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }
        }
        "code" => {
            #[cfg(target_os = "macos")]
            {
                for apps_dir in [PathBuf::from("/Applications"), home.join("Applications")] {
                    for app_name in [
                        "Visual Studio Code.app",
                        "Visual Studio Code - Insiders.app",
                    ] {
                        let app = apps_dir.join(app_name);
                        candidates.push((
                            app.join("Contents").join("MacOS").join("Electron"),
                            app.join("Contents")
                                .join("Resources")
                                .join("app")
                                .join("out")
                                .join("cli.js"),
                        ));
                    }
                }
            }

            #[cfg(all(unix, not(target_os = "macos")))]
            {
                for base in [
                    PathBuf::from("/usr/share/code"),
                    PathBuf::from("/usr/lib/code"),
                    PathBuf::from("/opt/visual-studio-code"),
                    PathBuf::from("/usr/share/code-insiders"),
                    PathBuf::from("/snap/code/current/usr/share/code"),
                ] {
                    candidates.push((
                        base.join("code"),
                        base.join("resources")
                            .join("app")
                            .join("out")
                            .join("cli.js"),
                    ));
                }
            }

            #[cfg(windows)]
            {
                if let Ok(localappdata) = std::env::var("LOCALAPPDATA") {
                    for dir_name in ["Microsoft VS Code", "Microsoft VS Code Insiders"] {
                        let base = PathBuf::from(&localappdata).join("Programs").join(dir_name);
                        candidates.push((
                            base.join("Code.exe"),
                            base.join("resources")
                                .join("app")
                                .join("out")
                                .join("cli.js"),
                        ));
                    }
                }
            }
        }
        _ => {}
    }

    candidates
}

/// Check if running in GitHub Codespaces environment
/// In Codespaces, VS Code extensions must be configured via devcontainer.json
/// rather than installed via CLI
pub fn is_github_codespaces() -> bool {
    std::env::var("CODESPACES")
        .map(|v| v == "true")
        .unwrap_or(false)
}

/// Get the user's home directory
pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(userprofile) = std::env::var("USERPROFILE")
            && !userprofile.is_empty()
        {
            return PathBuf::from(userprofile);
        }

        if let (Ok(home_drive), Ok(home_path)) =
            (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH"))
            && !home_drive.is_empty()
            && !home_path.is_empty()
        {
            return PathBuf::from(format!("{}{}", home_drive, home_path));
        }

        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home);
        }

        dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
    }

    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home);
        }

        dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Claude config directory, respecting the CLAUDE_CONFIG_DIR env var.
/// Falls back to ~/.claude when unset.
pub fn claude_config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    home_dir().join(".claude")
}

/// The temp file [`write_atomic`] writes before it replaces `target`: in the
/// same directory (so the rename stays on one filesystem), named after the
/// whole file name and this process. `settings.json` and `settings.jsonc`
/// used to share `settings.tmp`, and so did two processes writing one file.
fn atomic_temp_path(target: &Path, attempt: u32) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    target.with_file_name(format!(
        "{name}.{}-{unique}-{attempt}.tmp",
        std::process::id()
    ))
}

/// Create the temp file for [`write_atomic`]. On Unix it gets the
/// permissions of the file it will replace, so a file the person made
/// private (0600) is never rewritten as world-readable, and is never looser
/// than the target while it is being written.
fn create_atomic_temp(target: &Path) -> std::io::Result<(PathBuf, fs::File)> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(target)
            .ok()
            .map(|metadata| metadata.permissions().mode() & 0o7777)
    };
    let mut attempt = 0;
    loop {
        let tmp_path = atomic_temp_path(target, attempt);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = mode {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        }
        match options.open(&tmp_path) {
            Ok(file) => {
                // The umask may have cleared bits the target has.
                #[cfg(unix)]
                if let Some(mode) = mode {
                    use std::os::unix::fs::PermissionsExt;
                    if let Err(error) = file.set_permissions(fs::Permissions::from_mode(mode)) {
                        let _ = fs::remove_file(&tmp_path);
                        return Err(error);
                    }
                }
                return Ok((tmp_path, file));
            }
            // A leftover of a process that died with this id: take another name.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(error) => {
                return Err(std::io::Error::new(
                    error.kind(),
                    format!("Failed to create temp file {}: {error}", tmp_path.display()),
                ));
            }
        }
    }
}

/// Put `tmp` in `target`'s place. On Windows a plain rename gives the file
/// the temp file's security descriptor (the directory's inherited one), so an
/// owner-only ACL on the target would be lost: `ReplaceFileW` keeps the
/// replaced file's ACL and attributes. When there is nothing to replace, or
/// it refuses, the rename is what this did before.
#[cfg(windows)]
fn replace_file(tmp: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            replaced: *const u16,
            replacement: *const u16,
            backup: *const u16,
            flags: u32,
            exclude: *mut std::ffi::c_void,
            reserved: *mut std::ffi::c_void,
        ) -> i32;
    }
    const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 0x2;

    if target.is_file() {
        let wide = |path: &Path| -> Vec<u16> {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let replaced = wide(target);
        let replacement = wide(tmp);
        // SAFETY: both paths are NUL-terminated UTF-16 buffers that outlive
        // the call; the optional arguments are null, as the API allows.
        let replaced_it = unsafe {
            ReplaceFileW(
                replaced.as_ptr(),
                replacement.as_ptr(),
                std::ptr::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if replaced_it != 0 {
            return Ok(());
        }
    }
    fs::rename(tmp, target)
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, target: &Path) -> std::io::Result<()> {
    fs::rename(tmp, target)
}

/// Write data to a file atomically (write to temp, then rename)
/// If the path is a symlink, writes to the target file (preserving the symlink)
///
/// The file keeps the permissions it had: its mode on Unix, its ACL on
/// Windows. A new file gets the defaults, as before.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), AutterError> {
    let target_path = if path.is_symlink() {
        fs::canonicalize(path).map_err(|e| {
            AutterError::Generic(format!(
                "Failed to resolve symlink {}: {}",
                path.display(),
                e
            ))
        })?
    } else {
        path.to_path_buf()
    };

    // Ensure parent directory exists before writing. This guards against
    // environments (e.g. nushell) where the parent may not yet exist when
    // write_atomic is reached. See #1039.
    ensure_parent_dir(&target_path)?;

    let (tmp_path, mut file) =
        create_atomic_temp(&target_path).map_err(|e| AutterError::Generic(e.to_string()))?;
    let flushed = file.write_all(data).and_then(|()| file.sync_all());
    // Closed before it is moved (or removed): Windows replaces no open file.
    drop(file);
    let written = flushed.map_err(AutterError::from).and_then(|()| {
        replace_file(&tmp_path, &target_path).map_err(|e| {
            AutterError::Generic(format!(
                "Failed to rename {} to {}: {}",
                tmp_path.display(),
                target_path.display(),
                e
            ))
        })
    });
    if written.is_err() {
        // Nothing of a failed write stays next to the file.
        let _ = fs::remove_file(&tmp_path);
    }
    written
}

/// Copy `path` next to itself as `<name>.autter-backup-<timestamp>` before
/// autter edits it. None when there is no file to back up.
pub fn backup_file(path: &Path) -> Result<Option<PathBuf>, AutterError> {
    if !path.is_file() {
        return Ok(None);
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_string());
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut backup = dir.join(format!("{name}.autter-backup-{stamp}"));
    let mut n = 2;
    while backup.exists() {
        backup = dir.join(format!("{name}.autter-backup-{stamp}-{n}"));
        n += 1;
    }
    fs::copy(path, &backup).map_err(|e| {
        AutterError::Generic(format!(
            "Failed to back up {} to {}: {}",
            path.display(),
            backup.display(),
            e
        ))
    })?;
    Ok(Some(backup))
}

/// Ensure parent directory exists
pub fn ensure_parent_dir(path: &Path) -> Result<(), AutterError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            AutterError::Generic(format!(
                "Failed to create directory {}: {}",
                parent.display(),
                e
            ))
        })?;
    }
    Ok(())
}

/// Check if a command is a autter checkpoint command
pub fn is_autter_checkpoint_command(cmd: &str) -> bool {
    // Must contain "autter" and "checkpoint"
    cmd.contains("autter") && cmd.contains("checkpoint")
}

/// Generate a diff between old and new content
pub fn generate_diff(path: &Path, old_content: &str, new_content: &str) -> String {
    let changes = compute_line_changes(old_content, new_content);
    let mut diff_output = String::new();
    diff_output.push_str(&format!("--- {}\n", path.display()));
    diff_output.push_str(&format!("+++ {}\n", path.display()));

    for change in changes {
        let sign = match change.tag() {
            LineChangeTag::Delete => "-",
            LineChangeTag::Insert => "+",
            LineChangeTag::Equal => " ",
        };
        diff_output.push_str(&format!("{}{}", sign, change.value()));
    }

    diff_output
}

/// Check if a settings target path should be processed
pub fn should_process_settings_target(path: &Path) -> bool {
    path.exists() || path.parent().map(|parent| parent.exists()).unwrap_or(false)
}

/// Get candidate paths for VS Code/Cursor settings
pub fn settings_path_candidates(product: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            paths.push(
                PathBuf::from(&appdata)
                    .join(product)
                    .join("User")
                    .join("settings.json"),
            );
        }
        paths.push(
            home_dir()
                .join("AppData")
                .join("Roaming")
                .join(product)
                .join("User")
                .join("settings.json"),
        );
    }

    #[cfg(target_os = "macos")]
    {
        paths.push(
            home_dir()
                .join("Library")
                .join("Application Support")
                .join(product)
                .join("User")
                .join("settings.json"),
        );
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        paths.push(
            home_dir()
                .join(".config")
                .join(product)
                .join("User")
                .join("settings.json"),
        );
    }

    let mut all_paths = Vec::new();
    for base in paths {
        push_profile_settings_paths(&base, &mut all_paths);
        all_paths.push(base);
    }

    all_paths.sort();
    all_paths.dedup();
    all_paths
}

/// VS Code reads `<User dir>/settings.json` only for the default profile;
/// every other profile keeps its own settings under
/// `<User dir>/profiles/<id>/settings.json`. Include each existing profile so
/// hook settings reach whichever profile is active.
fn push_profile_settings_paths(user_settings_path: &Path, out: &mut Vec<PathBuf>) {
    let Some(user_dir) = user_settings_path.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(user_dir.join("profiles")) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.push(path.join("settings.json"));
        }
    }
}

/// Get settings paths for multiple products
pub fn settings_paths_for_products(product_names: &[&str]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = product_names
        .iter()
        .flat_map(|product| settings_path_candidates(product))
        .collect();

    paths.sort();
    paths.dedup();
    paths
}

/// Check if a VS Code extension is installed, by exact ID match against
/// `--list-extensions` output (one bare ID per line) so an unrelated extension
/// whose ID merely contains ours doesn't count as installed.
pub fn is_vsc_editor_extension_installed(
    cli: &EditorCliCommand,
    extension_id: &str,
) -> Result<bool, AutterError> {
    ensure_editor_cli_answers(cli)?;
    // NOTE: We try up to 3 times, because the editor CLI can be flaky (throws intermittent JS errors)
    let mut last_error_message: Option<String> = None;
    for attempt in 1..=3 {
        let cmd_result = output_bounded(&mut cli.command(&["--list-extensions"]));

        match cmd_result {
            // A CLI that was stopped for taking too long is not asked again.
            Err(e) if is_timeout(&e) => {
                return Err(AutterError::Generic(format!(
                    "{} --list-extensions {e}",
                    cli.program
                )));
            }
            Ok(output) => {
                if !output.status.success() {
                    last_error_message = Some(String::from_utf8_lossy(&output.stderr).to_string());
                } else {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    return Ok(stdout
                        .lines()
                        .any(|line| line.trim().eq_ignore_ascii_case(extension_id)));
                }
            }
            Err(e) => {
                last_error_message = Some(e.to_string());
            }
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
    Err(AutterError::Generic(last_error_message.unwrap_or_else(
        || format!("{} CLI '--list-extensions' failed", cli.program),
    )))
}

/// Uninstall a VS Code-family editor extension (VS Code, Cursor) through the
/// editor CLI. Output is captured, like [`install_vsc_editor_extension`].
pub fn uninstall_vsc_editor_extension(
    cli: &EditorCliCommand,
    extension_id: &str,
) -> Result<(), AutterError> {
    ensure_editor_cli_answers(cli)?;
    let output = cli
        .command(&["--uninstall-extension", extension_id])
        .output()
        .map_err(|e| {
            AutterError::Generic(format!("{} --uninstall-extension failed: {e}", cli.program))
        })?;
    if output.status.success() {
        return Ok(());
    }
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    tracing::debug!(
        "{} --uninstall-extension {} failed: {}",
        cli.program,
        extension_id,
        combined.trim()
    );
    Err(AutterError::Generic(format!(
        "{} extension uninstall failed",
        cli.program
    )))
}

/// Remove autter's extension from a VS Code-family editor during uninstall.
/// Reports `changed` only when the extension was there and is now gone (or,
/// in a dry run, would be removed). `editor` is the display name ("VS Code").
pub fn uninstall_autter_editor_extension(
    editor: &str,
    cli: Option<EditorCliCommand>,
    extension_id: &str,
    dry_run: bool,
) -> crate::mdm::hook_installer::UninstallResult {
    use crate::mdm::hook_installer::UninstallResult;
    let Some(cli) = cli else {
        // No editor CLI: nothing autter could have installed the extension with.
        return UninstallResult {
            changed: false,
            diff: None,
            message: String::new(),
        };
    };
    match is_vsc_editor_extension_installed(&cli, extension_id) {
        Ok(false) => UninstallResult {
            changed: false,
            diff: None,
            message: String::new(),
        },
        Ok(true) if dry_run => UninstallResult {
            changed: true,
            diff: None,
            message: format!("{editor}: Pending extension removal"),
        },
        Ok(true) => match uninstall_vsc_editor_extension(&cli, extension_id) {
            Ok(()) => UninstallResult {
                changed: true,
                diff: None,
                message: format!("{editor}: Extension removed"),
            },
            Err(e) => UninstallResult {
                changed: false,
                diff: None,
                message: format!(
                    "{editor}: Couldn't remove the extension ({e}). Remove it from the editor's Extensions view, or run: {} --uninstall-extension {extension_id}",
                    cli.program
                ),
            },
        },
        Err(e) => UninstallResult {
            changed: false,
            diff: None,
            message: format!("{editor}: Couldn't check for the extension ({e})"),
        },
    }
}

/// Install a VS Code extension.
///
/// The editor CLI's stdout/stderr are captured, not inherited: the raw output
/// (Node deprecation warnings, red "Extension not found" errors) is scary
/// installer noise, and the caller already prints a clean one-line status.
/// Captured output is surfaced via `tracing::debug!` and the returned error.
pub fn install_vsc_editor_extension(
    cli: &EditorCliCommand,
    id_or_vsix: &str,
) -> Result<(), AutterError> {
    ensure_editor_cli_answers(cli)?;
    // NOTE: We try up to 3 times, because the editor CLI can be flaky (throws intermittent JS errors)
    let mut last_error_message: Option<String> = None;
    for attempt in 1..=3 {
        let cmd_output =
            output_bounded(&mut cli.command(&["--install-extension", id_or_vsix, "--force"]));

        match cmd_output {
            // A CLI that was stopped for taking too long is not asked again.
            Err(e) if is_timeout(&e) => {
                return Err(AutterError::Generic(format!(
                    "{} --install-extension {e}",
                    cli.program
                )));
            }
            Ok(output) => {
                if output.status.success() {
                    return Ok(());
                }
                let combined = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                tracing::debug!(
                    "{} --install-extension {} failed (attempt {attempt}): {}",
                    cli.program,
                    id_or_vsix,
                    combined.trim()
                );
                let message = combined
                    .lines()
                    .map(str::trim)
                    .find(|line| line.to_ascii_lowercase().contains("not found"))
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{} extension install failed", cli.program));
                // "Extension not found" means the editor's marketplace doesn't
                // carry the extension — deterministic, so retrying is pointless.
                if message.to_ascii_lowercase().contains("not found") {
                    return Err(AutterError::Generic(message));
                }
                last_error_message = Some(message);
            }
            Err(e) => {
                last_error_message = Some(e.to_string());
            }
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
    Err(AutterError::Generic(last_error_message.unwrap_or_else(
        || format!("{} extension install failed", cli.program),
    )))
}

/// Open VSX is the editor-independent fallback source for the extension. Every
/// VS Code-family editor (VS Code, Cursor, Windsurf, VSCodium) can install from
/// a local `.vsix` file, but they don't all share one marketplace: Cursor and
/// VS Code resolve extension IDs against the Microsoft Marketplace, while
/// VSCodium uses Open VSX. So when an ID-based install fails (the editor's
/// gallery doesn't carry the extension), we download the `.vsix` from Open VSX
/// and install from the file instead — which works everywhere.
const OPEN_VSX_API: &str = "https://open-vsx.org/api";

/// Fetch a URL and return its body bytes (follows redirects; Open VSX serves the
/// `.vsix` via a 302 to blob storage).
fn http_get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let agent = crate::http::build_agent(Some(60));
    let request = agent.get(url).set(
        "User-Agent",
        &format!("autter/{}", env!("CARGO_PKG_VERSION")),
    );
    let response = crate::http::send(request)?;
    if response.status_code != 200 {
        return Err(format!("HTTP {} from {url}", response.status_code));
    }
    Ok(response.into_bytes())
}

/// Download the latest `.vsix` for `publisher.name` from Open VSX into a temp
/// file and return its path. The caller is responsible for deleting it.
fn download_extension_vsix(extension_id: &str) -> Result<PathBuf, AutterError> {
    let (publisher, name) = extension_id.split_once('.').ok_or_else(|| {
        AutterError::Generic(format!(
            "invalid extension id '{extension_id}' (expected publisher.name)"
        ))
    })?;

    // Look up the latest version to find its download URL.
    let meta_url = format!("{OPEN_VSX_API}/{publisher}/{name}/latest");
    let meta_bytes = http_get_bytes(&meta_url)
        .map_err(|e| AutterError::Generic(format!("Open VSX metadata fetch failed: {e}")))?;
    let meta: serde_json::Value =
        serde_json::from_slice(&meta_bytes).map_err(AutterError::JsonError)?;

    let download_url = meta
        .get("files")
        .and_then(|files| files.get("download"))
        .and_then(|url| url.as_str())
        .ok_or_else(|| {
            AutterError::Generic(format!(
                "Open VSX has no .vsix download for '{extension_id}'"
            ))
        })?;
    let version = meta
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("latest");

    let vsix_bytes = http_get_bytes(download_url)
        .map_err(|e| AutterError::Generic(format!("Open VSX .vsix download failed: {e}")))?;

    let path = std::env::temp_dir().join(format!("{publisher}.{name}-{version}.vsix"));
    fs::write(&path, vsix_bytes).map_err(|e| {
        AutterError::Generic(format!("failed to write .vsix to {}: {e}", path.display()))
    })?;
    Ok(path)
}

/// A zero exit from `--install-extension` doesn't guarantee the extension
/// actually landed (the editor CLI is flaky and can be a shim for a different
/// install), so a reported success is only trusted once the extension shows up
/// in `--list-extensions`. Only a definitive "not listed" overrules the
/// install's exit code — if the check itself errors, the exit code is trusted.
fn confirm_extension_listed(cli: &EditorCliCommand, extension_id: &str) -> Result<(), AutterError> {
    match is_vsc_editor_extension_installed(cli, extension_id) {
        Ok(true) => Ok(()),
        Ok(false) => Err(AutterError::Generic(format!(
            "{} exited successfully, but '{extension_id}' is missing from its extension list",
            cli.program
        ))),
        Err(check_err) => {
            tracing::debug!(
                "{}: could not verify '{extension_id}' after install ({check_err}); trusting the install exit code",
                cli.program
            );
            Ok(())
        }
    }
}

/// Install an extension, falling back to a direct Open VSX `.vsix` download when
/// the editor's marketplace can't resolve it by ID. This makes onboarding install
/// the extension regardless of which gallery a given editor is wired to. Success
/// is only reported after the extension is confirmed present in the editor's
/// extension list.
pub fn install_vsc_editor_extension_with_vsix_fallback(
    cli: &EditorCliCommand,
    extension_id: &str,
) -> Result<(), AutterError> {
    let id_err = match install_vsc_editor_extension(cli, extension_id) {
        Ok(()) => return confirm_extension_listed(cli, extension_id),
        Err(e) => e,
    };

    tracing::debug!(
        "{}: marketplace install of '{extension_id}' failed ({id_err}); trying Open VSX .vsix fallback",
        cli.program
    );

    let vsix_path = download_extension_vsix(extension_id).map_err(|dl_err| {
        AutterError::Generic(format!(
            "marketplace install failed ({id_err}); could not download .vsix from Open VSX: {dl_err}"
        ))
    })?;

    let result = install_vsc_editor_extension(cli, &vsix_path.to_string_lossy());
    let _ = fs::remove_file(&vsix_path);
    result.map_err(|vsix_err| {
        AutterError::Generic(format!(
            "marketplace install failed ({id_err}); .vsix fallback install also failed: {vsix_err}"
        ))
    })?;
    confirm_extension_listed(cli, extension_id)
}

/// Strip the Windows extended-length path prefix (`\\?\`) if present.
/// On Windows, `std::fs::canonicalize` returns paths prefixed with `\\?\`
/// (e.g. `\\?\C:\Users\...`). This prefix causes problems when the path is
/// embedded in hook command strings for tools like Claude Code, Cursor, etc.
pub fn clean_path(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(stripped);
    }
    path
}

/// Normalize a Windows path to use forward slashes while preserving the drive letter.
/// e.g. `C:\Users\Administrator\.autter\bin\autter.exe` → `C:/Users/Administrator/.autter/bin/autter.exe`
/// Forward-slash paths work in both git bash and PowerShell on Windows.
/// Non-Windows paths (or paths that don't match `X:\...` pattern) are returned unchanged.
pub fn normalize_windows_path_for_shell(path: &Path) -> String {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    // Match a Windows absolute path like "C:\..." or "D:\..."
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive_letter = (bytes[0] as char).to_ascii_uppercase();
        let rest = &s[2..]; // skip "C:"
        let rest_fwd = rest.replace('\\', "/");
        return format!("{}:{}", drive_letter, rest_fwd);
    }
    // Handle drive-relative path (e.g. C:foo)
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive_letter = (bytes[0] as char).to_ascii_uppercase();
        let rest = &s[2..];
        let rest_fwd = rest.replace('\\', "/");
        return format!("{}:/{}", drive_letter, rest_fwd);
    }
    // For non-Windows paths, just return as-is
    s.into_owned()
}

/// Get the absolute path to the currently running binary
pub fn get_current_binary_path() -> Result<PathBuf, AutterError> {
    let path = std::env::current_exe()?;

    // Canonicalize to resolve any symlinks
    let canonical = path.canonicalize()?;

    Ok(clean_path(canonical))
}

/// Path where the installer places the stable autter binary, if present.
pub fn stable_install_binary_path() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "autter.exe"
    } else {
        "autter"
    };
    let path = home_dir().join(".autter").join("bin").join(name);
    path.is_file().then_some(path)
}

/// True when `path` points inside a cargo build directory
/// (`target/debug` or `target/release`).
pub fn is_cargo_build_artifact(path: &Path) -> bool {
    let comps: Vec<&str> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    comps
        .windows(2)
        .any(|w| w[0] == "target" && (w[1] == "debug" || w[1] == "release"))
}

/// Binary path to persist into agent hook configs.
///
/// Hook configs outlive the process that wrote them, so a cargo build
/// artifact (e.g. a `target/debug` binary in a temporary worktree) must not
/// be written into them — once that directory is deleted, every hook
/// invocation silently fails and checkpoints stop being captured. When the
/// current executable is a cargo artifact and a stable installed binary
/// exists, prefer the stable one.
pub fn resolve_hook_binary_path() -> Result<PathBuf, AutterError> {
    let current = get_current_binary_path()?;
    if is_cargo_build_artifact(&current)
        && let Some(stable) = stable_install_binary_path()
    {
        return Ok(clean_path(stable));
    }
    Ok(current)
}

/// VS Code's documented default `chat.hookFilesLocations` entries plus our
/// user-level hooks dir. Used when the setting doesn't exist yet, because a
/// user value for it replaces (not merges with) VS Code's built-in defaults.
fn default_hook_file_locations() -> jsonc_parser::cst::CstInputValue {
    use jsonc_parser::cst::CstInputValue;
    CstInputValue::Object(vec![
        (".github/hooks".to_string(), CstInputValue::Bool(true)),
        (
            ".claude/settings.local.json".to_string(),
            CstInputValue::Bool(true),
        ),
        (
            ".claude/settings.json".to_string(),
            CstInputValue::Bool(true),
        ),
        (
            "~/.claude/settings.json".to_string(),
            CstInputValue::Bool(true),
        ),
        (
            VSCODE_USER_COPILOT_HOOKS_LOCATION.to_string(),
            CstInputValue::Bool(true),
        ),
    ])
}

/// Update VS Code chat hook settings in a settings.json/jsonc file.
///
/// Ensures `"chat.useHooks"` is `true` (the VS Code 1.109-era gate) and that
/// `"chat.hookFilesLocations"` enables `~/.copilot/hooks` (the gate on newer
/// VS Code builds). Both are required for VS Code's built-in Copilot agent to
/// run autter's native agent hooks.
pub fn update_vscode_chat_hook_settings(
    settings_path: &Path,
    dry_run: bool,
) -> Result<Option<String>, AutterError> {
    let original = if settings_path.exists() {
        fs::read_to_string(settings_path)?
    } else {
        String::new()
    };

    let parse_input = if original.trim().is_empty() {
        "{}".to_string()
    } else {
        original.clone()
    };

    let parse_options = ParseOptions::default();
    let root = CstRootNode::parse(&parse_input, &parse_options).map_err(|err| {
        AutterError::Generic(format!(
            "Failed to parse {}: {}",
            settings_path.display(),
            err
        ))
    })?;

    let object = root.object_value_or_set();
    let mut changed = false;

    // Legacy gate: VS Code 1.109.x shipped native agent hooks behind this
    // boolean. Newer builds ignore it; keep writing it so the 1.109 window
    // still captures.
    match object.get("chat.useHooks") {
        Some(prop) => {
            let should_update = match prop.value() {
                Some(node) => match node.as_boolean_lit() {
                    Some(bool_node) => !bool_node.value(),
                    None => true,
                },
                None => true,
            };

            if should_update {
                prop.set_value(jsonc_parser::json!(true));
                changed = true;
            }
        }
        None => {
            object.append("chat.useHooks", jsonc_parser::json!(true));
            changed = true;
        }
    }

    // Current gate: VS Code loads hook files from the locations enabled in
    // `chat.hookFilesLocations`. A user-provided object replaces VS Code's
    // built-in default set rather than merging with it, so when creating the
    // setting we seed it with the documented defaults alongside our
    // user-level `~/.copilot/hooks` entry. Without this entry, current VS
    // Code builds never load ~/.copilot/hooks/autter.json and Copilot
    // agent-mode edits go untracked.
    match object.get("chat.hookFilesLocations") {
        Some(prop) => match prop.value().and_then(|v| v.as_object()) {
            Some(locations) => match locations.get(VSCODE_USER_COPILOT_HOOKS_LOCATION) {
                Some(entry) => {
                    let should_update = match entry.value() {
                        Some(node) => match node.as_boolean_lit() {
                            Some(bool_node) => !bool_node.value(),
                            None => true,
                        },
                        None => true,
                    };
                    if should_update {
                        entry.set_value(jsonc_parser::json!(true));
                        changed = true;
                    }
                }
                None => {
                    locations.append(
                        VSCODE_USER_COPILOT_HOOKS_LOCATION,
                        jsonc_parser::json!(true),
                    );
                    changed = true;
                }
            },
            None => {
                prop.set_value(default_hook_file_locations());
                changed = true;
            }
        },
        None => {
            object.append("chat.hookFilesLocations", default_hook_file_locations());
            changed = true;
        }
    }

    if !changed {
        return Ok(None);
    }

    let new_content = root.to_string();
    let diff_output = generate_diff(settings_path, &original, &new_content);

    if !dry_run {
        if let Some(parent) = settings_path.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent)?;
        }
        write_atomic(settings_path, new_content.as_bytes())?;
    }

    Ok(Some(diff_output))
}

// ── Session-activity hooks shared by the JSON settings installers ──────────

pub fn block_has_autter_hook(block: &serde_json::Value) -> bool {
    block
        .get("hooks")
        .and_then(|h| h.as_array())
        .map(|hooks| {
            hooks.iter().any(|hook| {
                hook.get("command")
                    .and_then(|c| c.as_str())
                    .map(is_autter_checkpoint_command)
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Keep exactly one autter command for a hook event that has no matcher
/// (Claude Code / Droid `UserPromptSubmit`, `Stop`, `SubagentStop`; Gemini CLI
/// `BeforeAgent`, `AfterAgent`): update it in place when the
/// binary path changed, drop duplicates (and blocks only they filled), or add
/// a `{"hooks": [...]}` block. Other hooks the user configured are untouched.
pub fn ensure_session_hook(hooks_obj: &mut serde_json::Value, hook_type: &str, desired_cmd: &str) {
    let mut blocks = hooks_obj
        .get(hook_type)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut kept = false;
    let mut emptied = vec![false; blocks.len()];
    for (i, block) in blocks.iter_mut().enumerate() {
        let Some(hooks) = block.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
            continue;
        };
        let before = hooks.len();
        hooks.retain_mut(|hook| {
            let is_autter = hook
                .get("command")
                .and_then(|c| c.as_str())
                .map(is_autter_checkpoint_command)
                .unwrap_or(false);
            if !is_autter {
                return true;
            }
            if kept {
                return false;
            }
            kept = true;
            if hook.get("command").and_then(|c| c.as_str()) != Some(desired_cmd) {
                *hook = serde_json::json!({ "type": "command", "command": desired_cmd });
            }
            true
        });
        if hooks.is_empty() && before > 0 {
            emptied[i] = true;
        }
    }
    let mut i = 0;
    blocks.retain(|_| {
        let remove = emptied[i];
        i += 1;
        !remove
    });
    if !kept {
        blocks.push(serde_json::json!({
            "hooks": [{ "type": "command", "command": desired_cmd }]
        }));
    }
    if let Some(obj) = hooks_obj.as_object_mut() {
        obj.insert(hook_type.to_string(), serde_json::Value::Array(blocks));
    }
}

/// Whether every one of `events` carries an autter command in `settings.hooks`.
pub fn session_hooks_installed(settings: &serde_json::Value, events: &[&str]) -> bool {
    events.iter().all(|event| {
        settings
            .get("hooks")
            .and_then(|h| h.get(*event))
            .and_then(|v| v.as_array())
            .is_some_and(|blocks| blocks.iter().any(block_has_autter_hook))
    })
}

// ── Memory hooks (`autter memory-hook`) shared by the JSON settings installers ──

/// An `autter memory-hook` command (repository memory injection), as opposed
/// to the checkpoint commands the other helpers manage.
pub fn is_autter_memory_hook_command(cmd: &str) -> bool {
    cmd.contains("autter") && cmd.contains("memory-hook")
}

/// The memory-hook command line for an agent, with an optional `--event`.
pub fn memory_hook_command(binary: &str, agent: &str, event: Option<&str>) -> String {
    match event {
        Some(event) => format!("{binary} memory-hook {agent} --event {event} --hook-input stdin"),
        None => format!("{binary} memory-hook {agent} --hook-input stdin"),
    }
}

/// Keep exactly one memory-hook command for `hook_type` in a
/// `{"hooks": {<event>: [{"matcher"?, "hooks": [...]}]}}` settings object
/// (Claude Code, Droid, Gemini CLI): in the block with `matcher` (or the block
/// without one), updated in place when the binary moved. Memory hooks in other
/// blocks of the event are removed; other hooks are untouched.
pub fn ensure_memory_hook(
    hooks_obj: &mut serde_json::Value,
    hook_type: &str,
    matcher: Option<&str>,
    desired_cmd: &str,
) {
    let mut blocks = hooks_obj
        .get(hook_type)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let matches =
        |block: &serde_json::Value| block.get("matcher").and_then(|m| m.as_str()) == matcher;
    let target = blocks.iter().position(matches);
    for (i, block) in blocks.iter_mut().enumerate() {
        let Some(hooks) = block.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
            continue;
        };
        if Some(i) == target {
            let mut kept = false;
            hooks.retain_mut(|hook| {
                let is_memory = hook
                    .get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(is_autter_memory_hook_command);
                if !is_memory {
                    return true;
                }
                if kept {
                    return false;
                }
                kept = true;
                if hook.get("command").and_then(|c| c.as_str()) != Some(desired_cmd) {
                    *hook = serde_json::json!({ "type": "command", "command": desired_cmd });
                }
                true
            });
            if !kept {
                hooks.push(serde_json::json!({ "type": "command", "command": desired_cmd }));
            }
        } else {
            hooks.retain(|hook| {
                !hook
                    .get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(is_autter_memory_hook_command)
            });
        }
    }
    // Drop blocks that held only memory hooks we removed.
    blocks.retain(|b| {
        b.get("hooks")
            .and_then(|h| h.as_array())
            .is_none_or(|h| !h.is_empty())
    });
    if target.is_none() {
        let mut block = serde_json::json!({
            "hooks": [{ "type": "command", "command": desired_cmd }]
        });
        if let Some(m) = matcher {
            block["matcher"] = serde_json::Value::String(m.to_string());
        }
        blocks.push(block);
    }
    if let Some(obj) = hooks_obj.as_object_mut() {
        obj.insert(hook_type.to_string(), serde_json::Value::Array(blocks));
    }
}

/// Remove every memory-hook command from `events`; true when anything changed.
pub fn remove_memory_hooks(hooks_obj: &mut serde_json::Value, events: &[&str]) -> bool {
    let mut changed = false;
    for event in events {
        let Some(blocks) = hooks_obj.get_mut(*event).and_then(|v| v.as_array_mut()) else {
            continue;
        };
        for block in blocks.iter_mut() {
            if let Some(hooks) = block.get_mut("hooks").and_then(|h| h.as_array_mut()) {
                let before = hooks.len();
                hooks.retain(|hook| {
                    !hook
                        .get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(is_autter_memory_hook_command)
                });
                changed |= hooks.len() != before;
            }
        }
        blocks.retain(|b| {
            b.get("hooks")
                .and_then(|h| h.as_array())
                .is_none_or(|h| !h.is_empty())
        });
        if blocks.is_empty()
            && let Some(obj) = hooks_obj.as_object_mut()
        {
            obj.remove(*event);
        }
    }
    changed
}

/// Keep exactly one memory-hook command, `{"type": "command", "command": ...}`
/// (Copilot) or `{"command": ...}` (Cursor), in each flat `hooks.<event>` array.
pub fn ensure_flat_memory_hooks(
    hooks_obj: &mut serde_json::Value,
    events: &[(&str, String)],
    with_type: bool,
) {
    for (event, desired_cmd) in events {
        let mut entries = hooks_obj
            .get(*event)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        entries.retain(|h| {
            !h.get("command")
                .and_then(|c| c.as_str())
                .is_some_and(is_autter_memory_hook_command)
        });
        entries.push(if with_type {
            serde_json::json!({ "type": "command", "command": desired_cmd })
        } else {
            serde_json::json!({ "command": desired_cmd })
        });
        if let Some(obj) = hooks_obj.as_object_mut() {
            obj.insert(event.to_string(), serde_json::Value::Array(entries));
        }
    }
}

/// Whether each flat `hooks.<event>` array has exactly the desired memory-hook command.
pub fn flat_memory_hooks_current(settings: &serde_json::Value, events: &[(&str, String)]) -> bool {
    events.iter().all(|(event, desired_cmd)| {
        settings
            .get("hooks")
            .and_then(|h| h.get(*event))
            .and_then(|v| v.as_array())
            .is_some_and(|arr| {
                arr.iter().any(|h| {
                    h.get("command").and_then(|c| c.as_str()) == Some(desired_cmd.as_str())
                })
            })
    })
}

/// Remove memory-hook commands from flat `hooks.<event>` arrays; true when anything changed.
pub fn remove_flat_memory_hooks(hooks_obj: &mut serde_json::Value, events: &[&str]) -> bool {
    let mut changed = false;
    for event in events {
        if let Some(entries) = hooks_obj.get_mut(*event).and_then(|v| v.as_array_mut()) {
            let before = entries.len();
            entries.retain(|h| {
                !h.get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(is_autter_memory_hook_command)
            });
            changed |= entries.len() != before;
        }
    }
    changed
}

/// Whether every one of `events` carries a memory-hook command in `settings.hooks`.
pub fn memory_hooks_installed(settings: &serde_json::Value, events: &[&str]) -> bool {
    events.iter().all(|event| {
        settings
            .get("hooks")
            .and_then(|h| h.get(*event))
            .and_then(|v| v.as_array())
            .is_some_and(|blocks| {
                blocks.iter().any(|b| {
                    b.get("hooks")
                        .and_then(|h| h.as_array())
                        .is_some_and(|hooks| {
                            hooks.iter().any(|hook| {
                                hook.get("command")
                                    .and_then(|c| c.as_str())
                                    .is_some_and(is_autter_memory_hook_command)
                            })
                        })
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn memory_hooks_are_added_once_updated_in_place_and_removed() {
        let mut hooks = serde_json::json!({
            "PostToolUse": [
                {"matcher": "*", "hooks": [{"type": "command", "command": "/bin/autter checkpoint claude --hook-input stdin"}]},
                {"matcher": "Read", "hooks": [{"type": "command", "command": "/old/autter memory-hook claude --hook-input stdin"}]}
            ],
            "SessionStart": [{"hooks": [{"type": "command", "command": "echo mine"}]}]
        });
        let cmd = memory_hook_command("/bin/autter", "claude", None);
        ensure_memory_hook(&mut hooks, "SessionStart", None, &cmd);
        ensure_memory_hook(&mut hooks, "PostToolUse", Some("Read|Edit|Write"), &cmd);
        ensure_memory_hook(&mut hooks, "PostToolUse", Some("Read|Edit|Write"), &cmd);
        // SessionStart: the user's hook stays, ours joins its block.
        assert_eq!(
            hooks["SessionStart"][0]["hooks"],
            serde_json::json!([
                {"type": "command", "command": "echo mine"},
                {"type": "command", "command": cmd}
            ])
        );
        // PostToolUse: the stale memory hook in another block is gone, the checkpoint hook stays.
        let blocks = hooks["PostToolUse"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["matcher"], "*");
        assert_eq!(blocks[1]["matcher"], "Read|Edit|Write");
        assert_eq!(blocks[1]["hooks"][0]["command"], cmd);
        let settings = serde_json::json!({ "hooks": hooks.clone() });
        assert!(memory_hooks_installed(
            &settings,
            &["SessionStart", "PostToolUse"]
        ));
        assert!(!memory_hooks_installed(&settings, &["UserPromptSubmit"]));

        assert!(remove_memory_hooks(
            &mut hooks,
            &["SessionStart", "PostToolUse"]
        ));
        assert_eq!(
            hooks["SessionStart"][0]["hooks"],
            serde_json::json!([{"type": "command", "command": "echo mine"}])
        );
        assert_eq!(hooks["PostToolUse"].as_array().unwrap().len(), 1);
        assert!(!remove_memory_hooks(&mut hooks, &["SessionStart"]));
        assert_eq!(
            memory_hook_command("autter", "github-copilot", Some("sessionStart")),
            "autter memory-hook github-copilot --event sessionStart --hook-input stdin"
        );
    }

    #[test]
    fn test_parse_version() {
        // Test standard versions
        assert_eq!(parse_version("1.7.38"), Some((1, 7)));
        assert_eq!(parse_version("1.104.3"), Some((1, 104)));
        assert_eq!(parse_version("2.0.8"), Some((2, 0)));

        // Test version with extra text
        assert_eq!(parse_version("2.0.8 (Claude Code)"), Some((2, 0)));

        // Test edge cases
        assert_eq!(parse_version("1.0"), Some((1, 0)));
        assert_eq!(parse_version("10.20.30.40"), Some((10, 20)));

        // Test invalid versions
        assert_eq!(parse_version("1"), None);
        assert_eq!(parse_version("invalid"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn test_version_meets_requirement() {
        // Test exact match
        assert!(version_meets_requirement((1, 7), (1, 7)));

        // Test higher major version
        assert!(version_meets_requirement((2, 0), (1, 7)));

        // Test same major, higher minor
        assert!(version_meets_requirement((1, 8), (1, 7)));

        // Test lower major version
        assert!(!version_meets_requirement((0, 99), (1, 7)));

        // Test same major, lower minor
        assert!(!version_meets_requirement((1, 6), (1, 7)));

        // Test large numbers
        assert!(version_meets_requirement((1, 104), (1, 99)));
        assert!(!version_meets_requirement((1, 98), (1, 99)));
    }

    #[test]
    fn test_version_requirements() {
        // Test minimum version requirements against example versions from user

        // Cursor 1.7.38 should meet requirement of 1.7
        let cursor_version = parse_version("1.7.38").unwrap();
        assert!(version_meets_requirement(
            cursor_version,
            MIN_CURSOR_VERSION
        ));

        // Cursor 1.6.x should fail
        let old_cursor = parse_version("1.6.99").unwrap();
        assert!(!version_meets_requirement(old_cursor, MIN_CURSOR_VERSION));

        // VS Code 1.104.3 should meet requirement of 1.99
        let code_version = parse_version("1.104.3").unwrap();
        assert!(version_meets_requirement(code_version, MIN_CODE_VERSION));

        // VS Code 1.98.x should fail
        let old_code = parse_version("1.98.5").unwrap();
        assert!(!version_meets_requirement(old_code, MIN_CODE_VERSION));

        // Claude Code 2.0.8 should meet requirement of 2.0
        let claude_version = parse_version("2.0.8 (Claude Code)").unwrap();
        assert!(version_meets_requirement(
            claude_version,
            MIN_CLAUDE_VERSION
        ));

        // Claude Code 1.x should fail
        let old_claude = parse_version("1.9.9").unwrap();
        assert!(!version_meets_requirement(old_claude, MIN_CLAUDE_VERSION));
    }

    #[test]
    fn test_is_cargo_build_artifact() {
        assert!(is_cargo_build_artifact(Path::new(
            "/Users/dev/worktrees/foo/autter-cli/target/debug/autter"
        )));
        assert!(is_cargo_build_artifact(Path::new(
            "/home/dev/autter-cli/target/release/autter"
        )));
        #[cfg(windows)]
        assert!(is_cargo_build_artifact(Path::new(
            r"C:\dev\autter-cli\target\debug\autter.exe"
        )));

        assert!(!is_cargo_build_artifact(Path::new(
            "/Users/dev/.autter/bin/autter"
        )));
        assert!(!is_cargo_build_artifact(Path::new("/usr/local/bin/autter")));
        // "target" not immediately followed by debug/release
        assert!(!is_cargo_build_artifact(Path::new(
            "/opt/target/tools/autter"
        )));
    }

    #[test]
    fn test_is_autter_checkpoint_command() {
        assert!(is_autter_checkpoint_command("autter checkpoint"));
        assert!(is_autter_checkpoint_command(
            "autter checkpoint claude --hook-input stdin"
        ));
        assert!(is_autter_checkpoint_command("autter checkpoint claude"));
        assert!(is_autter_checkpoint_command(
            "autter checkpoint --hook-input"
        ));
        assert!(is_autter_checkpoint_command(
            "autter checkpoint claude --hook-input \"$(cat)\""
        ));
        assert!(is_autter_checkpoint_command("autter checkpoint gemini"));
        assert!(is_autter_checkpoint_command(
            "autter checkpoint gemini --hook-input stdin"
        ));

        // Non-matching commands
        assert!(!is_autter_checkpoint_command("echo hello"));
        assert!(!is_autter_checkpoint_command("git status"));
        assert!(!is_autter_checkpoint_command("checkpoint"));
        assert!(!is_autter_checkpoint_command("autter"));
    }

    #[test]
    fn test_is_github_codespaces() {
        // Save original value
        let original = std::env::var("CODESPACES").ok();

        // SAFETY: This test modifies environment variables which is inherently
        // unsafe in multi-threaded contexts. This test should run in isolation.
        unsafe {
            // Test when CODESPACES is not set
            std::env::remove_var("CODESPACES");
            assert!(!is_github_codespaces());

            // Test when CODESPACES is set to "true"
            std::env::set_var("CODESPACES", "true");
            assert!(is_github_codespaces());

            // Test when CODESPACES is set to other values
            std::env::set_var("CODESPACES", "false");
            assert!(!is_github_codespaces());

            std::env::set_var("CODESPACES", "1");
            assert!(!is_github_codespaces());

            std::env::set_var("CODESPACES", "");
            assert!(!is_github_codespaces());

            // Restore original value
            match original {
                Some(val) => std::env::set_var("CODESPACES", val),
                None => std::env::remove_var("CODESPACES"),
            }
        }
    }

    #[test]
    fn test_update_vscode_chat_hook_settings_enables_use_hooks() {
        let temp_dir = TempDir::new().unwrap();
        let settings_path = temp_dir.path().join("settings.json");
        let initial = r#"{
    // keep existing entries
    "chat.useHooks": false
}
"#;
        fs::write(&settings_path, initial).unwrap();

        let result = update_vscode_chat_hook_settings(&settings_path, false).unwrap();
        assert!(result.is_some());

        let final_content = fs::read_to_string(&settings_path).unwrap();
        assert!(final_content.contains("// keep existing entries"));
        assert!(final_content.contains("\"chat.useHooks\": true"));
        assert!(final_content.contains("\"chat.hookFilesLocations\""));
        assert!(final_content.contains("\"~/.copilot/hooks\": true"));
    }

    #[test]
    fn test_update_vscode_chat_hook_settings_detects_no_change() {
        let temp_dir = TempDir::new().unwrap();
        let settings_path = temp_dir.path().join("settings.json");
        let initial = r#"{
    "chat.useHooks": true,
    "chat.hookFilesLocations": {
        ".github/hooks": true,
        "~/.copilot/hooks": true
    }
}
"#;
        fs::write(&settings_path, initial).unwrap();

        let result = update_vscode_chat_hook_settings(&settings_path, false).unwrap();
        assert!(result.is_none());

        let final_content = fs::read_to_string(&settings_path).unwrap();
        assert_eq!(final_content, initial);
    }

    #[test]
    fn test_update_vscode_chat_hook_settings_adds_use_hooks_to_empty() {
        let temp_dir = TempDir::new().unwrap();
        let settings_path = temp_dir.path().join("settings.json");
        fs::write(&settings_path, "{}\n").unwrap();

        let result = update_vscode_chat_hook_settings(&settings_path, false).unwrap();
        assert!(result.is_some());

        let final_content = fs::read_to_string(&settings_path).unwrap();
        assert!(final_content.contains("\"chat.useHooks\": true"));
        // Fresh hookFilesLocations must carry VS Code's defaults too, since a
        // user value replaces the built-in default set.
        assert!(final_content.contains("\".github/hooks\": true"));
        assert!(final_content.contains("\"~/.claude/settings.json\": true"));
        assert!(final_content.contains("\"~/.copilot/hooks\": true"));
    }

    #[test]
    fn test_update_vscode_chat_hook_settings_adds_copilot_entry_to_existing_locations() {
        let temp_dir = TempDir::new().unwrap();
        let settings_path = temp_dir.path().join("settings.json");
        let initial = r#"{
    "chat.useHooks": true,
    "chat.hookFilesLocations": {
        // user customized this
        ".github/hooks": false,
        "my/custom/hooks": true
    }
}
"#;
        fs::write(&settings_path, initial).unwrap();

        let result = update_vscode_chat_hook_settings(&settings_path, false).unwrap();
        assert!(result.is_some());

        let final_content = fs::read_to_string(&settings_path).unwrap();
        // Existing entries (and comments) are preserved untouched.
        assert!(final_content.contains("// user customized this"));
        assert!(final_content.contains("\".github/hooks\": false"));
        assert!(final_content.contains("\"my/custom/hooks\": true"));
        assert!(final_content.contains("\"~/.copilot/hooks\": true"));
    }

    #[test]
    fn test_update_vscode_chat_hook_settings_re_enables_disabled_copilot_entry() {
        let temp_dir = TempDir::new().unwrap();
        let settings_path = temp_dir.path().join("settings.json");
        let initial = r#"{
    "chat.useHooks": true,
    "chat.hookFilesLocations": {
        "~/.copilot/hooks": false
    }
}
"#;
        fs::write(&settings_path, initial).unwrap();

        let result = update_vscode_chat_hook_settings(&settings_path, false).unwrap();
        assert!(result.is_some());

        let final_content = fs::read_to_string(&settings_path).unwrap();
        assert!(final_content.contains("\"~/.copilot/hooks\": true"));
    }

    #[test]
    fn test_push_profile_settings_paths_finds_profiles() {
        let temp_dir = TempDir::new().unwrap();
        let user_dir = temp_dir.path().join("User");
        let profile_a = user_dir.join("profiles").join("-1a2b3c4d");
        let profile_b = user_dir.join("profiles").join("5e6f7a8b");
        fs::create_dir_all(&profile_a).unwrap();
        fs::create_dir_all(&profile_b).unwrap();
        // A stray file in profiles/ must be ignored.
        fs::write(user_dir.join("profiles").join("stray.txt"), "x").unwrap();

        let mut out = Vec::new();
        push_profile_settings_paths(&user_dir.join("settings.json"), &mut out);
        out.sort();

        assert_eq!(
            out,
            vec![
                profile_a.join("settings.json"),
                profile_b.join("settings.json")
            ]
        );
    }

    #[test]
    fn test_push_profile_settings_paths_no_profiles_dir() {
        let temp_dir = TempDir::new().unwrap();
        let user_dir = temp_dir.path().join("User");
        fs::create_dir_all(&user_dir).unwrap();

        let mut out = Vec::new();
        push_profile_settings_paths(&user_dir.join("settings.json"), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn test_parse_version_triple() {
        assert_eq!(parse_version_triple("1.109.3"), Some((1, 109, 3)));
        assert_eq!(parse_version_triple("1.110"), Some((1, 110, 0)));
        assert_eq!(
            parse_version_triple("1.115.2\nabcdef123\nx64"),
            Some((1, 115, 2))
        );
        assert_eq!(parse_version_triple("1.99.0-insider"), Some((1, 99, 0)));
        assert_eq!(parse_version_triple("invalid"), None);
    }

    #[test]
    fn test_write_atomic_regular_file() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");

        write_atomic(&file_path, b"hello world").unwrap();

        let content = fs::read_to_string(&file_path).unwrap();
        assert_eq!(content, "hello world");
        assert!(!file_path.is_symlink());
    }

    #[test]
    fn write_atomic_uses_a_temp_file_of_its_own_and_leaves_none_behind() {
        let temp_dir = TempDir::new().unwrap();
        let json = temp_dir.path().join("settings.json");
        let jsonc = temp_dir.path().join("settings.jsonc");
        // `with_extension("tmp")` gave both of these `settings.tmp`.
        let (json_tmp, jsonc_tmp) = (atomic_temp_path(&json, 0), atomic_temp_path(&jsonc, 0));
        assert_ne!(json_tmp, jsonc_tmp);
        assert_ne!(json_tmp, atomic_temp_path(&json, 0), "one name per write");
        for tmp in [&json_tmp, &jsonc_tmp] {
            // Same directory, so the rename never crosses a filesystem.
            assert_eq!(tmp.parent(), Some(temp_dir.path()));
        }
        assert!(
            json_tmp
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("settings.json.")
        );

        write_atomic(&json, b"{}").unwrap();
        write_atomic(&jsonc, b"// c\n{}").unwrap();
        write_atomic(&json, b"{\"a\":1}").unwrap();
        assert_eq!(fs::read_to_string(&json).unwrap(), "{\"a\":1}");
        assert_eq!(fs::read_to_string(&jsonc).unwrap(), "// c\n{}");
        let mut names: Vec<String> = fs::read_dir(temp_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["settings.json", "settings.jsonc"]);
    }

    #[test]
    fn write_atomic_removes_its_temp_file_when_the_write_fails() {
        let temp_dir = TempDir::new().unwrap();
        // A directory where the file should be: the rename cannot succeed.
        let target = temp_dir.path().join("settings.json");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "x").unwrap();
        assert!(write_atomic(&target, b"{}").is_err());
        let names: Vec<String> = fs::read_dir(temp_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["settings.json"]);
        assert!(target.join("keep").is_file());
    }

    #[test]
    #[cfg(unix)]
    fn write_atomic_keeps_the_mode_of_the_file_it_replaces() {
        use std::os::unix::fs::PermissionsExt;
        let temp_dir = TempDir::new().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;

        // A file the person made private stays private.
        let private = temp_dir.path().join("config.toml");
        fs::write(&private, "token = \"x\"\n").unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&private, b"token = \"y\"\n").unwrap();
        assert_eq!(mode(&private), 0o600);
        assert_eq!(fs::read_to_string(&private).unwrap(), "token = \"y\"\n");

        // Any other mode is kept as it was too, whatever the umask.
        let shared = temp_dir.path().join("settings.json");
        fs::write(&shared, "{}").unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o664)).unwrap();
        write_atomic(&shared, b"{\"a\":1}").unwrap();
        assert_eq!(mode(&shared), 0o664);

        // A new file gets what creating a file gives, as before.
        let fresh = temp_dir.path().join("new.json");
        write_atomic(&fresh, b"{}").unwrap();
        let plain = temp_dir.path().join("plain.json");
        fs::write(&plain, "{}").unwrap();
        assert_eq!(mode(&fresh), mode(&plain));
    }

    #[test]
    #[cfg(windows)]
    fn write_atomic_keeps_an_owner_only_acl_on_windows() {
        let Ok(user) = std::env::var("USERNAME") else {
            return;
        };
        let acl = |path: &Path| -> Option<String> {
            let output = Command::new("icacls").arg(path).output().ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        let temp_dir = TempDir::new().unwrap();
        let file = temp_dir.path().join("mcp-config.json");
        fs::write(&file, "{}").unwrap();
        // Owner only, nothing inherited from the directory.
        let restricted = Command::new("icacls")
            .arg(&file)
            .args(["/inheritance:r", "/grant:r", &format!("{user}:F")])
            .output();
        if !restricted.is_ok_and(|output| output.status.success()) {
            return;
        }
        let Some(before) = acl(&file) else {
            return;
        };
        assert!(!before.contains("(I)"), "{before}");

        write_atomic(&file, b"{\"a\":1}").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"a\":1}");
        // A plain rename would have given the file the directory's inherited
        // entries (marked `(I)`), which let other accounts read it.
        assert_eq!(acl(&file).as_deref(), Some(before.as_str()));
    }

    #[test]
    #[cfg(unix)]
    fn test_write_atomic_preserves_symlink() {
        use std::os::unix::fs::symlink;

        let temp_dir = TempDir::new().unwrap();

        // Create the actual target file in a subdirectory (simulating dotfiles)
        let target_dir = temp_dir.path().join("dotfiles");
        fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("settings.json");
        fs::write(&target_file, r#"{"original": true}"#).unwrap();

        // Create a symlink pointing to the target file
        let symlink_path = temp_dir.path().join("settings.json");
        symlink(&target_file, &symlink_path).unwrap();

        // Verify symlink is set up correctly
        assert!(symlink_path.is_symlink());
        assert_eq!(fs::read_link(&symlink_path).unwrap(), target_file);

        // Write through the symlink using write_atomic
        write_atomic(&symlink_path, b"updated content").unwrap();

        // The symlink should still exist and point to the same target
        assert!(symlink_path.is_symlink(), "symlink should be preserved");
        assert_eq!(
            fs::read_link(&symlink_path).unwrap(),
            target_file,
            "symlink target should be unchanged"
        );

        // The target file should have the new content
        let target_content = fs::read_to_string(&target_file).unwrap();
        assert_eq!(target_content, "updated content");

        // Reading through the symlink should also return the new content
        let symlink_content = fs::read_to_string(&symlink_path).unwrap();
        assert_eq!(symlink_content, "updated content");
    }

    #[test]
    #[cfg(unix)]
    fn test_write_atomic_preserves_relative_symlink() {
        use std::os::unix::fs::symlink;

        let temp_dir = TempDir::new().unwrap();

        // Create the actual target file in a subdirectory
        let target_dir = temp_dir.path().join("dotfiles").join("config");
        fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("settings.json");
        fs::write(&target_file, r#"{"original": true}"#).unwrap();

        // Create a directory for the symlink
        let link_dir = temp_dir.path().join(".config");
        fs::create_dir_all(&link_dir).unwrap();

        // Create a relative symlink
        let symlink_path = link_dir.join("settings.json");
        let relative_target = PathBuf::from("../dotfiles/config/settings.json");
        symlink(&relative_target, &symlink_path).unwrap();

        // Verify symlink is set up correctly
        assert!(symlink_path.is_symlink());

        // Write through the symlink using write_atomic
        write_atomic(&symlink_path, b"relative symlink content").unwrap();

        // The symlink should still exist
        assert!(symlink_path.is_symlink(), "symlink should be preserved");

        // The target file should have the new content
        let target_content = fs::read_to_string(&target_file).unwrap();
        assert_eq!(target_content, "relative symlink content");
    }

    #[test]
    fn test_editor_cli_command_from_path() {
        let cmd = EditorCliCommand::from_path("code");
        assert_eq!(cmd.program, "code");
        assert!(cmd.args_prefix.is_empty());
        assert!(cmd.env_vars.is_empty());
    }

    #[test]
    fn test_editor_cli_command_from_cli_js() {
        let electron = PathBuf::from("/Applications/Cursor.app/Contents/MacOS/Cursor");
        let cli_js = PathBuf::from("/Applications/Cursor.app/Contents/Resources/app/out/cli.js");
        let cmd = EditorCliCommand::from_cli_js(&electron, &cli_js);

        assert_eq!(cmd.program, electron.to_string_lossy());
        assert_eq!(cmd.args_prefix.len(), 1);
        assert_eq!(cmd.args_prefix[0], cli_js.to_string_lossy());
        assert_eq!(cmd.env_vars.len(), 1);
        assert_eq!(cmd.env_vars[0].0, "ELECTRON_RUN_AS_NODE");
        assert_eq!(cmd.env_vars[0].1, "1");
    }

    #[test]
    fn test_editor_cli_command_builds_command_with_args() {
        let cmd = EditorCliCommand::from_path("cursor");
        let built = cmd.command(&["--list-extensions"]);
        // On Windows, from_path uses cmd /C wrapper, so the program is "cmd"
        #[cfg(windows)]
        assert_eq!(built.get_program(), "cmd");
        #[cfg(not(windows))]
        assert_eq!(built.get_program(), "cursor");
    }

    #[test]
    fn test_editor_cli_command_from_cli_js_builds_command_with_env() {
        let electron = PathBuf::from("/usr/bin/electron");
        let cli_js = PathBuf::from("/usr/share/code/resources/app/out/cli.js");
        let cmd = EditorCliCommand::from_cli_js(&electron, &cli_js);
        let built = cmd.command(&["--version"]);

        assert_eq!(built.get_program(), "/usr/bin/electron");
        // Env should include ELECTRON_RUN_AS_NODE
        let envs: Vec<_> = built.get_envs().collect();
        assert!(envs.iter().any(|(k, v)| {
            k.to_string_lossy() == "ELECTRON_RUN_AS_NODE"
                && v.map(|v| v.to_string_lossy() == "1").unwrap_or(false)
        }));
    }

    #[test]
    fn test_resolve_editor_cli_returns_none_for_unknown() {
        // An unknown editor name should return None (no binary in PATH, no known install dirs)
        assert!(resolve_editor_cli("nonexistent-editor-xyz").is_none());
    }

    #[test]
    fn test_resolve_editor_cli_finds_cli_js_fallback() {
        // Create a fake editor installation directory structure (unix only)
        #[cfg(unix)]
        let temp_dir = TempDir::new().unwrap();
        #[cfg(unix)]
        let base = temp_dir.path().join("FakeEditor.app");

        #[cfg(target_os = "macos")]
        {
            let electron = base.join("Contents").join("MacOS").join("Cursor");
            let cli_js = base
                .join("Contents")
                .join("Resources")
                .join("app")
                .join("out")
                .join("cli.js");
            fs::create_dir_all(electron.parent().unwrap()).unwrap();
            fs::create_dir_all(cli_js.parent().unwrap()).unwrap();
            fs::write(&electron, "fake-electron").unwrap();
            fs::write(&cli_js, "fake-cli-js").unwrap();

            // The find_editor_cli_js function searches hardcoded paths,
            // so we can't easily test the full resolution. But we can test the
            // EditorCliCommand::from_cli_js path which is the actual fallback logic.
            let cmd = EditorCliCommand::from_cli_js(&electron, &cli_js);
            assert_eq!(cmd.program, electron.to_string_lossy());
            assert!(!cmd.args_prefix.is_empty());
            assert!(
                cmd.env_vars
                    .iter()
                    .any(|(k, _)| k == "ELECTRON_RUN_AS_NODE")
            );
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let electron = base.join("cursor");
            let cli_js = base
                .join("resources")
                .join("app")
                .join("out")
                .join("cli.js");
            fs::create_dir_all(cli_js.parent().unwrap()).unwrap();
            fs::write(&electron, "fake-electron").unwrap();
            fs::write(&cli_js, "fake-cli-js").unwrap();

            let cmd = EditorCliCommand::from_cli_js(&electron, &cli_js);
            assert_eq!(cmd.program, electron.to_string_lossy());
            assert!(!cmd.args_prefix.is_empty());
            assert!(
                cmd.env_vars
                    .iter()
                    .any(|(k, _)| k == "ELECTRON_RUN_AS_NODE")
            );
        }
    }

    #[test]
    fn test_get_editor_cli_candidates_returns_expected_paths() {
        // Test that candidates are returned for known editors
        let cursor_candidates = get_editor_cli_candidates("cursor");
        assert!(
            !cursor_candidates.is_empty(),
            "cursor should have candidates"
        );

        let code_candidates = get_editor_cli_candidates("code");
        assert!(!code_candidates.is_empty(), "code should have candidates");

        // All candidate paths should end with expected file names
        for (electron, cli_js) in &cursor_candidates {
            assert!(
                cli_js.ends_with("cli.js"),
                "cli.js path should end with cli.js, got: {:?}",
                cli_js
            );
            let electron_name = electron.file_name().unwrap().to_string_lossy().to_string();
            assert!(
                electron_name.contains("Cursor") || electron_name.contains("cursor"),
                "Electron binary for cursor should contain 'cursor' or 'Cursor', got: {}",
                electron_name
            );
        }

        for (electron, cli_js) in &code_candidates {
            assert!(
                cli_js.ends_with("cli.js"),
                "cli.js path should end with cli.js, got: {:?}",
                cli_js
            );
            let electron_name = electron.file_name().unwrap().to_string_lossy().to_string();
            assert!(
                electron_name.contains("Electron")
                    || electron_name.contains("code")
                    || electron_name.contains("Code"),
                "Electron binary for code should contain expected name, got: {}",
                electron_name
            );
        }

        // Unknown editor should return empty
        let unknown_candidates = get_editor_cli_candidates("unknown");
        assert!(unknown_candidates.is_empty());
    }

    #[test]
    fn test_normalize_windows_path_for_shell_converts_windows_path() {
        // Fixes #1413: use forward-slash Windows paths that work in both git bash AND PowerShell
        let path = PathBuf::from(r"C:\Users\Administrator\.autter\bin\autter.exe");
        let result = normalize_windows_path_for_shell(&path);
        assert_eq!(
            result, "C:/Users/Administrator/.autter/bin/autter.exe",
            "should convert Windows path to forward-slash format"
        );
    }

    #[test]
    fn test_normalize_windows_path_for_shell_converts_different_drive_letter() {
        let path = PathBuf::from(r"D:\Projects\code\app.exe");
        let result = normalize_windows_path_for_shell(&path);
        assert_eq!(
            result, "D:/Projects/code/app.exe",
            "should convert D: drive path to forward-slash format"
        );
    }

    #[test]
    fn test_normalize_windows_path_for_shell_preserves_unix_path() {
        let path = PathBuf::from("/usr/local/bin/autter");
        let result = normalize_windows_path_for_shell(&path);
        assert_eq!(
            result, "/usr/local/bin/autter",
            "should preserve unix paths unchanged"
        );
    }

    #[test]
    fn test_normalize_windows_path_for_shell_handles_extended_prefix_after_clean() {
        // After clean_path strips \\?\ prefix, the path looks like C:\...
        let raw = PathBuf::from(r"\\?\C:\Users\USERNAME\.autter\bin\autter.exe");
        let cleaned = clean_path(raw);
        let result = normalize_windows_path_for_shell(&cleaned);
        assert_eq!(
            result, "C:/Users/USERNAME/.autter/bin/autter.exe",
            "should convert cleaned Windows path to forward-slash format"
        );
    }

    #[test]
    fn test_normalize_windows_path_for_shell_handles_drive_relative_path() {
        // Drive-relative path like C:foo (no separator after colon)
        let path = PathBuf::from("C:foo");
        let result = normalize_windows_path_for_shell(&path);
        assert_eq!(
            result, "C:/foo",
            "should insert separator between drive letter and relative path"
        );
    }

    #[test]
    fn test_clean_path_strips_windows_prefix() {
        let path = PathBuf::from(r"\\?\C:\Users\test\.autter\bin\autter.exe");
        let cleaned = clean_path(path);
        let s = cleaned.to_string_lossy();
        assert!(
            !s.starts_with(r"\\?\"),
            "clean_path should strip the \\\\?\\ prefix, got: {}",
            s
        );
        assert!(
            s.contains("autter"),
            "clean_path should preserve the rest of the path, got: {}",
            s
        );
    }

    #[test]
    fn test_clean_path_preserves_normal_windows_path() {
        let path = PathBuf::from(r"C:\Users\test\.autter\bin\autter.exe");
        let cleaned = clean_path(path.clone());
        assert_eq!(cleaned, path);
    }

    #[test]
    fn test_clean_path_preserves_unix_path() {
        let path = PathBuf::from("/usr/local/bin/autter");
        let cleaned = clean_path(path.clone());
        assert_eq!(cleaned, path);
    }

    #[test]
    #[serial]
    fn test_claude_config_dir_defaults_to_home_dot_claude() {
        unsafe {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }
        let dir = claude_config_dir();
        assert_eq!(dir, home_dir().join(".claude"));
    }

    #[test]
    #[serial]
    fn test_claude_config_dir_respects_env_var() {
        let custom = "/tmp/my-claude-config";
        unsafe {
            std::env::set_var("CLAUDE_CONFIG_DIR", custom);
        }
        let dir = claude_config_dir();
        unsafe {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }
        assert_eq!(dir, PathBuf::from(custom));
    }

    #[test]
    #[serial]
    fn test_claude_config_dir_ignores_empty_env_var() {
        unsafe {
            std::env::set_var("CLAUDE_CONFIG_DIR", "");
        }
        let dir = claude_config_dir();
        unsafe {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }
        assert_eq!(dir, home_dir().join(".claude"));
    }

    /// Regression test for #1039: write_atomic should create parent directories
    /// if they do not exist, preventing "No such file or directory" errors.
    #[test]
    fn test_write_atomic_creates_parent_dirs() {
        let temp_dir = TempDir::new().unwrap();
        // Path whose parent directory does NOT yet exist
        let file_path = temp_dir
            .path()
            .join("nonexistent")
            .join("subdir")
            .join("test.json");
        assert!(!file_path.parent().unwrap().exists());

        write_atomic(&file_path, b"{\"key\": \"value\"}").unwrap();

        assert!(file_path.exists());
        let content = fs::read_to_string(&file_path).unwrap();
        assert_eq!(content, "{\"key\": \"value\"}");
    }

    /// Regression test for #1039: ensure_parent_dir handles nested missing dirs.
    #[test]
    fn test_ensure_parent_dir_creates_nested() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir
            .path()
            .join("a")
            .join("b")
            .join("c")
            .join("file.txt");
        assert!(!temp_dir.path().join("a").exists());

        ensure_parent_dir(&file_path).unwrap();

        assert!(file_path.parent().unwrap().exists());
    }

    /// Regression test for #1039: ensure_parent_dir is a no-op for root-level paths.
    #[test]
    fn test_ensure_parent_dir_no_parent() {
        // A path with no parent component should not error
        let path = Path::new("standalone_file.txt");
        ensure_parent_dir(path).unwrap();
    }

    #[test]
    fn test_confirm_extension_listed_trusts_exit_code_when_check_fails() {
        // A broken/unresolvable CLI must not overrule the install's exit code.
        let cli = EditorCliCommand::from_path("autter-nonexistent-editor-cli");
        assert!(confirm_extension_listed(&cli, "autter.autter-vscode").is_ok());
    }

    /// A stand-in editor CLI: a shell script that appends each call's
    /// arguments to `calls.log` beside it, then runs `body`.
    #[cfg(unix)]
    fn fake_editor_cli(dir: &Path, body: &str) -> EditorCliCommand {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-editor");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$@\" >> \"{}\"\n{body}\n",
                dir.join("calls.log").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        EditorCliCommand::from_program(&script)
    }

    #[cfg(unix)]
    fn fake_editor_calls(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn test_confirm_extension_listed_rejects_missing_extension() {
        // Answers `--version`, lists no extensions: a definitive "not listed".
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_editor_cli(
            dir.path(),
            "if [ \"$1\" = \"--version\" ]; then echo 1.144.1; fi",
        );
        let err = confirm_extension_listed(&cli, "autter.autter-vscode").unwrap_err();
        assert!(err.to_string().contains("missing from its extension list"));
    }

    /// The row's report: `code` resolved to the editor window, every call
    /// opened another window and `--version` printed nothing. One silent
    /// `--version` is the last call this process makes to that program.
    #[cfg(unix)]
    #[test]
    fn silent_editor_cli_is_called_once_and_never_again() {
        let dir = tempfile::tempdir().unwrap();
        // Exits 0 and prints nothing, whatever it is asked.
        let cli = fake_editor_cli(dir.path(), "exit 0");

        let err = get_editor_version(&cli).unwrap_err().to_string();
        assert!(err.contains("printed nothing"), "{err}");
        assert!(err.contains("Install from VSIX"), "{err}");

        assert!(is_vsc_editor_extension_installed(&cli, "autter.autter-vscode").is_err());
        assert!(install_vsc_editor_extension(&cli, "autter.autter-vscode").is_err());
        assert!(
            install_vsc_editor_extension_with_vsix_fallback(&cli, "autter.autter-vscode").is_err()
        );
        assert!(uninstall_vsc_editor_extension(&cli, "autter.autter-vscode").is_err());
        assert!(get_editor_version(&cli).is_err());
        let result = uninstall_autter_editor_extension(
            "VS Code",
            Some(fake_editor_cli(dir.path(), "exit 0")),
            "autter.autter-vscode",
            false,
        );
        assert!(!result.changed);

        // The first `--version` was the only call: a later version check
        // (doctor and install-hooks ask from both the VS Code and the GitHub
        // Copilot checks, which opened two windows per run on Windows) does
        // not run it again.
        let again = get_editor_version(&cli).unwrap_err().to_string();
        assert!(again.contains("printed nothing"), "{again}");
        assert_eq!(fake_editor_calls(dir.path()), vec!["--version".to_string()]);
    }

    /// Without a version check first (the install path), the extension calls
    /// ask `--version` once and stop there.
    #[cfg(unix)]
    #[test]
    fn extension_calls_check_the_cli_answers_before_running_it() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_editor_cli(dir.path(), "exit 0");
        assert!(is_vsc_editor_extension_installed(&cli, "autter.autter-vscode").is_err());
        assert!(install_vsc_editor_extension(&cli, "autter.autter-vscode").is_err());
        assert_eq!(fake_editor_calls(dir.path()), vec!["--version".to_string()]);

        // A CLI that answers is asked `--version` once, then used normally.
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_editor_cli(
            dir.path(),
            "case \"$1\" in --version) echo 1.144.1;; --list-extensions) echo autter.autter-vscode;; esac",
        );
        assert!(is_vsc_editor_extension_installed(&cli, "autter.autter-vscode").unwrap());
        assert!(is_vsc_editor_extension_installed(&cli, "autter.autter-vscode").unwrap());
        assert_eq!(
            fake_editor_calls(dir.path()),
            vec!["--version", "--list-extensions", "--list-extensions"]
        );
    }

    /// A Windows machine's files, matched without regard to case as NTFS does.
    fn windows_files(files: &[PathBuf]) -> impl Fn(&Path) -> bool + '_ {
        move |path: &Path| {
            let wanted = path.to_string_lossy().to_ascii_lowercase();
            files
                .iter()
                .any(|file| file.to_string_lossy().to_ascii_lowercase() == wanted)
        }
    }

    fn default_pathext() -> Vec<String> {
        windows_pathext(Some(".COM;.EXE;.BAT;.CMD;.VBS;.JS"))
    }

    #[test]
    fn windows_pathext_is_lowercased_and_defaults_when_unset() {
        assert_eq!(
            windows_pathext(Some(".COM;.EXE; .BAT ;CMD;;")),
            vec![".com", ".exe", ".bat", ".cmd"]
        );
        assert_eq!(windows_pathext(None), vec![".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(
            windows_pathext(Some("")),
            vec![".com", ".exe", ".bat", ".cmd"]
        );
    }

    /// Regression: `Code.exe`'s folder before `bin\code.cmd` on PATH. `cmd /C
    /// code` ran the window; onboarding, doctor and uninstall each opened
    /// about ten. The command line beside the window is used instead.
    #[test]
    fn windows_code_exe_before_bin_on_path_uses_the_cmd_wrapper() {
        let install = PathBuf::from("C:/Users/dev/AppData/Local/Programs/Microsoft VS Code");
        let files = vec![
            install.join("Code.exe"),
            install.join("bin").join("code.cmd"),
            install.join("bin").join("code"),
            install
                .join("resources")
                .join("app")
                .join("out")
                .join("cli.js"),
        ];
        let is_file = windows_files(&files);
        let wrapper = WindowsEditorCli::Wrapper(install.join("bin").join("code.cmd"));

        // The reported order: install folder first, then bin.
        let path = vec![
            PathBuf::from("C:/Windows/System32"),
            install.clone(),
            install.join("bin"),
        ];
        assert_eq!(
            plan_windows_editor_cli("code", &path, &default_pathext(), &is_file),
            Some(wrapper.clone())
        );
        // Only the install folder on PATH.
        assert_eq!(
            plan_windows_editor_cli(
                "code",
                std::slice::from_ref(&install),
                &default_pathext(),
                &is_file
            ),
            Some(wrapper.clone())
        );
        // The normal order.
        assert_eq!(
            plan_windows_editor_cli(
                "code",
                &[install.join("bin"), install.clone()],
                &default_pathext(),
                &is_file
            ),
            Some(wrapper.clone())
        );

        // What runs is the wrapper's full path, never the bare name through
        // `cmd /C`, and never the window executable.
        let command = EditorCliCommand::from_windows_plan(&wrapper);
        assert_eq!(
            PathBuf::from(&command.program),
            install.join("bin").join("code.cmd")
        );
        assert!(command.args_prefix.is_empty());
        assert!(command.env_vars.is_empty());
    }

    #[test]
    fn windows_editor_window_without_a_wrapper_runs_cli_js_as_node() {
        let install = PathBuf::from("C:/Portable/VSCode");
        let cli_js = install
            .join("resources")
            .join("app")
            .join("out")
            .join("cli.js");
        let files = vec![install.join("Code.exe"), cli_js.clone()];
        let plan = plan_windows_editor_cli(
            "code",
            std::slice::from_ref(&install),
            &default_pathext(),
            &windows_files(&files),
        )
        .unwrap();
        assert_eq!(
            plan,
            WindowsEditorCli::CliJs {
                electron: install.join("code.exe"),
                cli_js: cli_js.clone(),
            }
        );
        let command = EditorCliCommand::from_windows_plan(&plan);
        assert_eq!(
            command.args_prefix,
            vec![cli_js.to_string_lossy().to_string()]
        );
        assert_eq!(
            command.env_vars,
            vec![("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string())]
        );
    }

    #[test]
    fn windows_cursor_window_uses_the_wrapper_under_resources() {
        let install = PathBuf::from("C:/Users/dev/AppData/Local/Programs/cursor");
        let wrapper = install
            .join("resources")
            .join("app")
            .join("bin")
            .join("cursor.cmd");
        let files = vec![install.join("Cursor.exe"), wrapper.clone()];
        assert_eq!(
            plan_windows_editor_cli(
                "cursor",
                std::slice::from_ref(&install),
                &default_pathext(),
                &windows_files(&files)
            ),
            Some(WindowsEditorCli::Wrapper(wrapper))
        );
    }

    #[test]
    fn windows_unknown_executable_is_a_last_resort_behind_any_wrapper() {
        let tools = PathBuf::from("C:/tools");
        let bin = PathBuf::from("C:/vscode/bin");
        let files = vec![tools.join("code.exe"), bin.join("code.cmd")];
        let is_file = windows_files(&files);
        // A wrapper later on PATH wins over an executable nothing identifies.
        assert_eq!(
            plan_windows_editor_cli(
                "code",
                &[tools.clone(), bin.clone()],
                &default_pathext(),
                &is_file
            ),
            Some(WindowsEditorCli::Wrapper(bin.join("code.cmd")))
        );
        // With no wrapper anywhere it is still returned (and the empty
        // `--version` check stops it if it turns out to be a window).
        assert_eq!(
            plan_windows_editor_cli(
                "code",
                std::slice::from_ref(&tools),
                &default_pathext(),
                &is_file
            ),
            Some(WindowsEditorCli::Executable(tools.join("code.exe")))
        );
        // Nothing on PATH; an extensionless `code` (the Git Bash script) is
        // not something `cmd.exe` can run.
        let files = vec![bin.join("code")];
        assert_eq!(
            plan_windows_editor_cli(
                "code",
                &[PathBuf::new(), bin],
                &default_pathext(),
                &windows_files(&files)
            ),
            None
        );
    }
}
