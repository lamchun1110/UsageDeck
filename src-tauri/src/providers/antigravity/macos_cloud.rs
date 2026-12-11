use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    path::Path,
    ptr,
    time::Duration,
};

use core_foundation::base::{CFTypeRef, TCFType};
use security_framework::os::macos::{
    code_signing::{Flags, GuestAttributes, SecCode, SecRequirement},
    keychain::SecKeychain,
};

use super::{AntigravityError, AntigravityProvider, ProviderSnapshot};
use crate::child_process::{background_command, output_with_timeout};

const HELPER_ARGUMENT: &str = "--antigravity-cloud-usage";
type CloudResult = Result<ProviderSnapshot, AntigravityError>;

pub(super) fn refresh(cache_path: &Path) -> CloudResult {
    let executable = env::current_exe().map_err(|_| AntigravityError::Unavailable)?;
    let mut command = background_command(&executable);
    command.arg(HELPER_ARGUMENT).arg(cache_path);
    let output = output_with_timeout(&mut command, Duration::from_secs(90))
        .map_err(|_| AntigravityError::Unavailable)?;
    if !output.status.success() {
        return Err(AntigravityError::Unavailable);
    }
    serde_json::from_slice(&output.stdout).map_err(|_| AntigravityError::Unavailable)?
}

/// The legacy login Keychain's UI switch affects the whole process. Run the cloud
/// fallback in a fresh copy of UsageDeck so other providers retain their own policy.
/// Only return the quota snapshot or a typed error across the process boundary.
pub(crate) fn handle_helper_request() -> Option<i32> {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(HELPER_ARGUMENT)) {
        return None;
    }
    // Only the app itself can supply its configured cache location and request
    // the read. Recognize and terminate external invocations before touching it.
    let Some(cache_path) = args.next().filter(|path| Path::new(path).is_absolute()) else {
        return Some(1);
    };
    if args.next().is_some() || !parent_is_usagedeck() {
        return Some(1);
    }
    let result =
        without_keychain_dialogs(|| AntigravityProvider::new(cache_path.into())?.refresh_cloud());
    let mut stdout = io::stdout().lock();
    Some(i32::from(
        serde_json::to_writer(&mut stdout, &result).is_err() || stdout.flush().is_err(),
    ))
}

fn without_keychain_dialogs<T>(
    read: impl FnOnce() -> Result<T, AntigravityError>,
) -> Result<T, AntigravityError> {
    let _guard = SecKeychain::disable_user_interaction()
        .map_err(|_| AntigravityError::CredentialStoreUnreadable)?;
    read()
}

fn parent_is_usagedeck() -> bool {
    // A caller-supplied path or process name is not proof of the caller's identity.
    // Validate the running parent against this app's own code-signing requirement.
    unsafe extern "C" {
        fn SecCodeCopyDesignatedRequirement(
            code: CFTypeRef,
            flags: u32,
            requirement: *mut <SecRequirement as TCFType>::Ref,
        ) -> i32;
    }
    let Ok(this_app) = SecCode::for_self(Flags::NONE) else {
        return false;
    };
    let mut requirement = ptr::null_mut();
    // SAFETY: the Security framework accepts a live SecCode here and returns
    // an owned SecRequirement on success (the Create Rule).
    let status =
        unsafe { SecCodeCopyDesignatedRequirement(this_app.as_CFTypeRef(), 0, &mut requirement) };
    if status != 0 || requirement.is_null() {
        return false;
    }
    let requirement = unsafe { SecRequirement::wrap_under_create_rule(requirement) };
    // SAFETY: getppid takes no arguments and has no preconditions.
    let parent_pid = unsafe { libc::getppid() };
    let mut attributes = GuestAttributes::new();
    attributes.set_pid(parent_pid);
    SecCode::copy_guest_with_attribues(None, &attributes, Flags::NONE)
        .and_then(|parent| parent.check_validity(Flags::NONE, &requirement))
        .is_ok()
        && unsafe { libc::getppid() } == parent_pid
}

#[cfg(test)]
mod tests;
