//! Short questions to the user's shell: what is on the PATH, what `gh` says.

use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(crate) struct Answer {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `script` in the user's login shell, since an app started from the Finder does not
/// have the user's PATH. `interactive` also reads the files that terminal tabs read, such as
/// `.zshrc`. Whatever is still running after `timeout` is killed, and `None` is returned.
pub(crate) fn ask(
    script: &str,
    interactive: bool,
    directory: Option<&Path>,
    timeout: Duration,
) -> Option<Answer> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_owned());
    ask_with(&shell, script, interactive, directory, timeout)
}

fn ask_with(
    shell: &str,
    script: &str,
    interactive: bool,
    directory: Option<&Path>,
    timeout: Duration,
) -> Option<Answer> {
    let start = Instant::now();
    let mut command = Command::new(shell);
    command.arg("-l");
    if interactive {
        command.arg("-i");
    }
    command
        .args(["-c", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    // SAFETY: `setsid` is async-signal-safe and touches no memory. In a session of its own,
    // an interactive shell cannot take over the terminal Mansio was started from, and the
    // whole group can be killed at once.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().ok()?;
    let group = child.id() as libc::pid_t;
    let stdout = read(child.stdout.take()?);
    let stderr = read(child.stderr.take()?);
    let left = || timeout.saturating_sub(start.elapsed());
    // Both pipes close when the shell and everything it started are done with them.
    let output = stdout
        .recv_timeout(left())
        .and_then(|out| Ok((out, stderr.recv_timeout(left())?)));
    if output.is_err() {
        // SAFETY: the child has not been waited for, so its ID still names its group.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let status = child.wait().ok()?;
    let (stdout, stderr) = output.ok()?;
    Some(Answer {
        status,
        stdout,
        stderr,
    })
}

fn read(mut pipe: impl std::io::Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::ask_with;
    use std::time::{Duration, Instant};

    #[test]
    fn answers_or_gives_up() {
        let answer = ask_with(
            "/bin/sh",
            "echo out; echo err >&2; exit 3",
            false,
            None,
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(answer.stdout, "out\n");
        assert!(answer.stderr.contains("err"));
        assert_eq!(answer.status.code(), Some(3));

        let start = Instant::now();
        let hung = ask_with(
            "/bin/sh",
            "sleep 60",
            false,
            None,
            Duration::from_millis(300),
        );
        assert!(hung.is_none());
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}
