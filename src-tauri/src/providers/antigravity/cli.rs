use std::{
    env,
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    child_process::{background_command, output_with_timeout},
    models::QuotaWindow,
};

use super::mapper::parse_cli_usage;

const USAGE_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) fn read_quotas() -> Option<Vec<QuotaWindow>> {
    let home = crate::providers::home_directory();
    let path = env::var_os("PATH").unwrap_or_default();
    let mut command = background_command(&find_program(&home, &path)?);
    command.args(["usage", "--json"]);
    if home.is_absolute() {
        command.current_dir(home);
    }

    let output = output_with_timeout(&mut command, USAGE_TIMEOUT).ok()?;
    if !output.status.success() {
        return None;
    }
    let value = serde_json::from_slice(&output.stdout).ok()?;
    parse_cli_usage(&value)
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
    use super::find_program;
    use std::{env, fs, os::unix::fs::PermissionsExt};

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
