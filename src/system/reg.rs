//! Registry values: one reader, one writer. A read tells "the value is not there"
//! (`Ok(Data::None)`) from "it could not be read" (`Err`): nothing may be backed up from an
//! error, because restoring that backup would delete the user's value.

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;

use crate::util::{from_wide, wide};

/// A registry value's data. `None` = the value does not exist (written: it is deleted).
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    None,
    Dword(u32),
    Sz(String),
    ExpandSz(String),
    Binary(Vec<u8>),
    /// Any other type (`REG_MULTI_SZ`, `REG_QWORD`, ...): its type number and bytes, written
    /// back as that type.
    Raw(u32, Vec<u8>),
}

/// One value (`name` "" = the key's default value). `key` is under `HKEY_CURRENT_USER` unless
/// the functions that take it say otherwise.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub name: String,
    pub data: Data,
}

// ---------------------------------------------------------------- reading

/// One value under `HKEY_CURRENT_USER`, exactly as it is.
pub fn read_exact(key: &str, name: &str) -> Result<Data, WIN32_ERROR> {
    read_exact_in(HKEY_CURRENT_USER, key, name)
}

/// `read_exact`, with an error taken as missing: for looking, never for a backup.
pub fn read(key: &str, name: &str) -> Data {
    read_exact(key, name).unwrap_or(Data::None)
}

/// `read_exact` under any root.
pub fn read_exact_in(root: HKEY, key: &str, name: &str) -> Result<Data, WIN32_ERROR> {
    match get(root, key, name, RRF_RT_ANY | RRF_NOEXPAND) {
        Ok((ty, buf)) => Ok(data_of(ty, buf)),
        Err(ERROR_FILE_NOT_FOUND) => Ok(Data::None),
        Err(e) => Err(e),
    }
}

/// A value's type and bytes as `Data`.
fn data_of(ty: REG_VALUE_TYPE, buf: Vec<u8>) -> Data {
    match ty {
        REG_DWORD if buf.len() >= 4 => Data::Dword(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])),
        REG_SZ => Data::Sz(text_of(&buf)),
        REG_EXPAND_SZ => Data::ExpandSz(text_of(&buf)),
        REG_BINARY => Data::Binary(buf),
        t => Data::Raw(t.0, buf),
    }
}

/// A text value, `%variables%` filled in. None = missing, another type, or not readable.
pub fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    get(root, key, name, RRF_RT_REG_SZ).ok().map(|(_, b)| text_of(&b))
}

/// A DWORD value. None = missing, another type, or not readable.
pub fn dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (_, b) = get(root, key, name, RRF_RT_REG_DWORD).ok()?;
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

/// A QWORD value. None = missing, another type, or not readable.
pub fn qword(root: HKEY, key: &str, name: &str) -> Option<u64> {
    let (_, b) = get(root, key, name, RRF_RT_REG_QWORD).ok()?;
    Some(u64::from_le_bytes(b.get(..8)?.try_into().ok()?))
}

/// A binary value. None = missing, another type, or not readable.
pub fn binary(root: HKEY, key: &str, name: &str) -> Option<Vec<u8>> {
    get(root, key, name, RRF_RT_REG_BINARY).ok().map(|(_, b)| b)
}

/// Type and bytes, whatever their size (a value that keeps growing meanwhile is an error).
fn get(root: HKEY, key: &str, name: &str, flags: REG_ROUTINE_FLAGS) -> Result<(REG_VALUE_TYPE, Vec<u8>), WIN32_ERROR> {
    let (k, n) = (wide(key), wide(name));
    let mut ty = REG_VALUE_TYPE(0);
    let mut buf = vec![0u8; 64];
    let mut r = ERROR_MORE_DATA;
    for _ in 0..3 {
        let mut size = buf.len() as u32;
        r = unsafe { RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), flags, Some(&mut ty), Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
        match r {
            ERROR_SUCCESS => {
                buf.truncate(size as usize);
                return Ok((ty, buf));
            }
            ERROR_MORE_DATA => buf.resize(size as usize + 2, 0),
            _ => return Err(r),
        }
    }
    Err(r)
}

fn text_of(b: &[u8]) -> String {
    let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
    from_wide(&w)
}

// ---------------------------------------------------------------- writing

/// A value's type and bytes as Windows takes them (None: delete it).
fn raw_of(d: &Data) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    let text = |s: &str| -> Vec<u8> { wide(s).iter().flat_map(|c| c.to_le_bytes()).collect() };
    match d {
        Data::None => None,
        Data::Dword(v) => Some((REG_DWORD, v.to_le_bytes().to_vec())),
        Data::Sz(s) => Some((REG_SZ, text(s))),
        Data::ExpandSz(s) => Some((REG_EXPAND_SZ, text(s))),
        Data::Binary(b) => Some((REG_BINARY, b.clone())),
        Data::Raw(t, b) => Some((REG_VALUE_TYPE(*t), b.clone())),
    }
}

/// Write (or, for `Data::None`, delete) one value under `HKEY_CURRENT_USER`.
pub fn write(e: &Entry) -> bool {
    write_in(HKEY_CURRENT_USER, &e.key, &e.name, &e.data)
}

/// Write or delete one value under any root. A value already gone counts as deleted.
pub fn write_in(root: HKEY, key: &str, name: &str, data: &Data) -> bool {
    let (k, n) = (wide(key), wide(name));
    unsafe {
        match raw_of(data) {
            None => {
                let r = RegDeleteKeyValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()));
                r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND
            }
            Some((ty, bytes)) => RegSetKeyValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), ty.0, Some(bytes.as_ptr() as *const _), bytes.len() as u32) == ERROR_SUCCESS,
        }
    }
}

// ---------------------------------------------------------------- keys

fn open(root: HKEY, key: &str) -> Option<HKEY> {
    let k = wide(key);
    let mut h = HKEY::default();
    let r = unsafe { RegOpenKeyExW(root, PCWSTR(k.as_ptr()), None, KEY_READ, &mut h) };
    (r == ERROR_SUCCESS).then_some(h)
}

pub fn key_exists(root: HKEY, key: &str) -> bool {
    let h = open(root, key);
    if let Some(h) = h {
        unsafe {
            let _ = RegCloseKey(h);
        }
    }
    h.is_some()
}

/// The names of `key`'s subkeys (none when it is missing).
pub fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(h) = open(root, key) else { return out };
    unsafe {
        loop {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            if RegEnumKeyExW(h, out.len() as u32, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        let _ = RegCloseKey(h);
    }
    out
}

/// Every value of `key` with its name (none when it is missing). One of a megabyte or more is
/// left out.
pub fn values(root: HKEY, key: &str) -> Vec<(String, Data)> {
    let mut out = Vec::new();
    let Some(h) = open(root, key) else { return out };
    // Grown when a value is bigger (long command lines): never stop at ERROR_MORE_DATA.
    let mut name = vec![0u16; 256];
    let mut data = vec![0u8; 2048];
    let mut i = 0;
    loop {
        let (mut nlen, mut dlen, mut ty) = (name.len() as u32, data.len() as u32, 0u32);
        match unsafe { RegEnumValueW(h, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut nlen, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut dlen)) } {
            ERROR_SUCCESS => {
                out.push((String::from_utf16_lossy(&name[..nlen as usize]), data_of(REG_VALUE_TYPE(ty), data[..dlen as usize].to_vec())));
                i += 1;
            }
            ERROR_MORE_DATA if data.len() >= 1 << 20 => i += 1,
            ERROR_MORE_DATA => {
                // Value names are at most 16383 characters.
                name.resize(16384, 0);
                data.resize((dlen as usize).max(data.len() * 2).min(1 << 20), 0);
            }
            _ => break,
        }
    }
    unsafe {
        let _ = RegCloseKey(h);
    }
    out
}

/// Delete `key` when it has no values and no subkeys left (a key Aroot created).
pub fn remove_if_empty(root: HKEY, key: &str) {
    let Some(h) = open(root, key) else { return };
    let (mut subkeys, mut values) = (0u32, 0u32);
    let r = unsafe { RegQueryInfoKeyW(h, None, None, None, Some(&mut subkeys), None, None, Some(&mut values), None, None, None, None) };
    unsafe {
        let _ = RegCloseKey(h);
    }
    if r == ERROR_SUCCESS && subkeys == 0 && values == 0 {
        let k = wide(key);
        let _ = unsafe { RegDeleteKeyW(root, PCWSTR(k.as_ptr())) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_not_an_error_and_every_type_comes_back() {
        let key = format!("Software\\Aroot-test\\reg-{}", std::process::id());
        // No key, then a key without the value: missing, not an error.
        assert_eq!(read_exact(&key, "V"), Ok(Data::None));
        assert!(!key_exists(HKEY_CURRENT_USER, &key));
        let long = "x".repeat(3000);
        for d in [Data::Dword(7), Data::Sz(long), Data::ExpandSz("%SystemRoot%\\a".into()), Data::Binary(vec![]), Data::Binary(vec![9; 500]), Data::Raw(11, vec![1; 8]), Data::Raw(7, vec![0x61, 0, 0, 0, 0, 0])] {
            assert!(write(&Entry { key: key.clone(), name: "V".into(), data: d.clone() }));
            assert_eq!(read_exact(&key, "V"), Ok(d));
        }
        assert_eq!(read_exact(&key, "Other"), Ok(Data::None));
        // The typed readers: their own type only, variables filled in.
        let put = |d| assert!(write_in(HKEY_CURRENT_USER, &key, "V", &d));
        put(Data::ExpandSz("%SystemRoot%\\a".into()));
        let t = text(HKEY_CURRENT_USER, &key, "V").unwrap();
        assert!(t.ends_with("\\a") && !t.contains('%'), "{t}");
        assert_eq!(dword(HKEY_CURRENT_USER, &key, "V"), None);
        put(Data::Dword(5));
        assert_eq!(dword(HKEY_CURRENT_USER, &key, "V"), Some(5));
        assert_eq!(text(HKEY_CURRENT_USER, &key, "V"), None);
        put(Data::Raw(REG_QWORD.0, 7u64.to_le_bytes().to_vec()));
        assert_eq!(qword(HKEY_CURRENT_USER, &key, "V"), Some(7));
        assert_eq!(dword(HKEY_CURRENT_USER, &key, "V"), None);
        // An open key itself is read with an empty path.
        let h = open(HKEY_CURRENT_USER, &key).unwrap();
        assert_eq!(qword(h, "", "V"), Some(7));
        assert!(subkeys(h, "").is_empty());
        let _ = unsafe { RegCloseKey(h) };
        // All of a key's values, a long one too.
        let long = Data::Sz("y".repeat(5000));
        assert!(write_in(HKEY_CURRENT_USER, &key, "Long", &long));
        let mut all = values(HKEY_CURRENT_USER, &key);
        all.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(all, [("Long".into(), long), ("V".into(), Data::Raw(REG_QWORD.0, 7u64.to_le_bytes().to_vec()))]);
        assert!(write_in(HKEY_CURRENT_USER, &key, "Long", &Data::None));
        // A key goes only once it is empty.
        remove_if_empty(HKEY_CURRENT_USER, &key);
        assert!(key_exists(HKEY_CURRENT_USER, &key));
        put(Data::None);
        put(Data::None);
        remove_if_empty(HKEY_CURRENT_USER, &key);
        assert!(!key_exists(HKEY_CURRENT_USER, &key));
        // The shared parent: only if no other test uses it.
        remove_if_empty(HKEY_CURRENT_USER, "Software\\Aroot-test");
    }

    #[test]
    fn a_failed_read_is_an_error() {
        // A root that is no key: not "missing".
        assert!(read_exact_in(HKEY(std::ptr::null_mut()), "Software", "V").is_err());
    }
}
