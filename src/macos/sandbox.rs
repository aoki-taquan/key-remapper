//! "No network access" as something macOS enforces, not only something the code promises.
//!
//! The daemon reads every key. If a dependency were ever compromised, the first thing it would want is to
//! send them somewhere. After `deny_network`, this process and its children cannot open an internet socket
//! or ask for a name to be resolved; Unix sockets (the CLI, the agent, the helper, Karabiner's driver) keep
//! working. It cannot be undone for the life of the process.
//!
//! This is a fence against exfiltration over the network, not a full sandbox: files and other processes
//! are as reachable as before.

use std::ffi::{CStr, CString, c_char, c_int};
use std::sync::atomic::{AtomicBool, Ordering};

unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, errorbuf: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(errorbuf: *mut c_char);
}

/// Everything stays allowed except the network. The last two lines close name resolution, which goes
/// through mDNSResponder and would otherwise carry data out in the names asked for
pub const PROFILE: &str = r#"(version 1)
(allow default)
(deny network*)
(allow network* (local unix-socket))
(allow network* (remote unix-socket))
(deny network-outbound (literal "/private/var/run/mDNSResponder"))
(deny mach-lookup (global-name "com.apple.dnssd.service"))
"#;

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether `deny_network` has succeeded in this process (for `status` / `doctor`)
pub fn network_denied() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

pub fn deny_network() -> Result<(), String> {
    let profile = CString::new(PROFILE).expect("no NUL in the profile");
    let mut err: *mut c_char = std::ptr::null_mut();
    let r = unsafe { sandbox_init(profile.as_ptr(), 0, &mut err) };
    if r == 0 {
        ACTIVE.store(true, Ordering::SeqCst);
        return Ok(());
    }
    let msg = if err.is_null() {
        "sandbox_init failed".to_string()
    } else {
        let m = unsafe { CStr::from_ptr(err) }.to_string_lossy().into_owned();
        unsafe { sandbox_free_error(err) };
        m
    };
    Err(msg)
}

#[cfg(test)]
mod tests {
    /// The helper carries its own copy of the profile (it is a separate Swift program): keep them the same
    #[test]
    fn helper_uses_the_same_profile() {
        let swift = include_str!("../../corehid/main.swift");
        assert!(
            swift.contains(super::PROFILE),
            "corehid/main.swift has a different sandbox profile"
        );
    }
}
