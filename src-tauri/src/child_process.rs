use std::{
    ffi::OsStr,
    io::{self, Read},
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::fd::AsRawFd as PipeHandle;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle as PipeHandle;

/// Creates a child process intended for background discovery work.
///
/// A GUI-subsystem application does not own a console on Windows. Starting a
/// console-subsystem executable from it without `CREATE_NO_WINDOW` briefly
/// creates a visible console window, so every background child process must go
/// through this helper.
pub fn background_command(program: &(impl AsRef<OsStr> + ?Sized)) -> Command {
    let mut command = Command::new(program);
    hide_console_window(&mut command);
    command
}

/// Captures a background command while enforcing a real child-process deadline.
pub fn output_with_timeout(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    run_with_timeout(command, timeout)
}

/// Runs a background command with a deadline while discarding both output streams.
/// Use this for commands whose output is neither consumed nor safe to retain.
pub fn status_with_timeout(command: &mut Command, timeout: Duration) -> io::Result<ExitStatus> {
    command.stdout(Stdio::null()).stderr(Stdio::null());
    Ok(run_with_timeout(command, timeout)?.status)
}

fn run_with_timeout(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "child timeout is too large"))?;
    let mut child = command.stdin(Stdio::null()).spawn()?;
    let result = collect_output(&mut child, deadline);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn collect_output(child: &mut Child, deadline: Instant) -> io::Result<Output> {
    #[cfg(unix)]
    {
        if let Some(pipe) = &child.stdout {
            set_nonblocking(pipe)?;
        }
        if let Some(pipe) = &child.stderr {
            set_nonblocking(pipe)?;
        }
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut poll_interval = Duration::from_millis(10);
    loop {
        // Only read ready pipes. A launcher may exit leaving a background
        // helper holding either write end open beyond the original deadline.
        let read_stdout = read_ready(&mut child.stdout, &mut stdout)?;
        let read_stderr = read_ready(&mut child.stderr, &mut stderr)?;
        if child.stdout.is_none() && child.stderr.is_none() {
            if let Some(status) = child.try_wait()? {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "background command timed out",
            ));
        }
        if read_stdout || read_stderr {
            poll_interval = Duration::from_millis(10);
        } else {
            thread::sleep(remaining.min(poll_interval));
            poll_interval = (poll_interval * 2).min(Duration::from_millis(100));
        }
    }
}

fn read_ready(
    reader: &mut Option<impl Read + PipeHandle>,
    output: &mut Vec<u8>,
) -> io::Result<bool> {
    let Some(pipe) = reader.as_mut() else {
        return Ok(false);
    };
    #[cfg(windows)]
    if !pipe_ready(pipe)? {
        return Ok(false);
    }
    let mut chunk = [0; 16 * 1024];
    match pipe.read(&mut chunk) {
        Ok(0) => *reader = None,
        Ok(size) => output.extend_from_slice(&chunk[..size]),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => *reader = None,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
            ) =>
        {
            return Ok(false)
        }
        Err(error) => return Err(error),
    }
    Ok(true)
}

#[cfg(unix)]
fn set_nonblocking(pipe: &impl PipeHandle) -> io::Result<()> {
    let enabled: libc::c_int = 1;
    // SAFETY: this is our pipe's read end and FIONBIO takes a pointer to an int.
    if unsafe { libc::ioctl(pipe.as_raw_fd(), libc::FIONBIO, &enabled) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn pipe_ready(pipe: &impl PipeHandle) -> io::Result<bool> {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    let mut available = 0;
    // SAFETY: the pipe handle is borrowed, and available is a writable DWORD.
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    };
    if ok != 0 {
        return Ok(available > 0);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::BrokenPipe {
        Ok(true) // ChildStdout/ChildStderr translate a closed write end to EOF.
    } else {
        Err(error)
    }
}

#[cfg(target_os = "windows")]
fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
fn hide_console_window(_command: &mut Command) {}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::time::{Duration, Instant};

    use super::{background_command, output_with_timeout};

    #[test]
    fn background_console_process_has_no_console_window() {
        let script = r#"Add-Type -Name NativeMethods -Namespace UsageDeck -MemberDefinition '[System.Runtime.InteropServices.DllImport("kernel32.dll")] public static extern System.IntPtr GetConsoleWindow();'; [UsageDeck.NativeMethods]::GetConsoleWindow().ToInt64()"#;
        let output = output_with_timeout(
            background_command("powershell").args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ]),
            Duration::from_secs(30),
        )
        .expect("PowerShell should be available on supported Windows installations");

        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
    }

    #[test]
    fn background_command_deadline_terminates_a_slow_process() {
        let started = Instant::now();
        let error = output_with_timeout(
            background_command("powershell").args([
                "-NoLogo",
                "-NoProfile",
                "-Command",
                "Start-Sleep -Seconds 5",
            ]),
            Duration::from_millis(100),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::time::{Duration, Instant};

    use super::{background_command, output_with_timeout, status_with_timeout};

    #[test]
    fn inherited_pipes_still_obey_the_command_deadline() {
        let started = Instant::now();
        let error = output_with_timeout(
            background_command("/bin/sh").args(["-c", "sleep 3 & exit 0"]),
            Duration::from_millis(150),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn captures_both_streams_and_the_exit_status() {
        let output = output_with_timeout(
            background_command("/bin/sh").args(["-c", "printf stdout; printf stderr >&2; exit 7"]),
            Duration::from_secs(3),
        )
        .unwrap();

        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"stdout");
        assert_eq!(output.stderr, b"stderr");
    }

    #[test]
    fn background_command_deadline_terminates_a_slow_process() {
        let started = Instant::now();
        let error = output_with_timeout(
            background_command("sleep").arg("5"),
            Duration::from_millis(100),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn discarded_output_command_keeps_the_same_deadline() {
        let started = Instant::now();
        let error = status_with_timeout(
            background_command("sleep").arg("5"),
            Duration::from_millis(100),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
