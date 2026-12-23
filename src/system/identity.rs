//! Package identity for Aroot's notification helper (vault: Notification Takeover, ADR-023): a
//! sparse package ("packaging with external location") whose only job is to give
//! `aroot-notify.exe` an identity, which `UserNotificationListener` requires. aroot.exe itself
//! never gets it (only the helper's manifest has the `<msix>` element, see `build.rs`), so
//! nothing Aroot launches can end up inside the package.
//!
//! How it gets onto a PC without the Windows SDK and without Developer Mode:
//! 1. the package (one `AppxManifest.xml`, `AllowExternalContent`) is written with Windows' own
//!    packaging API (`IAppxFactory`, appxpackaging.dll);
//! 2. it is signed with `SignerSignEx2` (mssign32.dll) by a certificate made for this PC on the
//!    spot: subject `CN=Aroot` (the helper manifest's `publisher`), its RSA key deleted as soon
//!    as the package is signed, so nothing else can ever be signed with it. The signed package
//!    and the certificate are kept in `%APPDATA%\aroot\identity` (a moved install registers the
//!    same package again; no new signature, no new prompt);
//! 3. Windows only accepts a self-signed package whose certificate is in the machine's Trusted
//!    People store (the user's own store is not enough: 0x800B0109, tested on build 26300). That
//!    one step needs an administrator: `aroot --identity trust <cer> <sha256>` runs elevated (one
//!    UAC prompt, the first time only);
//! 4. `PackageManager.AddPackageByUriAsync` registers it for this user (no admin) with the
//!    exe's folder as the external location.
//!
//! Tested and refused on the way (build 26300, Home, Developer Mode off): Windows 11's unsigned
//! packages (`OID.2.25.311729368913984317654407730594956997722=1` publishers) are refused per
//! user as soon as the package declares an application ("an unsigned package cannot include
//! Executable activations"; only an all-users install as administrator takes them), and loose
//! registration (`Add-AppxPackage -Register`) needs Developer Mode. A certificate from a public
//! CA (signing the package once at release) would remove the UAC prompt; see ADR-023.
//!
//! Without a registered package Windows ignores the helper's `<msix>` element. `remove`
//! unregisters the package and takes the certificate out of Trusted People again (elevated).
//!
//! Safety: everything here runs once, on request (`aroot --identity ...`, the takeover switch,
//! install/uninstall); nothing stays running.

use std::path::{Path, PathBuf};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Storage::Packaging::Appx::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::util::log;

/// The identity package's name, publisher and application id, and the exe that gets the
/// identity (`build.rs` puts the same values into that exe's manifest).
pub const NAME: &str = env!("AROOT_PKG_NAME");
pub const PUBLISHER: &str = env!("AROOT_PKG_PUBLISHER");
pub const APP: &str = env!("AROOT_PKG_APP");
pub const EXE: &str = env!("AROOT_PKG_EXE");
/// Friendly name of the certificate in Trusted People (how `remove` finds ours).
const CERT_NAME: &str = "Aroot package identity (this PC)";
/// The identity package's version. It has nothing to do with Aroot's: bump it only when
/// `manifest_xml` changes (a new capability), since every new version needs a new signature
/// (and so a new trusted certificate and a UAC prompt).
pub const VERSION: &str = "1.2.0.0";

/// The identity package's manifest. `userNotificationListener` is what the notification
/// takeover needs; `AppListEntry="none"` keeps it out of Start and the app list.
pub fn manifest_xml(version: &str) -> String {
    // The background task (`UserNotificationChangedTrigger` → aroot_bgtask.dll in the package's host).
    const TASK: &str = crate::system::toast_wire::TASK_CLASS;
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Package IgnorableNamespaces="uap uap3 uap10 rescap"
  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap3="http://schemas.microsoft.com/appx/manifest/uap/windows10/3"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities">
  <Identity Name="{NAME}" Publisher="{PUBLISHER}" Version="{version}" ProcessorArchitecture="neutral" />
  <Properties>
    <DisplayName>Aroot</DisplayName>
    <PublisherDisplayName>Aroot</PublisherDisplayName>
    <Logo>aroot.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Resources>
    <Resource Language="en-us" />
  </Resources>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
    <rescap:Capability Name="unvirtualizedResources" />
    <uap3:Capability Name="userNotificationListener" />
  </Capabilities>
  <Applications>
    <Application Id="{APP}" Executable="{EXE}" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="Aroot" Description="Aroot notifications" BackgroundColor="transparent" Square150x150Logo="aroot.png" Square44x44Logo="aroot.png" />
      <Extensions>
        <Extension Category="windows.backgroundTasks" EntryPoint="{TASK}">
          <BackgroundTasks>
            <Task Type="general" />
          </BackgroundTasks>
        </Extension>
      </Extensions>
    </Application>
  </Applications>
  <Extensions>
    <Extension Category="windows.activatableClass.inProcessServer">
      <InProcessServer>
        <Path>aroot_bgtask.dll</Path>
        <ActivatableClass ActivatableClassId="{TASK}" ThreadingModel="both" />
      </InProcessServer>
    </Extension>
  </Extensions>
</Package>
"#
    )
}

// ---------------------------------------------------------------- status

/// The registered identity package for this user.
#[derive(Clone, Debug, PartialEq)]
pub struct Registered {
    pub full_name: String,
    pub version: String,
    /// The folder the helper must run from to get the identity.
    pub external: String,
}

/// Aroot's identity package as registered for this user, if it is.
pub fn registered() -> Option<Registered> {
    let pm = windows::Management::Deployment::PackageManager::new().ok()?;
    let found = pm.FindPackagesByUserSecurityIdNamePublisher(&HSTRING::new(), &HSTRING::from(NAME), &HSTRING::from(PUBLISHER)).ok()?;
    let p = found.into_iter().next()?;
    let id = p.Id().ok()?;
    let v = id.Version().ok()?;
    Some(Registered {
        full_name: id.FullName().ok()?.to_string(),
        version: format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision),
        external: p.EffectiveExternalPath().map(|s| s.to_string()).unwrap_or_default(),
    })
}

/// The folder of the running exe (the external location the package points at).
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// The helper next to the running aroot.exe.
pub fn helper_path() -> Option<PathBuf> {
    exe_dir().map(|d| d.join(EXE))
}

pub fn same_dir(a: &str, b: &Path) -> bool {
    let norm = |s: &str| s.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    norm(a) == norm(&b.to_string_lossy())
}

/// What `--identity status` prints (one `key=value` per line).
pub fn status_text() -> String {
    let mut s = String::new();
    s.push_str(&format!("package={NAME}\npublisher={PUBLISHER}\nversion={VERSION}\n"));
    match registered() {
        Some(r) => {
            s.push_str(&format!("registered={}\nregistered_version={}\nexternal_location={}\n", r.full_name, r.version, r.external));
            if let Some(d) = exe_dir() {
                s.push_str(&format!("this_folder_matches={}\n", same_dir(&r.external, &d)));
            }
        }
        None => s.push_str("registered=no\n"),
    }
    s.push_str(&format!("certificate_trusted={}\n", saved_cert().is_some_and(|c| unsafe { machine_trusts(&c) })));
    s.push_str(&format!("helper={}\n", helper_path().is_some_and(|p| p.exists())));
    s
}

// ---------------------------------------------------------------- install / remove

/// Where the signed package and its certificate are kept.
fn store_dir() -> PathBuf {
    crate::config::dir().join("identity")
}

fn saved_package() -> PathBuf {
    store_dir().join(format!("aroot-identity-{VERSION}.msix"))
}

fn saved_cert_path() -> PathBuf {
    store_dir().join(format!("aroot-identity-{VERSION}.cer"))
}

fn saved_cert() -> Option<Vec<u8>> {
    std::fs::read(saved_cert_path()).ok().filter(|b| !b.is_empty())
}

/// Register the identity package for this user, pointing at the running exe's folder. Does
/// nothing when it already is. The first time, Windows asks for an administrator once (UAC)
/// to trust the certificate. Blocks (seconds, or as long as the UAC prompt waits): call it from
/// the CLI or a worker thread, never the UI thread.
pub fn install() -> std::result::Result<String, String> {
    let dir = exe_dir().ok_or("cannot tell where aroot.exe is")?;
    if let Some(r) = registered() {
        if r.version == VERSION && same_dir(&r.external, &dir) {
            return Ok(format!("already registered: {} -> {}", r.full_name, r.external));
        }
        // The same version elsewhere (a moved install) cannot be added over the old one.
        if r.version == VERSION {
            remove_package(&r.full_name)?;
        }
    }
    // A signed package from before is used again; otherwise one is made and signed now.
    let pkg = saved_package();
    let der = match (pkg.exists(), saved_cert()) {
        // (One that would be refused, and isn't trusted from before, is made again.)
        (true, Some(der)) if unsafe { machine_trusts(&der) || own_cert(&der).is_ok() } => der,
        _ => {
            std::fs::create_dir_all(store_dir()).map_err(|e| format!("{}: {e}", store_dir().display()))?;
            let _ = std::fs::remove_file(&pkg);
            write_package(&pkg, &manifest_xml(VERSION))?;
            let der = unsafe { sign_package(&pkg) };
            let der = der.inspect_err(|_| {
                let _ = std::fs::remove_file(&pkg);
            })?;
            std::fs::write(saved_cert_path(), &der).map_err(|e| format!("certificate file: {e}"))?;
            der
        }
    };
    if !unsafe { machine_trusts(&der) } {
        // (The file is the user's to write: the elevated step takes only this certificate from it.)
        elevated(&["--identity", "trust", &saved_cert_path().to_string_lossy(), &fingerprint(&der)])?;
        if !unsafe { machine_trusts(&der) } {
            return Err("the certificate was not trusted (UAC prompt declined?)".into());
        }
    }
    add_package(&pkg, &dir)?;
    let reg = registered().ok_or("registration reported success but the package is not listed")?;
    log(&format!("identity: registered {} -> {}", reg.full_name, reg.external));
    Ok(format!("registered: {} -> {}", reg.full_name, reg.external))
}

/// Unregister the identity package and take our certificate out of the machine's Trusted
/// People (one UAC prompt, only if it is there). `keep_trust` leaves the certificate (a
/// reinstall then needs no prompt).
pub fn remove(keep_trust: bool) -> std::result::Result<String, String> {
    let mut msg = String::new();
    if let Some(r) = registered() {
        remove_package(&r.full_name)?;
        msg.push_str(&format!("removed {}", r.full_name));
    } else {
        msg.push_str("not registered");
    }
    if !keep_trust {
        let gone = !unsafe { machine_has_ours() }
            || match elevated(&["--identity", "untrust"]) {
                Ok(()) => {
                    msg.push_str("; certificate taken out of Trusted People");
                    true
                }
                Err(e) => {
                    msg.push_str(&format!("; the certificate stays in Trusted People ({e})"));
                    false
                }
            };
        // (Kept while it is trusted: `status` tells by the file.)
        if gone {
            let _ = std::fs::remove_dir_all(store_dir());
        }
    }
    log(&format!("identity: {msg}"));
    Ok(msg)
}

/// Run aroot.exe with `args` as administrator (UAC) and wait for it. Ok = exit code 0.
pub(crate) fn elevated(args: &[&str]) -> std::result::Result<(), String> {
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let params = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }).collect::<Vec<_>>().join(" ");
    let (file, params) = (HSTRING::from(exe.as_os_str()), HSTRING::from(params));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut sei).map_err(|e| format!("administrator step: {e}"))?;
        if sei.hProcess.is_invalid() {
            return Err("administrator step did not start".into());
        }
        WaitForSingleObject(sei.hProcess, INFINITE);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(sei.hProcess, &mut code);
        let _ = CloseHandle(sei.hProcess);
        if code == 0 {
            Ok(())
        } else {
            Err(format!("administrator step failed (exit {code})"))
        }
    }
}

/// `file:///C:/...` for a local path (spaces and the URI's own marks escaped).
fn file_uri(p: &Path) -> String {
    let mut s = String::from("file:///");
    for c in p.to_string_lossy().replace('\\', "/").chars() {
        match c {
            ' ' => s.push_str("%20"),
            '%' => s.push_str("%25"),
            '#' => s.push_str("%23"),
            c => s.push(c),
        }
    }
    s
}

fn deployment_error(r: &windows::Management::Deployment::DeploymentResult) -> Option<String> {
    let code = r.ExtendedErrorCode().map(|c| c.0).unwrap_or(0);
    (code != 0).then(|| format!("{:#010x}: {}", code as u32, r.ErrorText().map(|t| t.to_string()).unwrap_or_default().trim()))
}

fn add_package(pkg: &Path, external: &Path) -> std::result::Result<(), String> {
    use windows::Foundation::Uri;
    use windows::Management::Deployment::*;
    let f = |e: Error| format!("register: {e}");
    let pm = PackageManager::new().map_err(f)?;
    let opts = AddPackageOptions::new().map_err(f)?;
    opts.SetExternalLocationUri(&Uri::CreateUri(&HSTRING::from(file_uri(external))).map_err(f)?).map_err(f)?;
    // An older identity package is updated in place (its listener access stays granted); a
    // newer one (Aroot downgraded) is replaced.
    opts.SetForceUpdateFromAnyVersion(true).map_err(f)?;
    let op = pm.AddPackageByUriAsync(&Uri::CreateUri(&HSTRING::from(file_uri(pkg))).map_err(f)?, &opts).map_err(f)?;
    match op.join() {
        Ok(r) => match deployment_error(&r) {
            Some(e) => Err(format!("register: {e}")),
            None => Ok(()),
        },
        Err(e) => Err(format!("register: {e}")),
    }
}

fn remove_package(full_name: &str) -> std::result::Result<(), String> {
    use windows::Management::Deployment::*;
    let f = |e: Error| format!("unregister: {e}");
    let pm = PackageManager::new().map_err(f)?;
    let r = pm.RemovePackageAsync(&HSTRING::from(full_name)).map_err(f)?.join().map_err(f)?;
    match deployment_error(&r) {
        Some(e) => Err(format!("unregister: {e}")),
        None => Ok(()),
    }
}

/// Write the package (manifest only, SHA-256 block map) with Windows' packaging API.
fn write_package(path: &Path, manifest: &str) -> std::result::Result<(), String> {
    use windows::Win32::UI::Shell::{SHCreateMemStream, SHCreateStreamOnFileEx};
    let f = |e: Error| format!("package: {e}");
    unsafe {
        let factory: IAppxFactory = CoCreateInstance(&AppxFactory, None, CLSCTX_INPROC_SERVER).map_err(f)?;
        let out = SHCreateStreamOnFileEx(&HSTRING::from(path.as_os_str()), (STGM_CREATE | STGM_WRITE | STGM_SHARE_EXCLUSIVE).0, 0x80, true, None).map_err(f)?;
        let hash = CreateUri(w!("http://www.w3.org/2001/04/xmlenc#sha256"), Uri_CREATE_CANONICALIZE, None).map_err(f)?;
        let settings = APPX_PACKAGE_SETTINGS { forceZip32: false.into(), hashMethod: std::mem::ManuallyDrop::new(Some(hash)) };
        let writer = factory.CreatePackageWriter(&out, &settings);
        drop(std::mem::ManuallyDrop::into_inner(settings.hashMethod));
        let writer = writer.map_err(f)?;
        let m = SHCreateMemStream(Some(manifest.as_bytes())).ok_or("package: no memory stream")?;
        writer.Close(&m).map_err(f)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- signing

/// SIGNER_SIGN_EX2_PARAMS (not in any SDK header; layout from "How to programmatically sign an
/// app package").
#[repr(C)]
struct SignEx2Params {
    flags: u32,
    subject: *const SIGNER_SUBJECT_INFO,
    cert: *const SIGNER_CERT,
    signature: *const SIGNER_SIGNATURE_INFO,
    provider: *const core::ffi::c_void,
    timestamp_flags: u32,
    algorithm_oid: PCSTR,
    timestamp_url: PCWSTR,
    attrs: *const CRYPT_ATTRIBUTES,
    sip_data: *const core::ffi::c_void,
    context: *mut *mut SIGNER_CONTEXT,
    crypto_policy: *const core::ffi::c_void,
    reserved: *const core::ffi::c_void,
}

/// APPX_SIP_CLIENT_DATA: the Appx SIP needs the signing parameters again, and hands back state
/// to release.
#[repr(C)]
struct AppxSipClientData {
    params: *const SignEx2Params,
    sip_state: *mut core::ffi::c_void,
}

/// DER-encode `info` as `ty` (CryptEncodeObjectEx, two calls).
unsafe fn encode(ty: PCSTR, info: *const core::ffi::c_void) -> std::result::Result<Vec<u8>, String> {
    let mut n = 0u32;
    CryptEncodeObjectEx(X509_ASN_ENCODING, ty, info, CRYPT_ENCODE_OBJECT_FLAGS(0), None, None, &mut n).map_err(|e| format!("encode: {e}"))?;
    let mut buf = vec![0u8; n as usize];
    CryptEncodeObjectEx(X509_ASN_ENCODING, ty, info, CRYPT_ENCODE_OBJECT_FLAGS(0), None, Some(buf.as_mut_ptr() as *mut _), &mut n).map_err(|e| format!("encode: {e}"))?;
    buf.truncate(n as usize);
    Ok(buf)
}

/// `FILETIME` ticks (100 ns since 1601) as SYSTEMTIME.
fn systime(ticks: u64) -> SYSTEMTIME {
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut st = SYSTEMTIME::default();
    unsafe {
        let _ = windows::Win32::System::Time::FileTimeToSystemTime(&ft, &mut st);
    }
    st
}

/// An NCrypt handle freed on drop.
struct NKey(NCRYPT_HANDLE);
impl Drop for NKey {
    fn drop(&mut self) {
        if self.0 .0 != 0 {
            unsafe {
                let _ = NCryptFreeObject(self.0);
            }
        }
    }
}

/// A named key deleted (from disk too) and freed on drop.
struct DeleteKey(NCRYPT_KEY_HANDLE);
impl Drop for DeleteKey {
    fn drop(&mut self) {
        if self.0 .0 != 0 {
            unsafe {
                // NCryptDeleteKey frees the handle as well.
                if NCryptDeleteKey(self.0, NCRYPT_SILENT_FLAG.0).is_err() {
                    let _ = NCryptFreeObject(NCRYPT_HANDLE(self.0 .0));
                }
            }
        }
    }
}

/// A certificate context freed on drop.
struct Cert(*mut CERT_CONTEXT);
impl Drop for Cert {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CertFreeCertificateContext(Some(self.0));
            }
        }
    }
}

/// Sign the package at `path` with a fresh self-signed `CN=Aroot` code-signing certificate
/// whose key is deleted as soon as the package is signed. Returns the certificate (DER) to trust.
unsafe fn sign_package(path: &Path) -> std::result::Result<Vec<u8>, String> {
    // The key: RSA 2048.
    let mut prov = NCRYPT_PROV_HANDLE::default();
    NCryptOpenStorageProvider(&mut prov, MS_KEY_STORAGE_PROVIDER, 0).map_err(|e| format!("key provider: {e}"))?;
    let _prov = NKey(NCRYPT_HANDLE(prov.0));
    // The signer looks the key up by name, so it is a named key, deleted again right after
    // signing (`DeleteKey`), whatever happens.
    let container = HSTRING::from(format!("aroot-identity-{}-{}", std::process::id(), GetTickCount64()));
    let mut key = NCRYPT_KEY_HANDLE::default();
    NCryptCreatePersistedKey(prov, &mut key, BCRYPT_RSA_ALGORITHM, &container, CERT_KEY_SPEC(0), NCRYPT_FLAGS(0)).map_err(|e| format!("key: {e}"))?;
    let _key = DeleteKey(key);
    NCryptSetProperty(NCRYPT_HANDLE(key.0), NCRYPT_LENGTH_PROPERTY, &2048u32.to_le_bytes(), NCRYPT_FLAGS(0)).map_err(|e| format!("key length: {e}"))?;
    NCryptFinalizeKey(key, NCRYPT_SILENT_FLAG).map_err(|e| format!("key: {e}"))?;

    // Subject = issuer = the exe manifest's publisher.
    let subject = HSTRING::from(PUBLISHER);
    let mut n = 0u32;
    CertStrToNameW(X509_ASN_ENCODING, &subject, CERT_X500_NAME_STR, None, None, &mut n, None).map_err(|e| format!("subject: {e}"))?;
    let mut name = vec![0u8; n as usize];
    CertStrToNameW(X509_ASN_ENCODING, &subject, CERT_X500_NAME_STR, None, Some(name.as_mut_ptr()), &mut n, None).map_err(|e| format!("subject: {e}"))?;
    let name_blob = CRYPT_INTEGER_BLOB { cbData: n, pbData: name.as_mut_ptr() };

    // Code signing only, not a CA, digital signature.
    let mut eku_oid = PSTR(szOID_PKIX_KP_CODE_SIGNING.0 as *mut u8);
    let usage = CTL_USAGE { cUsageIdentifier: 1, rgpszUsageIdentifier: &mut eku_oid };
    let mut eku = encode(X509_ENHANCED_KEY_USAGE, &usage as *const _ as *const _)?;
    let basic = CERT_BASIC_CONSTRAINTS2_INFO { fCA: false.into(), fPathLenConstraint: false.into(), dwPathLenConstraint: 0 };
    let mut bc = encode(X509_BASIC_CONSTRAINTS2, &basic as *const _ as *const _)?;
    let mut ku_bits = 0x80u8; // digitalSignature
    let ku_blob = CRYPT_BIT_BLOB { cbData: 1, pbData: &mut ku_bits, cUnusedBits: 7 };
    let mut ku = encode(X509_KEY_USAGE, &ku_blob as *const _ as *const _)?;
    let mut exts = [
        CERT_EXTENSION { pszObjId: PSTR(szOID_ENHANCED_KEY_USAGE.0 as *mut u8), fCritical: false.into(), Value: CRYPT_INTEGER_BLOB { cbData: eku.len() as u32, pbData: eku.as_mut_ptr() } },
        CERT_EXTENSION { pszObjId: PSTR(szOID_BASIC_CONSTRAINTS2.0 as *mut u8), fCritical: true.into(), Value: CRYPT_INTEGER_BLOB { cbData: bc.len() as u32, pbData: bc.as_mut_ptr() } },
        CERT_EXTENSION { pszObjId: PSTR(szOID_KEY_USAGE.0 as *mut u8), fCritical: true.into(), Value: CRYPT_INTEGER_BLOB { cbData: ku.len() as u32, pbData: ku.as_mut_ptr() } },
    ];
    let extensions = CERT_EXTENSIONS { cExtension: exts.len() as u32, rgExtension: exts.as_mut_ptr() };
    let alg = CRYPT_ALGORITHM_IDENTIFIER { pszObjId: PSTR(szOID_RSA_SHA256RSA.0 as *mut u8), Parameters: CRYPT_INTEGER_BLOB::default() };
    // Valid from yesterday (clock skew) for 20 years: the package is checked when it is added.
    let ft = windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime();
    let now = (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64;
    const DAY: u64 = 864_000_000_000;
    let (start, end) = (systime(now - DAY), systime(now + 7305 * DAY));
    let cert = Cert(CertCreateSelfSignCertificate(
        Some(HCRYPTPROV_OR_NCRYPT_KEY_HANDLE(key.0)),
        &name_blob,
        CERT_CREATE_SELFSIGN_NO_KEY_INFO,
        None,
        Some(&alg),
        Some(&start),
        Some(&end),
        Some(&extensions),
    ));
    if cert.0.is_null() {
        return Err(format!("certificate: {}", Error::from_thread()));
    }
    // Where the signer finds the private key (only on this in-memory context: never stored).
    let prov_info = CRYPT_KEY_PROV_INFO { pwszContainerName: PWSTR(container.as_ptr() as *mut u16), pwszProvName: PWSTR(MS_KEY_STORAGE_PROVIDER.0 as *mut u16), dwProvType: 0, dwFlags: CRYPT_KEY_FLAGS(0), cProvParam: 0, rgProvParam: std::ptr::null_mut(), dwKeySpec: 0 };
    CertSetCertificateContextProperty(cert.0, CERT_KEY_PROV_INFO_PROP_ID, CERT_SET_PROPERTY_INHIBIT_PERSIST_FLAG, Some(&prov_info as *const _ as *const _)).map_err(|e| format!("certificate key: {e}"))?;

    // Sign (Appx SIP).
    let file_name = HSTRING::from(path.as_os_str());
    let mut file = SIGNER_FILE_INFO { cbSize: std::mem::size_of::<SIGNER_FILE_INFO>() as u32, pwszFileName: PCWSTR(file_name.as_ptr()), hFile: HANDLE::default() };
    let mut index = 0u32;
    let subject_info = SIGNER_SUBJECT_INFO {
        cbSize: std::mem::size_of::<SIGNER_SUBJECT_INFO>() as u32,
        pdwIndex: &mut index,
        dwSubjectChoice: SIGNER_SUBJECT_FILE,
        Anonymous: SIGNER_SUBJECT_INFO_0 { pSignerFileInfo: &mut file },
    };
    let mut store_info = SIGNER_CERT_STORE_INFO { cbSize: std::mem::size_of::<SIGNER_CERT_STORE_INFO>() as u32, pSigningCert: cert.0, dwCertPolicy: SIGNER_CERT_POLICY_CHAIN_NO_ROOT, hCertStore: HCERTSTORE::default() };
    let signer_cert = SIGNER_CERT { cbSize: std::mem::size_of::<SIGNER_CERT>() as u32, dwCertChoice: SIGNER_CERT_STORE, Anonymous: SIGNER_CERT_0 { pCertStoreInfo: &mut store_info }, hwnd: HWND::default() };
    let sig = SIGNER_SIGNATURE_INFO { cbSize: std::mem::size_of::<SIGNER_SIGNATURE_INFO>() as u32, algidHash: CALG_SHA_256, dwAttrChoice: SIGNER_NO_ATTR, ..Default::default() };
    let mut context: *mut SIGNER_CONTEXT = std::ptr::null_mut();
    let mut params = SignEx2Params {
        flags: 0,
        subject: &subject_info,
        cert: &signer_cert,
        signature: &sig,
        provider: std::ptr::null(),
        timestamp_flags: 0,
        algorithm_oid: PCSTR::null(),
        timestamp_url: PCWSTR::null(),
        attrs: std::ptr::null(),
        sip_data: std::ptr::null(),
        context: &mut context,
        crypto_policy: std::ptr::null(),
        reserved: std::ptr::null(),
    };
    let mut sip = AppxSipClientData { params: std::ptr::null(), sip_state: std::ptr::null_mut() };
    sip.params = &params;
    params.sip_data = &sip as *const _ as *const _;
    let r = SignerSignEx2(
        SIGNER_SIGN_FLAGS(params.flags),
        params.subject,
        params.cert,
        params.signature,
        None,
        None,
        params.algorithm_oid,
        params.timestamp_url,
        None,
        Some(params.sip_data),
        params.context,
        None,
        None,
    );
    if !sip.sip_state.is_null() {
        drop(IUnknown::from_raw(sip.sip_state));
    }
    if !context.is_null() {
        let _ = SignerFreeSignerContext(context);
    }
    r.map_err(|e| format!("sign: {e}"))?;
    let c = &*cert.0;
    Ok(std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize).to_vec())
}

/// A Trusted People store: the machine's (`machine`, read by anyone, written as administrator)
/// or the user's.
unsafe fn trusted_people(machine: bool, write: bool) -> std::result::Result<HCERTSTORE, String> {
    const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
    let loc = if machine { CERT_SYSTEM_STORE_LOCAL_MACHINE } else { CERT_SYSTEM_STORE_CURRENT_USER };
    let mode = if write { 0 } else { CERT_STORE_READONLY_FLAG.0 | CERT_STORE_OPEN_EXISTING_FLAG.0 };
    CertOpenStore(CERT_STORE_PROV_SYSTEM_W, CERT_QUERY_ENCODING_TYPE(0), None, CERT_OPEN_STORE_FLAGS(loc | mode), Some(w!("TrustedPeople").as_ptr() as *const _))
        .map_err(|e| format!("Trusted People: {e}"))
}

/// Every certificate in `store` (duplicated contexts; the caller frees or deletes them).
unsafe fn certs(store: HCERTSTORE) -> Vec<*mut CERT_CONTEXT> {
    let mut out = Vec::new();
    let mut prev: *mut CERT_CONTEXT = std::ptr::null_mut();
    loop {
        prev = CertEnumCertificatesInStore(store, (!prev.is_null()).then_some(prev as *const _));
        if prev.is_null() {
            break;
        }
        out.push(CertDuplicateCertificateContext(Some(prev)));
    }
    out
}

/// The certificate's bytes, borrowed from its context (valid until the context is freed).
unsafe fn der_of(c: &CERT_CONTEXT) -> &[u8] {
    std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize)
}

/// Is certificate `der` in the machine's Trusted People?
unsafe fn machine_trusts(der: &[u8]) -> bool {
    let Ok(store) = trusted_people(true, false) else { return false };
    let mut found = false;
    for c in certs(store) {
        found |= der_of(&*c) == der;
        let _ = CertFreeCertificateContext(Some(c));
    }
    let _ = CertCloseStore(Some(store), 0);
    found
}

/// Is any Aroot identity certificate in the machine's Trusted People?
unsafe fn machine_has_ours() -> bool {
    let Ok(store) = trusted_people(true, false) else { return false };
    let mut found = false;
    for c in certs(store) {
        found |= friendly_name(c).as_deref() == Some(CERT_NAME);
        let _ = CertFreeCertificateContext(Some(c));
    }
    let _ = CertCloseStore(Some(store), 0);
    found
}

/// The certificate's SHA-256 in hex: what the elevated step is told to trust.
fn fingerprint(der: &[u8]) -> String {
    crate::system::quick::sha256(der).iter().map(|b| format!("{b:02x}")).collect()
}

/// `der` is a certificate as `sign_package` makes them: subject and issuer `CN=Aroot`, signed with
/// its own key, for code signing only, not a CA.
unsafe fn own_cert(der: &[u8]) -> std::result::Result<(), String> {
    let ctx = Cert(CertCreateCertificateContext(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, der));
    if ctx.0.is_null() || der_of(&*ctx.0) != der {
        return Err("not a certificate".into());
    }
    let info = &*(*ctx.0).pCertInfo;
    let name = |blob: &CRYPT_INTEGER_BLOB| {
        let mut buf = [0u16; 256];
        let n = CertNameToStrW(X509_ASN_ENCODING, blob, CERT_X500_NAME_STR, Some(&mut buf)) as usize;
        String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
    };
    if name(&info.Subject) != PUBLISHER || name(&info.Issuer) != PUBLISHER {
        return Err(format!("not Aroot's certificate (subject {:?})", name(&info.Subject)));
    }
    let own = ctx.0 as *const core::ffi::c_void;
    CryptVerifyCertificateSignatureEx(None, X509_ASN_ENCODING, CRYPT_VERIFY_CERT_SIGN_SUBJECT_CERT, own, CRYPT_VERIFY_CERT_SIGN_ISSUER_CERT, Some(own), CRYPT_VERIFY_CERT_FLAGS(0), None)
        .map_err(|e| format!("not signed with its own key: {e}"))?;
    if !code_signing_only(ctx.0) {
        return Err("not for code signing only".into());
    }
    let mut usage = [0u8; 2];
    if CertGetIntendedKeyUsage(X509_ASN_ENCODING, info, &mut usage).is_err() || usage != [0x80, 0] {
        return Err("its key may do more than sign".into());
    }
    let exts = if info.rgExtension.is_null() { &[][..] } else { std::slice::from_raw_parts(info.rgExtension, info.cExtension as usize) };
    let ext = CertFindExtension(szOID_BASIC_CONSTRAINTS2, exts).as_ref().ok_or("it doesn't say that it is no CA")?;
    let value = std::slice::from_raw_parts(ext.Value.pbData, ext.Value.cbData as usize);
    let mut basic = CERT_BASIC_CONSTRAINTS2_INFO::default();
    let mut n = std::mem::size_of_val(&basic) as u32;
    CryptDecodeObjectEx(X509_ASN_ENCODING, X509_BASIC_CONSTRAINTS2, value, 0, None, Some(&mut basic as *mut _ as *mut _), &mut n).map_err(|e| format!("basic constraints: {e}"))?;
    if basic.fCA.as_bool() {
        return Err("it is a CA".into());
    }
    Ok(())
}

/// Its extended key usage is code signing and nothing else.
unsafe fn code_signing_only(cert: *const CERT_CONTEXT) -> bool {
    let flag = CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG.0;
    let mut n = 0u32;
    if CertGetEnhancedKeyUsage(cert, flag, None, &mut n).is_err() || (n as usize) < std::mem::size_of::<CTL_USAGE>() {
        return false;
    }
    // (u64: the list starts with a pointer.)
    let mut buf = vec![0u64; (n as usize).div_ceil(8)];
    let usage = buf.as_mut_ptr() as *mut CTL_USAGE;
    if CertGetEnhancedKeyUsage(cert, flag, Some(usage), &mut n).is_err() {
        return false;
    }
    let u = &*usage;
    u.cUsageIdentifier == 1 && !u.rgpszUsageIdentifier.is_null() && (*u.rgpszUsageIdentifier).as_bytes() == szOID_PKIX_KP_CODE_SIGNING.as_bytes()
}

/// `--identity trust <cer> <sha256>` (elevated): put the certificate into the machine's Trusted
/// People, after taking out earlier Aroot ones. Only the certificate whose hash was given with the
/// command, and only one that is ours (`own_cert`), is accepted.
unsafe fn trust_file(path: &str, sha256: &str) -> std::result::Result<String, String> {
    let der = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if !fingerprint(&der).eq_ignore_ascii_case(sha256) {
        return Err("another certificate than the one to trust".into());
    }
    own_cert(&der)?;
    let store = trusted_people(true, true)?;
    for c in certs(store) {
        if friendly_name(c).as_deref() == Some(CERT_NAME) {
            let _ = CertDeleteCertificateFromStore(c); // frees c
        } else {
            let _ = CertFreeCertificateContext(Some(c));
        }
    }
    let mut added: *mut CERT_CONTEXT = std::ptr::null_mut();
    let r = CertAddEncodedCertificateToStore(Some(store), X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, &der, CERT_STORE_ADD_REPLACE_EXISTING, Some(&mut added));
    if r.is_ok() && !added.is_null() {
        let fname = HSTRING::from(CERT_NAME);
        let blob = CRYPT_INTEGER_BLOB { cbData: ((fname.len() + 1) * 2) as u32, pbData: fname.as_ptr() as *mut u8 };
        let _ = CertSetCertificateContextProperty(added, CERT_FRIENDLY_NAME_PROP_ID, 0, Some(&blob as *const _ as *const _));
        let _ = CertFreeCertificateContext(Some(added));
    }
    let _ = CertCloseStore(Some(store), 0);
    r.map_err(|e| format!("Trusted People: {e}"))?;
    Ok("certificate trusted (Local Machine > Trusted People)".into())
}

/// `--identity untrust` (elevated): every Aroot identity certificate out of the machine's
/// Trusted People (and the user's, where an early build put one).
unsafe fn untrust_all() -> std::result::Result<String, String> {
    let mut n = 0;
    for machine in [true, false] {
        let Ok(store) = trusted_people(machine, true) else { continue };
        for c in certs(store) {
            if friendly_name(c).as_deref() == Some(CERT_NAME) {
                n += 1;
                let _ = CertDeleteCertificateFromStore(c);
            } else {
                let _ = CertFreeCertificateContext(Some(c));
            }
        }
        let _ = CertCloseStore(Some(store), 0);
    }
    Ok(format!("{n} certificate(s) taken out of Trusted People"))
}

unsafe fn friendly_name(c: *const CERT_CONTEXT) -> Option<String> {
    let mut n = 0u32;
    CertGetCertificateContextProperty(c, CERT_FRIENDLY_NAME_PROP_ID, None, &mut n).ok()?;
    let mut buf = vec![0u16; (n as usize).div_ceil(2)];
    CertGetCertificateContextProperty(c, CERT_FRIENDLY_NAME_PROP_ID, Some(buf.as_mut_ptr() as *mut _), &mut n).ok()?;
    Some(crate::util::from_wide(&buf))
}

// ---------------------------------------------------------------- CLI

/// `aroot --identity install|remove [--keep-trust]|status|trust <cer> <sha256>|untrust`. Prints the
/// result; the exit code is 0 on success.
pub fn cli(args: &[String]) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let verb = args.first().map(|s| s.as_str());
    let r = match verb {
        Some("install") => install(),
        Some("remove") => remove(args.iter().any(|a| a == "--keep-trust")),
        Some("status") | None => Ok(status_text()),
        Some("trust") => match (args.get(1), args.get(2)) {
            (Some(p), Some(h)) => unsafe { trust_file(p, h) },
            _ => Err("trust needs the certificate file and its SHA-256".into()),
        },
        Some("untrust") => unsafe { untrust_all() },
        Some(v) => Err(format!("unknown verb {v:?} (install | remove | status)")),
    };
    match r {
        Ok(s) => {
            println!("{}", s.trim_end());
            0
        }
        Err(e) => {
            log(&format!("identity: {e}"));
            println!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_matches_the_helper_manifest_values() {
        let m = manifest_xml("1.2.3.0");
        assert!(m.contains(&format!("Name=\"{NAME}\" Publisher=\"{PUBLISHER}\" Version=\"1.2.3.0\"")));
        assert!(m.contains(&format!("<Application Id=\"{APP}\" Executable=\"{EXE}\"")));
        assert_eq!(EXE, "aroot-notify.exe");
        assert!(m.contains("<uap10:AllowExternalContent>true</uap10:AllowExternalContent>"));
        assert!(m.contains("<uap3:Capability Name=\"userNotificationListener\" />"));
        assert!(m.contains("AppListEntry=\"none\""));
    }

    #[test]
    fn other_certificates_are_not_ours() {
        // Every certificate this PC trusts is signed, valid, and refused.
        unsafe {
            let store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, CERT_QUERY_ENCODING_TYPE(0), None, CERT_OPEN_STORE_FLAGS(0x0002_0000 | CERT_STORE_READONLY_FLAG.0), Some(w!("Root").as_ptr() as *const _)).unwrap();
            for c in certs(store) {
                assert!(own_cert(der_of(&*c)).is_err());
                let _ = CertFreeCertificateContext(Some(c));
            }
            let _ = CertCloseStore(Some(store), 0);
        }
        assert_eq!(fingerprint(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn version_has_four_parts() {
        assert_eq!(VERSION.split('.').count(), 4);
    }

    #[test]
    fn file_uris_escape_spaces() {
        assert_eq!(file_uri(Path::new("C:\\Users\\A B\\x#1")), "file:///C:/Users/A%20B/x%231");
    }

    #[test]
    fn dirs_compare_loosely() {
        assert!(same_dir("C:\\Users\\a\\AppData\\Local\\Programs\\aroot\\", Path::new("c:/users/A/appdata/local/programs/aroot")));
        assert!(!same_dir("C:\\x", Path::new("C:\\y")));
    }

    #[test]
    fn package_is_written_and_signed_without_the_sdk() {
        // Windows' packaging API and mssign32 only: nothing is trusted or registered here.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let dir = std::env::temp_dir().join(format!("aroot-identity-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("t.msix");
        write_package(&pkg, &manifest_xml(VERSION)).unwrap();
        let der = unsafe { sign_package(&pkg) }.unwrap();
        assert!(!der.is_empty());
        // The elevated step takes this certificate, and none that was changed or isn't one.
        unsafe {
            assert_eq!(own_cert(&der), Ok(()));
            let mut bad = der.clone();
            *bad.last_mut().unwrap() ^= 1;
            assert!(own_cert(&bad).is_err(), "signature");
            let mut longer = der.clone();
            longer.push(0);
            assert!(own_cert(&longer).is_err() && own_cert(b"x").is_err() && own_cert(&[]).is_err());
            // Refused before the store is opened: the file isn't the one named.
            let cer = dir.join("t.cer");
            std::fs::write(&cer, &bad).unwrap();
            let e = trust_file(&cer.to_string_lossy(), &fingerprint(&der)).unwrap_err();
            assert!(e.contains("another certificate"), "{e}");
        }
        let bytes = std::fs::read(&pkg).unwrap();
        let has = |name: &[u8]| bytes.windows(name.len()).any(|w| w == name);
        assert!(has(b"AppxManifest.xml") && has(b"AppxBlockMap.xml") && has(b"AppxSignature.p7x"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
