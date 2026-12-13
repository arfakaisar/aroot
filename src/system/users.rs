//! System Settings › Users & Groups (read only): this PC's local accounts (`NetUserEnum`), which
//! are administrators (members of the group with SID S-1-5-32-544, whatever its local name),
//! and who is signed in. Changes open Windows' own pages.

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::NetworkManagement::NetManagement::*;
use windows::Win32::Security::*;

use crate::util::from_wide;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct User {
    /// The account name ("arfa").
    pub name: String,
    /// The full name, when the account has one.
    pub full: String,
    pub admin: bool,
    /// The signed-in user.
    pub me: bool,
}

impl User {
    pub fn shown(&self) -> &str {
        if self.full.is_empty() {
            &self.name
        } else {
            &self.full
        }
    }
}

/// Enabled local accounts, the signed-in one first.
pub fn list() -> Vec<User> {
    let me = std::env::var("USERNAME").unwrap_or_default();
    let admins = admin_names();
    let mut out = Vec::new();
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let (mut read, mut total) = (0u32, 0u32);
        let r = NetUserEnum(PCWSTR::null(), 20, FILTER_NORMAL_ACCOUNT, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, None);
        if (r == 0 || r == 234) && !buf.is_null() {
            let items = std::slice::from_raw_parts(buf as *const USER_INFO_20, read as usize);
            for u in items {
                if u.usri20_flags.0 & UF_ACCOUNTDISABLE.0 != 0 {
                    continue;
                }
                let name = pw(u.usri20_name);
                let admin = admins.iter().any(|a| a.eq_ignore_ascii_case(&name));
                out.push(User { me: name.eq_ignore_ascii_case(&me), full: pw(u.usri20_full_name), admin, name });
            }
        }
        if !buf.is_null() {
            NetApiBufferFree(Some(buf as *const _));
        }
    }
    if !out.iter().any(|u| u.me) && !me.is_empty() {
        // A Microsoft or domain account that is not in the local list.
        out.push(User { name: me.clone(), full: String::new(), admin: admins.iter().any(|a| a.eq_ignore_ascii_case(&me)), me: true });
    }
    out.sort_by_key(|u| (!u.me, u.shown().to_lowercase()));
    out
}

fn pw(p: PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string().unwrap_or_default() }
    }
}

/// Account names (without the PC name) in the local Administrators group.
fn admin_names() -> Vec<String> {
    let mut out = Vec::new();
    let Some(group) = admins_group() else { return out };
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let (mut read, mut total) = (0u32, 0u32);
        let g = crate::util::wide(&group);
        let r = NetLocalGroupGetMembers(PCWSTR::null(), PCWSTR(g.as_ptr()), 2, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, None);
        if r == 0 && !buf.is_null() {
            for m in std::slice::from_raw_parts(buf as *const LOCALGROUP_MEMBERS_INFO_2, read as usize) {
                let full = pw(m.lgrmi2_domainandname);
                out.push(full.rsplit('\\').next().unwrap_or("").to_string());
            }
        }
        if !buf.is_null() {
            NetApiBufferFree(Some(buf as *const _));
        }
    }
    out
}

/// The local name of BUILTIN\Administrators (S-1-5-32-544).
fn admins_group() -> Option<String> {
    unsafe {
        let mut sid = [0u8; 68];
        let mut n = sid.len() as u32;
        CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(PSID(sid.as_mut_ptr() as *mut _)), &mut n).ok()?;
        let mut name = [0u16; 256];
        let mut dom = [0u16; 256];
        let (mut nl, mut dl) = (name.len() as u32, dom.len() as u32);
        let mut use_ = SID_NAME_USE::default();
        LookupAccountSidW(PCWSTR::null(), PSID(sid.as_mut_ptr() as *mut _), Some(PWSTR(name.as_mut_ptr())), &mut nl, Some(PWSTR(dom.as_mut_ptr())), &mut dl, &mut use_).ok()?;
        Some(from_wide(&name)).filter(|s| !s.is_empty())
    }
}
