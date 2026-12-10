use std::{env, process::Command, time::Duration};

use security_framework::{
    item::{ItemClass, ItemSearchOptions, SearchResult},
    os::macos::keychain::{CreateOptions, SecKeychain},
};

use crate::child_process::output_with_timeout;

#[test]
fn cloud_helper_requires_the_signed_app_as_parent() {
    const CHECK: &str = "USAGEDECK_TEST_HELPER_PARENT";
    if let Ok(expected) = env::var(CHECK) {
        assert_eq!(super::parent_is_usagedeck(), expected == "app");
        return;
    }
    let executable = env::current_exe().unwrap();
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    for expected in ["app", "shell"] {
        let mut command = if expected == "app" {
            Command::new(&executable)
        } else {
            let mut shell = Command::new("/bin/sh");
            // Keep the shell as parent instead of letting it exec its last command.
            shell
                .args(["-c", r#""$@"; exit $?"#, "test"])
                .arg(&executable);
            shell
        };
        command
            .args(["--exact", test, "--nocapture"])
            .env(CHECK, expected);
        let output = output_with_timeout(&mut command, Duration::from_secs(15)).unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}

#[test]
fn authorized_and_locked_legacy_keychain_reads_do_not_prompt() {
    const CHILD: &str = "USAGEDECK_TEST_QUIET_KEYCHAIN_CHILD";
    if env::var_os(CHILD).is_none() {
        // The Keychain UI switch is process-wide. Exercise it outside the other tests.
        let thread = std::thread::current();
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .args(["--exact", thread.name().unwrap(), "--nocapture"])
            .env(CHILD, "1");
        let output = output_with_timeout(&mut command, Duration::from_secs(15)).unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    super::without_keychain_dialogs(|| {
        // Fail before touching a locked item if the wrapper ever leaves interaction enabled.
        assert!(!SecKeychain::user_interaction_allowed().unwrap());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.keychain");
        let keychain = CreateOptions::new()
            .password("fixture-password")
            .prompt_user(false)
            .create(&path)
            .unwrap();
        let service = "usagedeck.quiet-read.test";
        let account = "fixture";
        keychain
            .add_generic_password(service, account, b"sample")
            .unwrap();

        let mut query = ItemSearchOptions::new();
        query
            .class(ItemClass::generic_password())
            .keychains(std::slice::from_ref(&keychain))
            .service(service)
            .account(account)
            .load_data(true);
        let rows = query.search().unwrap();
        assert!(matches!(rows.as_slice(), [SearchResult::Data(data)] if data == b"sample"));
        let keychain_command = |operation: &str| {
            assert!(Command::new("/usr/bin/security")
                .arg(operation)
                .arg(&path)
                .status()
                .unwrap()
                .success());
        };
        keychain_command("lock-keychain");
        let denied = query.search().unwrap_err();
        keychain_command("delete-keychain");
        // Both errSecAuthFailed and errSecInteractionNotAllowed indicate a silent denial.
        assert!(matches!(denied.code(), -25_293 | -25_308));
        Ok(())
    })
    .unwrap();
}
