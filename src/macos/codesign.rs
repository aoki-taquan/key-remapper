//! 接続してきた相手 (unix socket の peer) が、自分と同じ署名のプログラムかを確かめる。
//!
//! uid だけを見ると、同じユーザーで動く任意のプロセス (マルウェアなど) が agent になりすまして
//! キー入力を受け取れてしまう。そこで peer の audit token からコードを特定し、自分自身の
//! designated requirement (署名の識別子 + 証明書。アドホック署名なら cdhash) を満たすかを見る。

use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;

use core_foundation::base::TCFType;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_foundation_sys::base::{CFRelease, CFTypeRef};
use core_foundation_sys::dictionary::CFDictionaryRef;
use core_foundation_sys::string::CFStringRef;

type SecCodeRef = *mut std::ffi::c_void;
type SecRequirementRef = *mut std::ffi::c_void;
type OSStatus = i32;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: CFStringRef;
    static kSecCodeInfoFlags: CFStringRef;
    fn SecCodeCopySigningInformation(code: SecCodeRef, flags: u32, info: *mut CFDictionaryRef) -> OSStatus;
    fn SecCodeCopySelf(flags: u32, code: *mut SecCodeRef) -> OSStatus;
    fn SecCodeCopyDesignatedRequirement(code: SecCodeRef, flags: u32, req: *mut SecRequirementRef) -> OSStatus;
    fn SecCodeCopyGuestWithAttributes(
        host: SecCodeRef,
        attrs: CFDictionaryRef,
        flags: u32,
        guest: *mut SecCodeRef,
    ) -> OSStatus;
    fn SecCodeCheckValidity(code: SecCodeRef, flags: u32, req: SecRequirementRef) -> OSStatus;
}

const SOL_LOCAL: libc::c_int = 0;
const K_SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;
/// kSecCodeSignatureRuntime: hardened runtime (DYLD_* 環境変数やライブラリの差し替えを拒否する)
const SIGNATURE_RUNTIME: u32 = 0x10000;

/// 署名に hardened runtime が付いているか
unsafe fn has_runtime(code: SecCodeRef) -> bool {
    unsafe {
        let mut info: CFDictionaryRef = std::ptr::null();
        if SecCodeCopySigningInformation(code, K_SEC_CS_SIGNING_INFORMATION, &mut info) != 0 || info.is_null() {
            return false;
        }
        let dict: CFDictionary<CFString, core_foundation::base::CFType> = CFDictionary::wrap_under_create_rule(info);
        dict.find(CFString::wrap_under_get_rule(kSecCodeInfoFlags))
            .and_then(|v| v.downcast::<core_foundation::number::CFNumber>())
            .and_then(|n| n.to_i64())
            .is_some_and(|f| f as u32 & SIGNATURE_RUNTIME != 0)
    }
}

/// 自分自身が hardened runtime 付きで署名されているか (されていないと peer の確認が意味をなさない)
pub fn self_has_runtime() -> bool {
    unsafe {
        let mut me: SecCodeRef = std::ptr::null_mut();
        if SecCodeCopySelf(0, &mut me) != 0 || me.is_null() {
            return false;
        }
        let r = has_runtime(me);
        CFRelease(me as CFTypeRef);
        r
    }
}
const LOCAL_PEERTOKEN: libc::c_int = 0x006;

/// 自分の designated requirement (プロセスの間ずっと使うので解放しない)
fn own_requirement() -> Option<usize> {
    static REQ: OnceLock<Option<usize>> = OnceLock::new();
    *REQ.get_or_init(|| unsafe {
        let mut me: SecCodeRef = std::ptr::null_mut();
        if SecCodeCopySelf(0, &mut me) != 0 || me.is_null() {
            return None;
        }
        let mut req: SecRequirementRef = std::ptr::null_mut();
        let st = SecCodeCopyDesignatedRequirement(me, 0, &mut req);
        CFRelease(me as CFTypeRef);
        (st == 0 && !req.is_null()).then_some(req as usize)
    })
}

/// peer が自分と同じ署名のプログラムで、hardened runtime 付きなら true。
/// hardened runtime が無いと、同じバイナリに DYLD_INSERT_LIBRARIES で別のコードを読み込ませても
/// 署名の要件を満たしてしまうため、それも要求する
pub fn peer_is_same_program(s: &UnixStream) -> bool {
    let Some(req) = own_requirement() else { return false };
    let mut token = [0u8; 32];
    let mut len = token.len() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            SOL_LOCAL,
            LOCAL_PEERTOKEN,
            token.as_mut_ptr() as *mut _,
            &mut len,
        )
    };
    if r != 0 || len as usize != token.len() {
        return false;
    }
    unsafe {
        let key = CFString::wrap_under_get_rule(kSecGuestAttributeAudit);
        let data = CFData::from_buffer(&token);
        let attrs = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), data.as_CFType())]);
        let mut guest: SecCodeRef = std::ptr::null_mut();
        if SecCodeCopyGuestWithAttributes(std::ptr::null_mut(), attrs.as_concrete_TypeRef(), 0, &mut guest) != 0
            || guest.is_null()
        {
            return false;
        }
        let ok = SecCodeCheckValidity(guest, 0, req as SecRequirementRef) == 0 && has_runtime(guest);
        CFRelease(guest as CFTypeRef);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同じプロセス同士の socketpair なら自分自身と一致する
    #[test]
    fn self_peer_matches() {
        let (a, _b) = UnixStream::pair().unwrap();
        // テストバイナリは署名の状態がまちまちなので、要件が取れた場合だけ確かめる
        if own_requirement().is_some() {
            // テストバイナリは hardened runtime 無しなので、自分の状態と一致することを確かめる
            assert_eq!(peer_is_same_program(&a), self_has_runtime());
        }
    }

    /// 別のプログラム (nc) からの接続は一致しない
    #[test]
    fn other_program_does_not_match() {
        let dir = std::env::temp_dir().join(format!("krm-sign-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let mut child = std::process::Command::new("/usr/bin/nc")
            .arg("-U")
            .arg(&path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (s, _) = l.accept().unwrap();
        assert!(!peer_is_same_program(&s));
        let _ = child.kill();
        let _ = child.wait();
        std::fs::remove_dir_all(&dir).ok();
    }
}
