use std::{
    env,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use crate::{
    child_process::{background_command, output_with_timeout},
    models::QuotaWindow,
};

use super::mapper::parse_cli_usage;

const USAGE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq)]
pub(super) enum CliUsage {
    Measured(Vec<QuotaWindow>),
    TimedOut,
    Unavailable,
}

pub(super) fn read_quotas() -> CliUsage {
    let home = crate::providers::home_directory();
    let path = env::var_os("PATH").unwrap_or_default();
    let Some(program) = find_program(&home, &path) else {
        return CliUsage::Unavailable;
    };
    let mut command = background_command(&program);
    command.args(["usage", "--json"]);
    if home.is_absolute() {
        command.current_dir(home);
    }

    run_usage(&mut command, USAGE_TIMEOUT)
}

fn run_usage(command: &mut Command, timeout: Duration) -> CliUsage {
    let output = match output_with_timeout(command, timeout) {
        Ok(output) if output.status.success() => output,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            crate::app_warn!(
                "plugin:antigravity",
                "CLI usage request timed out after {}ms",
                timeout.as_millis()
            );
            return CliUsage::TimedOut;
        }
        _ => return CliUsage::Unavailable,
    };
    serde_json::from_slice(&output.stdout)
        .ok()
        .and_then(|value| parse_cli_usage(&value))
        .map_or(CliUsage::Unavailable, CliUsage::Measured)
}

fn find_program(home: &Path, path: &OsStr) -> Option<PathBuf> {
    let program = if cfg!(windows) { "agy.exe" } else { "agy" };
    let mut directories: Vec<_> = env::split_paths(path).collect();

    #[cfg(windows)]
    directories.push(
        env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local"))
            .join("agy/bin"),
    );
    #[cfg(not(windows))]
    directories.push(home.join(".local/bin"));
    #[cfg(target_os = "macos")]
    directories.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);

    directories
        .into_iter()
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(program))
        .find(|path| is_executable_file(path))
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: path is a live, NUL-terminated C string.
        unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{find_program, run_usage, CliUsage, USAGE_TIMEOUT};
    use crate::child_process::background_command;
    use std::{env, fs, os::unix::fs::PermissionsExt, time::Duration};

    #[test]
    fn successful_cli_preserves_both_gemini_resets_even_with_an_unused_session() {
        let response = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"buckets":[
                {"id":"gemini-weekly","remaining_fraction":0.61,"reset_time":"2026-12-17T16:11:34Z"},
                {"id":"gemini-5h","remaining_fraction":1,"reset_time":"2026-12-16T20:17:50Z"}
            ]}
        ]}}}"#;
        let mut command = background_command("printf");
        command.args(["%s", response]);
        let CliUsage::Measured(quotas) = run_usage(&mut command, USAGE_TIMEOUT) else {
            panic!("expected a successful CLI measurement");
        };
        let [session, weekly] = quotas.as_slice() else {
            panic!("expected both Gemini windows");
        };
        assert_eq!(session.id, "geminiPro");
        assert_eq!(session.used_percent, 0.0);
        assert_eq!(
            session.resets_at.unwrap().to_rfc3339(),
            "2026-12-16T20:17:50+00:00"
        );
        assert_eq!(weekly.id, "geminiWeekly");
        assert_eq!(weekly.used_percent, 39.0);
        assert_eq!(
            weekly.resets_at.unwrap().to_rfc3339(),
            "2026-12-17T16:11:34+00:00"
        );
    }

    #[test]
    fn only_a_missed_deadline_is_reported_as_a_timeout() {
        assert_eq!(
            run_usage(
                background_command("sleep").arg("5"),
                Duration::from_millis(100)
            ),
            CliUsage::TimedOut
        );
        for script in ["exit 1", "printf 'not json'", "printf '{}'"] {
            assert_eq!(
                run_usage(
                    background_command("/bin/sh").args(["-c", script]),
                    Duration::from_secs(10)
                ),
                CliUsage::Unavailable,
                "{script}"
            );
        }
        assert_eq!(
            run_usage(
                &mut background_command("/nonexistent/agy"),
                Duration::from_secs(10)
            ),
            CliUsage::Unavailable
        );
    }

    #[test]
    fn non_executable_path_entry_does_not_hide_an_installed_cli() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        for (bin, mode) in [(&first, 0o600), (&second, 0o700)] {
            fs::create_dir(bin).unwrap();
            let program = bin.join("agy");
            fs::write(&program, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(mode)).unwrap();
        }
        let path = env::join_paths([first, second.clone()]).unwrap();
        assert_eq!(
            find_program(directory.path(), &path),
            Some(second.join("agy"))
        );
    }
}
