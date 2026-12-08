use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const OUTPUT_DRAIN_GRACE: Duration = Duration::from_millis(200);
const OUTPUT_DRAIN_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone)]
pub(crate) struct TimedCommandOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub diagnostics: Vec<String>,
    pub wait_error: Option<String>,
}

enum OutputEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    StdoutDone,
    StderrDone,
    StdoutError(String),
    StderrError(String),
}

#[derive(Default)]
struct OutputState {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_done: bool,
    stderr_done: bool,
    diagnostics: Vec<String>,
}

impl OutputState {
    fn complete(&self) -> bool {
        self.stdout_done && self.stderr_done
    }

    fn finish(
        self,
        status: Option<i32>,
        timed_out: bool,
        wait_error: Option<String>,
    ) -> TimedCommandOutput {
        TimedCommandOutput {
            status,
            stdout: String::from_utf8_lossy(&self.stdout).trim().to_string(),
            stderr: String::from_utf8_lossy(&self.stderr).trim().to_string(),
            timed_out,
            diagnostics: self.diagnostics,
            wait_error,
        }
    }
}

pub(crate) fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    timeout: Duration,
    poll_interval: Duration,
    env_remove: &[&str],
) -> Result<TimedCommandOutput, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in env_remove {
        command.env_remove(key);
    }
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }

    let mut child = command
        .spawn()
        .map_err(|e| format!("failed to execute: {}", e))?;

    let (tx, rx) = mpsc::channel();
    let mut output = OutputState::default();
    match child.stdout.take() {
        Some(stdout) => spawn_output_reader(stdout, tx.clone(), true),
        None => output.stdout_done = true,
    }
    match child.stderr.take() {
        Some(stderr) => spawn_output_reader(stderr, tx.clone(), false),
        None => output.stderr_done = true,
    }
    drop(tx);

    let start = Instant::now();
    loop {
        drain_output_events(&rx, &mut output);
        match child.try_wait() {
            Ok(Some(status)) => {
                collect_output_until(
                    &rx,
                    &mut output,
                    Instant::now() + OUTPUT_DRAIN_GRACE,
                    OUTPUT_DRAIN_POLL,
                );
                if !output.complete() {
                    output.diagnostics.push(
                        "output collection did not finish after the child exited; descendant processes may still be holding stdout/stderr open".to_string(),
                    );
                }
                return Ok(output.finish(status.code(), false, None));
            }
            Ok(None) if start.elapsed() >= timeout => {
                let kill_result = child.kill();
                match &kill_result {
                    Ok(()) => output
                        .diagnostics
                        .push("sent kill to child process".to_string()),
                    Err(e) => output
                        .diagnostics
                        .push(format!("failed to kill child process: {}", e)),
                }

                let wait_result = child.wait();
                let status = match wait_result {
                    Ok(status) => {
                        output.diagnostics.push(format!(
                            "child process exited after timeout with status {}",
                            status
                                .code()
                                .map(|code| code.to_string())
                                .unwrap_or_else(|| "signal".to_string())
                        ));
                        status.code()
                    }
                    Err(e) => {
                        output
                            .diagnostics
                            .push(format!("failed to wait for child after timeout: {}", e));
                        None
                    }
                };

                collect_output_until(
                    &rx,
                    &mut output,
                    Instant::now() + OUTPUT_DRAIN_GRACE,
                    OUTPUT_DRAIN_POLL,
                );
                if !output.complete() {
                    output.diagnostics.push(
                        "output collection incomplete after timeout; descendant processes may still be holding stdout/stderr open".to_string(),
                    );
                }
                return Ok(output.finish(status, true, None));
            }
            Ok(None) => {
                std::thread::sleep(poll_interval);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                collect_output_until(
                    &rx,
                    &mut output,
                    Instant::now() + OUTPUT_DRAIN_GRACE,
                    OUTPUT_DRAIN_POLL,
                );
                return Ok(output.finish(None, false, Some(e.to_string())));
            }
        }
    }
}

fn spawn_output_reader<R>(mut reader: R, tx: Sender<OutputEvent>, stdout: bool)
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut buf = [0_u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let event = if stdout {
                        OutputEvent::Stdout(buf[..n].to_vec())
                    } else {
                        OutputEvent::Stderr(buf[..n].to_vec())
                    };
                    if tx.send(event).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let event = if stdout {
                        OutputEvent::StdoutError(e.to_string())
                    } else {
                        OutputEvent::StderrError(e.to_string())
                    };
                    let _ = tx.send(event);
                    return;
                }
            }
        }

        let event = if stdout {
            OutputEvent::StdoutDone
        } else {
            OutputEvent::StderrDone
        };
        let _ = tx.send(event);
    });
}

fn collect_output_until(
    rx: &Receiver<OutputEvent>,
    output: &mut OutputState,
    deadline: Instant,
    poll_interval: Duration,
) {
    while !output.complete() && Instant::now() < deadline {
        drain_output_events(rx, output);
        if output.complete() {
            break;
        }
        std::thread::sleep(poll_interval);
    }
    drain_output_events(rx, output);
}

fn drain_output_events(rx: &Receiver<OutputEvent>, output: &mut OutputState) {
    while let Ok(event) = rx.try_recv() {
        match event {
            OutputEvent::Stdout(bytes) => output.stdout.extend(bytes),
            OutputEvent::Stderr(bytes) => output.stderr.extend(bytes),
            OutputEvent::StdoutDone => output.stdout_done = true,
            OutputEvent::StderrDone => output.stderr_done = true,
            OutputEvent::StdoutError(err) => {
                output
                    .diagnostics
                    .push(format!("failed to read stdout: {}", err));
                output.stdout_done = true;
            }
            OutputEvent::StderrError(err) => {
                output
                    .diagnostics
                    .push(format!("failed to read stderr: {}", err));
                output.stderr_done = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helper processes of the commands a coding agent drives.
//
// `autter setup apply`, `autter setup status` and `autter mcp connect` start
// other programs: an agent's own CLI (`claude mcp add`), an editor's CLI
// (`code --install-extension`). One that stops to ask a question would hang
// the command for ever, and the coding agent that ran it with it. These
// children get no stdin, a time limit, and are stopped with everything they
// started when it runs out.
// ---------------------------------------------------------------------------

/// How long a child that has exited may keep its output pipes open (through
/// a process it started) before its output is taken as it is.
const PIPE_GRACE: Duration = Duration::from_millis(500);
/// How long the pipes get to close after a timed-out child's tree was stopped.
const KILL_GRACE: Duration = Duration::from_secs(2);
const WAIT_POLL: Duration = Duration::from_millis(25);

/// The limits [`bound_children`] set for this process.
#[derive(Debug, Clone, Copy)]
struct ChildBounds {
    per_child: Duration,
    deadline: Instant,
}

static CHILD_BOUNDS: Mutex<Option<ChildBounds>> = Mutex::new(None);

/// From now on, every helper process started through [`output_bounded`] gets
/// at most `per_child`, and all of them together about `total`: once that is
/// used up each further child gets one second. Called once, first thing, by
/// the commands a coding agent drives. Commands that never call it keep
/// running their helpers as before, with no limit.
pub(crate) fn bound_children(per_child: Duration, total: Duration) {
    let bounds = ChildBounds {
        per_child,
        deadline: Instant::now() + total,
    };
    *CHILD_BOUNDS.lock().unwrap_or_else(|e| e.into_inner()) = Some(bounds);
}

/// The time limit for a child started at `now` under `bounds`.
fn limit_at(bounds: ChildBounds, now: Instant) -> Duration {
    bounds
        .per_child
        .min(bounds.deadline.saturating_duration_since(now))
        .max(Duration::from_secs(1))
}

/// The time limit for a child started now, when this process bounds them.
fn child_limit() -> Option<Duration> {
    let bounds = *CHILD_BOUNDS.lock().unwrap_or_else(|e| e.into_inner());
    bounds.map(|bounds| limit_at(bounds, Instant::now()))
}

/// `command.output()`. In a process that called [`bound_children`] the child
/// gets no stdin and a time limit instead: see [`output_with_timeout`].
pub(crate) fn output_bounded(command: &mut Command) -> std::io::Result<Output> {
    match child_limit() {
        Some(limit) => output_with_timeout(command, limit),
        None => command.output(),
    }
}

/// `command.status()`. In a process that called [`bound_children`] the child
/// gets no stdin and a time limit instead, and its output is discarded.
pub(crate) fn status_bounded(command: &mut Command) -> std::io::Result<ExitStatus> {
    match child_limit() {
        Some(limit) => output_with_timeout(command, limit).map(|output| output.status),
        None => command.status(),
    }
}

/// Run `work` on a thread of its own and wait at most `limit` for it. `None`
/// when it is still running then: the thread is left behind, and ends with
/// the process. For a step that starts no child of its own to stop (the
/// background service's restart waits on a socket), so that the command
/// still answers.
pub(crate) fn finish_within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver.recv_timeout(limit).ok()
}

/// Whether `error` is [`output_with_timeout`] giving up on a child.
pub(crate) fn is_timeout(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::TimedOut
}

/// Run `command` with stdin closed and collect its output, for at most
/// `timeout`. A child that is still running then is stopped together with
/// every process it started, and the error is of kind `TimedOut`.
pub(crate) fn output_with_timeout(
    command: &mut Command,
    timeout: Duration,
) -> std::io::Result<Output> {
    let finished = wait_bounded(command, timeout)?;
    match finished.status {
        Some(status) => Ok(Output {
            status,
            stdout: finished.stdout,
            stderr: finished.stderr,
        }),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "did not finish within {} seconds and was stopped",
                timeout.as_secs().max(1)
            ),
        )),
    }
}

/// How a bounded child ended.
struct Finished {
    /// None: it ran out of time and was stopped.
    status: Option<ExitStatus>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// Both output pipes reached their end: nothing the child started still
    /// holds them.
    #[cfg_attr(not(test), allow(dead_code))]
    pipes_closed: bool,
}

/// One output pipe, read on its own thread so a full pipe never blocks the
/// child and a pipe a grandchild keeps open never blocks the caller.
struct PipeReader {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

impl PipeReader {
    fn start<R: Read + Send + 'static>(pipe: Option<R>) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (sender, done) = mpsc::channel();
        if let Some(mut pipe) = pipe {
            let sink = Arc::clone(&bytes);
            std::thread::spawn(move || {
                let mut buffer = [0_u8; 8192];
                loop {
                    match pipe.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => sink
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend_from_slice(&buffer[..read]),
                    }
                }
                let _ = sender.send(());
            });
        } else {
            let _ = sender.send(());
        }
        Self { bytes, done }
    }

    /// What was read, waiting until `deadline` for the pipe to close:
    /// `(bytes, closed)`.
    fn finish(self, deadline: Instant) -> (Vec<u8>, bool) {
        let closed = self
            .done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_ok();
        let bytes = std::mem::take(&mut *self.bytes.lock().unwrap_or_else(|e| e.into_inner()));
        (bytes, closed)
    }
}

fn wait_bounded(command: &mut Command, timeout: Duration) -> std::io::Result<Finished> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so the whole group can be stopped on a timeout.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);

    let mut child = command.spawn()?;
    let stdout = PipeReader::start(child.stdout.take());
    let stderr = PipeReader::start(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(WAIT_POLL),
            Err(error) => {
                kill_tree(&mut child);
                let _ = child.wait();
                return Err(error);
            }
        }
    };
    let grace = if status.is_some() {
        PIPE_GRACE
    } else {
        kill_tree(&mut child);
        let _ = child.wait();
        KILL_GRACE
    };
    let pipes_until = Instant::now() + grace;
    let (stdout, stdout_closed) = stdout.finish(pipes_until);
    let (stderr, stderr_closed) = stderr.finish(pipes_until);
    Ok(Finished {
        status,
        stdout,
        stderr,
        pipes_closed: stdout_closed && stderr_closed,
    })
}

/// Stop `child` and every process it started. On Windows an npm-installed
/// CLI runs as `cmd /C <shim>`, so the program itself is a grandchild that
/// outlives a kill of `cmd`: `taskkill /T` takes the tree.
#[cfg(windows)]
fn kill_tree(child: &mut Child) {
    let mut taskkill = Command::new("taskkill");
    taskkill
        .args(["/F", "/T", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    std::os::windows::process::CommandExt::creation_flags(
        &mut taskkill,
        crate::utils::CREATE_NO_WINDOW,
    );
    let _ = taskkill.status();
    let _ = child.kill();
}

/// Stop `child` and every process it started: it leads its own process group
/// (see [`wait_bounded`]), which is signalled as a whole.
#[cfg(unix)]
fn kill_tree(child: &mut Child) {
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: `kill` takes plain integers; a negative pid names the
        // process group the child was started as the leader of.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

#[cfg(not(any(unix, windows)))]
fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell that starts a second process which sleeps for half a minute:
    /// the shape of `cmd /C claude.cmd mcp add ...`.
    fn sleeping_tree() -> Command {
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            command.args(["/C", "ping", "-n", "30", "127.0.0.1"]);
            command
        }
        #[cfg(not(windows))]
        {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30; true"]);
            command
        }
    }

    #[test]
    fn a_child_that_does_not_finish_is_stopped_with_what_it_started() {
        let started = Instant::now();
        let finished = wait_bounded(&mut sleeping_tree(), Duration::from_secs(1)).unwrap();
        assert!(finished.status.is_none(), "it must have timed out");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "took {:?}",
            started.elapsed()
        );
        // The sleeping grandchild held the output pipes; they closed, so it
        // is gone too.
        assert!(
            finished.pipes_closed,
            "a process of the tree is still alive"
        );

        let error = output_with_timeout(&mut sleeping_tree(), Duration::from_secs(1)).unwrap_err();
        assert!(is_timeout(&error), "{error}");
        assert!(error.to_string().contains("was stopped"), "{error}");
    }

    #[test]
    fn a_child_that_reads_stdin_gets_none_and_its_output_is_collected() {
        // `more` and `cat` copy stdin to stdout: with a terminal for stdin
        // they would wait for a person.
        #[cfg(windows)]
        let mut reader = {
            let mut command = Command::new("cmd");
            command.args(["/C", "echo ready& more"]);
            command
        };
        #[cfg(not(windows))]
        let mut reader = {
            let mut command = Command::new("sh");
            command.args(["-c", "echo ready; cat"]);
            command
        };
        let output = output_with_timeout(&mut reader, Duration::from_secs(20)).unwrap();
        assert!(output.status.success(), "{:?}", output.status);
        assert!(String::from_utf8_lossy(&output.stdout).contains("ready"));
    }

    #[test]
    fn a_program_that_is_not_there_is_an_ordinary_error() {
        let mut missing = Command::new("autter-test-no-such-program");
        let error = output_with_timeout(&mut missing, Duration::from_secs(5)).unwrap_err();
        assert!(!is_timeout(&error), "{error}");
    }

    #[test]
    fn work_that_does_not_finish_in_time_is_given_up_on() {
        assert_eq!(finish_within(Duration::from_secs(10), || 7), Some(7));
        let started = Instant::now();
        let late = finish_within(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(5));
            7
        });
        assert_eq!(late, None);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn each_child_gets_its_limit_until_the_total_is_used_up() {
        let now = Instant::now();
        let bounds = ChildBounds {
            per_child: Duration::from_secs(60),
            deadline: now + Duration::from_secs(90),
        };
        assert_eq!(limit_at(bounds, now), Duration::from_secs(60));
        assert_eq!(
            limit_at(bounds, now + Duration::from_secs(70)),
            Duration::from_secs(20)
        );
        // Past the total a child still gets a moment, never nothing.
        assert_eq!(
            limit_at(bounds, now + Duration::from_secs(500)),
            Duration::from_secs(1)
        );
    }
}
