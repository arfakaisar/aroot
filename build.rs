// Machine-local extensions (`src/features/local/`, not published) are compiled in when present
// (see `src/features/ext.rs`). AROOT_PUBLIC_BUILD=1 builds without them, as published.
// Developer tooling (off-screen renders, glass benches, menu tests: `cfg(aroot_dev)`) is in every
// build except the published one, so the release exe carries only what users run.
//
// The notification helper (aroot-notify.exe) gets its application manifest here (vault:
// Notification Takeover): the `<msix>` element ties it to Aroot's identity package once
// `aroot --identity install` registered it; without that package Windows ignores the element.
// aroot.exe itself never carries it, so nothing Aroot launches can run inside the package.
//
// Both exes also get Aroot's icon (assets/aroot.ico, drawn by scripts/build-icon.py) and, like
// aroot_bgtask.dll, version information from Cargo.toml: what Explorer, Task Manager and an
// unknown-publisher prompt show.
use std::path::{Path, PathBuf};

/// Aroot's identity package (`src/system/identity.rs` reads these through `env!`) and the exe
/// that gets it.
const PACKAGE_NAME: &str = "Aroot";
const PUBLISHER: &str = "CN=Aroot";
const APP_ID: &str = "Aroot";
const HELPER: &str = "aroot-notify";
const ICON: &str = "assets/aroot.ico";

fn main() {
    println!("cargo:rustc-check-cfg=cfg(aroot_local)");
    println!("cargo:rustc-check-cfg=cfg(aroot_dev)");
    println!("cargo:rerun-if-changed=src/features/local");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-env-changed=AROOT_PUBLIC_BUILD");
    println!("cargo:rerun-if-env-changed=WINDRES");
    let public = std::env::var_os("AROOT_PUBLIC_BUILD").is_some();
    if Path::new("src/features/local/mod.rs").exists() && !public {
        println!("cargo:rustc-cfg=aroot_local");
    }
    if !public {
        println!("cargo:rustc-cfg=aroot_dev");
    }
    println!("cargo:rustc-env=AROOT_PKG_NAME={PACKAGE_NAME}");
    println!("cargo:rustc-env=AROOT_PKG_PUBLISHER={PUBLISHER}");
    println!("cargo:rustc-env=AROOT_PKG_APP={APP_ID}");
    println!("cargo:rustc-env=AROOT_PKG_EXE={HELPER}.exe");
    embed_resources();
}

/// Windows 8 .. 11 compatibility: without it Windows runs the exe in Vista's context for some
/// behaviour, and layered child windows (ADR-024's child plates) are refused.
const COMPAT: &str = r#"  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{35138b9a-5d96-4fbd-8e2d-a2440225f93a}"/>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
"#;

/// An application manifest: asInvoker, longPathAware, Windows 7 .. 11, plus `extra` elements.
fn exe_manifest(name: &str, extra: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <assemblyIdentity version="0.0.0.0" name="{name}"/>
{extra}  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings xmlns:ws2="http://schemas.microsoft.com/SMI/2016/WindowsSettings">
      <ws2:longPathAware>true</ws2:longPathAware>
    </windowsSettings>
  </application>
{COMPAT}  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#
    )
}

/// The version resource of `file`: `what` is the name Task Manager and Explorer show. The numbers
/// are Cargo.toml's.
fn version_info(file: &str, what: &str) -> String {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let part = |k: &str| var(k).parse::<u16>().unwrap_or(0);
    let version = var("CARGO_PKG_VERSION");
    let n = format!("{},{},{},0", part("CARGO_PKG_VERSION_MAJOR"), part("CARGO_PKG_VERSION_MINOR"), part("CARGO_PKG_VERSION_PATCH"));
    // VS_FF_PRERELEASE
    let flags = if var("CARGO_PKG_VERSION_PRE").is_empty() { 0 } else { 2 };
    // VFT_DLL, VFT_APP
    let kind = if file.ends_with(".dll") { 2 } else { 1 };
    format!(
        r#"1 VERSIONINFO
FILEVERSION {n}
PRODUCTVERSION {n}
FILEFLAGSMASK 0x3f
FILEFLAGS {flags}
FILEOS 0x40004
FILETYPE {kind}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Aroot"
      VALUE "FileDescription", "{what}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{file}"
      VALUE "LegalCopyright", "Released under the MIT License"
      VALUE "OriginalFilename", "{file}"
      VALUE "ProductName", "Aroot"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}

/// aroot.exe (no package identity), the helper (tied to Aroot's identity package) and the
/// background task's DLL (version only).
fn embed_resources() {
    embed_exe("aroot", "Aroot", &exe_manifest("Aroot.Shell", ""));
    let msix = format!("  <msix xmlns=\"urn:schemas-microsoft-com:msix.v1\" publisher=\"{PUBLISHER}\" packageName=\"{PACKAGE_NAME}\" applicationId=\"{APP_ID}\"/>\n");
    embed_exe(HELPER, "Aroot Notifications", &exe_manifest(PACKAGE_NAME, &msix));
    if !msvc() {
        let dir = resource_dir("aroot_bgtask");
        let obj = windres(&dir, &version_info("aroot_bgtask.dll", "Aroot Notifications background task"), "version.o");
        println!("cargo:rustc-link-arg-cdylib={}", obj.display());
    }
}

fn msvc() -> bool {
    std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default() == "msvc"
}

/// A folder in OUT_DIR for one file's resources.
fn resource_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join(format!("{name}-resources"));
    std::fs::create_dir_all(&dir).expect("resource folder");
    dir
}

/// Link `manifest` (RT_MANIFEST 1), the icon and the version information into `bin`.
fn embed_exe(bin: &str, what: &str, manifest: &str) {
    let dir = resource_dir(bin);
    let file = dir.join("app.manifest");
    std::fs::write(&file, manifest).expect("write the exe manifest");
    if msvc() {
        // The manifest only: an unsupported build, kept working without windres or rc.exe.
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}", file.display());
        return;
    }
    // GNU: gcc links MinGW's own `default-manifest.o` (asInvoker, longPathAware) into every exe,
    // and two manifests do not merge; ours is named the same and found first (`-B`), so it takes
    // that one's place (and keeps what it said) and brings the other resources along. Each exe
    // is linked with its own `-B`.
    std::fs::copy(ICON, dir.join("aroot.ico")).expect("assets/aroot.ico");
    let rc = format!("1 24 \"app.manifest\"\n1 ICON \"aroot.ico\"\n{}", version_info(&format!("{bin}.exe"), what));
    windres(&dir, &rc, "default-manifest.o");
    println!("cargo:rustc-link-arg-bin={bin}=-B{}", dir.display());
}

/// Compile the resource script `rc` in `dir` into the COFF object `obj`, with windres (binutils,
/// part of every MinGW-w64 toolchain). Files it names are relative to `dir`.
fn windres(dir: &Path, rc: &str, obj: &str) -> PathBuf {
    let out = dir.join(obj);
    std::fs::write(dir.join("app.rc"), format!("LANGUAGE 9, 1\n{rc}")).expect("write the .rc");
    let _ = std::fs::remove_file(&out);
    let candidates: Vec<String> = match std::env::var("WINDRES") {
        Ok(w) if !w.is_empty() => vec![w],
        _ => vec!["windres".into(), "x86_64-w64-mingw32-windres".into()],
    };
    for exe in &candidates {
        let status = std::process::Command::new(exe)
            .current_dir(dir)
            .args(["--input", "app.rc", "--output", obj, "--output-format=coff", "--target=pe-x86-64"])
            .status();
        if status.is_ok_and(|s| s.success()) && out.exists() {
            return out;
        }
    }
    panic!("windres failed or was not found (tried {candidates:?}): put MinGW-w64's bin folder on PATH or set WINDRES");
}
