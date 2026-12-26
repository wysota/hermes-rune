//! Runs one `device.exec` script on this computer (HER-296): `bash -c` (`-lc` for a login shell),
//! stdin from the request, combined stdout and stderr kept as a tail of at most 1 MiB. A run that
//! outlives its timeout exits 124; a cancelled run exits 130. Only safe Rust: the process is killed
//! through `std::process::Child::kill`, so a grandchild that keeps the pipes open is detached, not
//! waited for.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Most output kept; older bytes are dropped and the result is marked `truncated`.
pub const TAIL_CAP: usize = 1024 * 1024;
/// Exit code of a run that hit its timeout.
pub const EXIT_TIMEOUT: i32 = 124;
/// Exit code of a run that was cancelled.
pub const EXIT_CANCELLED: i32 = 130;
/// How long the output readers are given to finish after the process ends.
const READER_GRACE: Duration = Duration::from_secs(2);

/// Refusal shown when Windows has no Git Bash (Desktop's `GIT_BASH_NEEDED`).
pub const GIT_BASH_NEEDED: &str = "Git for Windows is needed to run commands on this computer. Install Git for Windows (it provides Git Bash), then try again.";

/// Keeps the newest [`TAIL_CAP`] bytes of a stream.
#[derive(Default)]
pub struct Tail {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl Tail {
    pub fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend(chunk);
        if self.bytes.len() > TAIL_CAP {
            let excess = self.bytes.len() - TAIL_CAP;
            self.bytes.drain(..excess);
            self.truncated = true;
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// The kept bytes as text. Invalid UTF-8 (a cut sequence at the start) becomes U+FFFD.
    pub fn text(&self) -> String {
        let bytes: Vec<u8> = self.bytes.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// What to run.
#[derive(Debug, Clone, Copy)]
pub struct ExecSpec<'a> {
    pub command: &'a str,
    pub login: bool,
    pub stdin: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub timeout: Duration,
}

/// The `device.exec` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutcome {
    pub output: String,
    pub exit_code: i32,
    pub truncated: bool,
}

/// Finds the POSIX shell. Unix uses `bash` from `PATH`. Windows needs Git Bash.
pub fn resolve_shell() -> Result<PathBuf, &'static str> {
    if cfg!(windows) {
        let candidates = [
            r"C:\Program Files\Git\bin\bash.exe",
            r"C:\Program Files (x86)\Git\bin\bash.exe",
        ];
        candidates
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
            .ok_or(GIT_BASH_NEEDED)
    } else {
        Ok(PathBuf::from("bash"))
    }
}

fn pump<R: Read + Send + 'static>(mut reader: R, tail: Arc<Mutex<Tail>>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0_u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if let Ok(mut tail) = tail.lock() {
                        tail.push(&chunk[..read]);
                    }
                }
            }
        }
    })
}

/// Runs `spec` with `shell`. `cancel` set to true stops the run with [`EXIT_CANCELLED`].
pub fn run(shell: &Path, spec: ExecSpec<'_>, cancel: &AtomicBool) -> io::Result<ExecOutcome> {
    let mut command = Command::new(shell);
    command
        .arg(if spec.login { "-lc" } else { "-c" })
        .arg(spec.command)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = spec.cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn()?;

    if let (Some(input), Some(mut pipe)) = (spec.stdin, child.stdin.take()) {
        let input = input.to_owned();
        // Written from its own thread so a script that never reads stdin cannot block the wait.
        thread::spawn(move || {
            let _ = pipe.write_all(input.as_bytes());
        });
    }

    let tail = Arc::new(Mutex::new(Tail::default()));
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(pump(stdout, Arc::clone(&tail)));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(pump(stderr, Arc::clone(&tail)));
    }

    let started = Instant::now();
    let exit_code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code().unwrap_or(1);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break EXIT_CANCELLED;
        }
        if started.elapsed() >= spec.timeout {
            let _ = child.kill();
            let _ = child.wait();
            break EXIT_TIMEOUT;
        }
        thread::sleep(Duration::from_millis(20));
    };

    // Give the readers a moment; a detached grandchild may still hold a pipe, and then we keep
    // what was read so far rather than hang.
    let grace_ends = Instant::now() + READER_GRACE;
    for reader in &readers {
        while !reader.is_finished() && Instant::now() < grace_ends {
            thread::sleep(Duration::from_millis(10));
        }
    }

    let tail = tail
        .lock()
        .map_err(|_| io::Error::other("output buffer poisoned"))?;
    Ok(ExecOutcome {
        output: tail.text(),
        exit_code,
        truncated: tail.truncated(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn spec(command: &str) -> ExecSpec<'_> {
        ExecSpec {
            command,
            login: false,
            stdin: None,
            cwd: None,
            timeout: Duration::from_secs(30),
        }
    }

    fn shell() -> PathBuf {
        resolve_shell().expect("bash on the test host")
    }

    #[test]
    fn the_tail_keeps_the_newest_bytes_and_marks_the_cut() {
        let mut tail = Tail::default();
        tail.push(&vec![b'a'; TAIL_CAP]);
        assert!(!tail.truncated());
        tail.push(b"END");
        assert!(tail.truncated());
        assert_eq!(tail.len(), TAIL_CAP);
        assert!(tail.text().ends_with("END"));
    }

    #[test]
    fn output_and_exit_code_come_back() {
        let cancel = AtomicBool::new(false);
        let out = run(&shell(), spec("echo hi; echo oops >&2; exit 3"), &cancel).unwrap();
        assert_eq!(out.exit_code, 3);
        assert!(out.output.contains("hi"));
        assert!(out.output.contains("oops"));
        assert!(!out.truncated);
    }

    #[test]
    fn stdin_and_cwd_reach_the_script() {
        let cancel = AtomicBool::new(false);
        let with_stdin = ExecSpec {
            stdin: Some("from stdin\n"),
            ..spec("cat")
        };
        let out = run(&shell(), with_stdin, &cancel).unwrap();
        assert_eq!(out.output, "from stdin\n");

        let in_root = ExecSpec {
            cwd: Some("/"),
            ..spec("pwd")
        };
        assert_eq!(run(&shell(), in_root, &cancel).unwrap().output.trim(), "/");
    }

    #[test]
    fn a_run_past_its_timeout_exits_124() {
        let cancel = AtomicBool::new(false);
        let short = ExecSpec {
            timeout: Duration::from_millis(300),
            ..spec("sleep 10")
        };
        let started = Instant::now();
        let out = run(&shell(), short, &cancel).unwrap();
        assert_eq!(out.exit_code, EXIT_TIMEOUT);
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn a_cancelled_run_exits_130() {
        let cancel = Arc::new(AtomicBool::new(false));
        let setter = Arc::clone(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            setter.store(true, Ordering::Relaxed);
        });
        let out = run(&shell(), spec("sleep 10"), &cancel).unwrap();
        assert_eq!(out.exit_code, EXIT_CANCELLED);
    }

    #[test]
    fn a_large_output_is_capped_and_marked_truncated() {
        let cancel = AtomicBool::new(false);
        let out = run(
            &shell(),
            spec("head -c 1600000 /dev/zero | tr '\\0' a"),
            &cancel,
        )
        .unwrap();
        assert!(out.truncated);
        assert_eq!(out.output.len(), TAIL_CAP);
        assert_eq!(out.exit_code, 0);
    }
}
