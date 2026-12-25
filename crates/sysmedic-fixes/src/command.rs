//! Executing [`FixCommand`]s, behind a trait so tests never touch the system.

use std::io::Read;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sysmedic_core::fix::FixCommand;

/// How long a single fix command may run before it is killed.
///
/// Fix commands had no limit at all, while every collector command has had a
/// ten-second one for as long as there have been collectors. The asymmetry was
/// backwards: these run **as root**, from a GUI whose only feedback is a
/// "Applying the fix…" toast that never times out. `apt-get` waiting on the
/// dpkg lock another process holds, or on a debconf prompt nobody can see,
/// hung the privileged helper indefinitely with the spinner still turning.
///
/// Generous, because the work is real: `autoremove --purge` on a slow disk,
/// or a journal vacuum over gigabytes, legitimately takes minutes.
const FIX_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a timed-out command gets to stop by itself after SIGTERM before it
/// is killed. dpkg uses it to finish the package it is on.
const TERM_GRACE: Duration = Duration::from_secs(10);

/// Runs commands. `RealRunner` shells out; tests use `RecordingRunner`.
pub trait CommandRunner: Send + Sync {
    fn run(&self, command: &FixCommand) -> Result<String, String>;

    /// Run a command that only reads state, and return what it printed.
    fn query(&self, command: &FixCommand) -> Result<String, String> {
        self.run(command)
    }
}

/// Executes commands for real (no shell — program + args directly).
pub struct RealRunner;

use sysmedic_core::paths::SAFE_PATH;

impl CommandRunner for RealRunner {
    fn run(&self, command: &FixCommand) -> Result<String, String> {
        run_with_timeout(command, FIX_TIMEOUT)
    }
}

/// Stop `child` and everything it started.
///
/// `child.kill()` reached `apt-get` alone: the `dpkg` it had launched went on
/// changing packages, as root and holding the lock, after the user had been
/// told the fix was stopped. The command runs in a process group of its own,
/// so the whole group gets SIGTERM, a moment to finish, then SIGKILL.
fn stop_group(child: &mut Child) {
    let group = child.id() as libc::pid_t;
    // SAFETY: plain syscalls on a process group this process created.
    let signal = |sig| unsafe { libc::killpg(group, sig) } == 0;
    signal(libc::SIGTERM);
    let start = Instant::now();
    loop {
        let _ = child.try_wait(); // reap the leader so the group can empty
        if !signal(0) {
            return; // nobody left
        }
        if start.elapsed() >= TERM_GRACE {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    signal(libc::SIGKILL);
    let _ = child.wait();
}

/// Ignores Ctrl+C and a closed terminal while a fix command runs.
///
/// The command is in a process group of its own, so those signals reach only
/// this process. Dying from one would leave a root `apt-get` running with
/// nobody to enforce the timeout or to record in the journal how it ended.
struct IgnoreInterrupts([(libc::c_int, libc::sighandler_t); 2]);

impl IgnoreInterrupts {
    fn new() -> Self {
        // SAFETY: installs SIG_IGN, which runs no code of ours.
        IgnoreInterrupts(
            [libc::SIGINT, libc::SIGHUP].map(|s| (s, unsafe { libc::signal(s, libc::SIG_IGN) })),
        )
    }
}

impl Drop for IgnoreInterrupts {
    fn drop(&mut self) {
        for (signal, previous) in self.0 {
            // SAFETY: restores the disposition `new` was given back.
            unsafe { libc::signal(signal, previous) };
        }
    }
}

fn run_with_timeout(command: &FixCommand, timeout: Duration) -> Result<String, String> {
    let _uninterrupted = IgnoreInterrupts::new();
    let mut child = Command::new(&command.program)
        .args(&command.args)
        .env("PATH", SAFE_PATH)
        // A fix runs unattended behind a polkit prompt: there is no
        // terminal to answer a question on. `DEBIAN_FRONTEND` tells
        // apt/dpkg not to ask one, and a closed stdin means a tool that
        // asks anyway reads EOF and gives up instead of blocking forever
        // on a prompt no human will ever see.
        .env("DEBIAN_FRONTEND", "noninteractive")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to launch `{}`: {e}", command.program))?;

    // Drain both pipes on their own threads: a command that fills a pipe
    // buffer while we wait on the child would deadlock against us.
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || read_all(out_pipe.as_mut()));
    let err_reader = std::thread::spawn(move || read_all(err_pipe.as_mut()));

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    stop_group(&mut child);
                    return Err(format!(
                        "`{}` was still running after {} seconds and was stopped; \
                             the system may have been left partly changed",
                        command.display(),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                return Err(format!(
                    "`{}` could not be waited on: {e}",
                    command.display()
                ))
            }
        }
    };

    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if status.success() {
        Ok(stdout.trim().to_string())
    } else {
        Err(format!(
            "`{}` exited with {}: {}",
            command.display(),
            status,
            stderr.trim()
        ))
    }
}

fn read_all(pipe: Option<&mut impl Read>) -> String {
    let Some(pipe) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = pipe.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Records the commands it is asked to run and returns canned output,
/// without executing anything. For unit tests.
#[derive(Default)]
pub struct RecordingRunner {
    pub executed: std::sync::Mutex<Vec<FixCommand>>,
    pub fail_on: Option<String>,
    /// What every [`CommandRunner::query`] answers. Queries are not recorded
    /// in `executed`: they change nothing.
    pub answer: String,
}

impl RecordingRunner {
    pub fn new() -> Self {
        RecordingRunner::default()
    }

    /// Make the runner fail when it sees a command whose program equals
    /// `program` (used to test error handling).
    pub fn failing_on(program: &str) -> Self {
        RecordingRunner {
            executed: std::sync::Mutex::new(Vec::new()),
            fail_on: Some(program.to_string()),
            answer: String::new(),
        }
    }

    /// Make every query answer `text`.
    pub fn answering(text: &str) -> Self {
        RecordingRunner {
            answer: text.to_string(),
            ..RecordingRunner::default()
        }
    }

    pub fn commands(&self) -> Vec<FixCommand> {
        self.executed.lock().unwrap().clone()
    }
}

impl CommandRunner for RecordingRunner {
    fn query(&self, command: &FixCommand) -> Result<String, String> {
        if self.fail_on.as_deref() == Some(command.program.as_str()) {
            return Err(format!("simulated failure of {}", command.program));
        }
        Ok(self.answer.clone())
    }

    fn run(&self, command: &FixCommand) -> Result<String, String> {
        if self.fail_on.as_deref() == Some(command.program.as_str()) {
            return Err(format!("simulated failure of {}", command.program));
        }
        self.executed.lock().unwrap().push(command.clone());
        Ok(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_out_command_takes_its_children_with_it() {
        // `sh` starts a child and waits, the way apt-get waits for dpkg. The
        // child would create the marker a second after the timeout.
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child-survived");
        let script = format!("(sleep 1.2; touch '{}') & wait", marker.display());
        let error = run_with_timeout(
            &FixCommand::new("sh", &["-c", &script]),
            Duration::from_millis(200),
        )
        .expect_err("must time out");
        assert!(error.contains("was stopped"), "{error}");
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the child outlived its parent");
    }

    #[test]
    fn output_and_failure_are_reported() {
        let sh = |script| RealRunner.run(&FixCommand::new("sh", &["-c", script]));
        assert_eq!(sh("echo done").unwrap(), "done");
        assert!(sh("echo why >&2; exit 3").unwrap_err().contains("why"));
    }
}
