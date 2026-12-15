// Machine-local extensions (`src/features/local/`, not published) are compiled in when present
// (see `src/features/ext.rs`). AROOT_PUBLIC_BUILD=1 builds without them, as published.
// Developer tooling (off-screen renders, glass benches, menu tests: `cfg(aroot_dev)`) is in every
// build except the published one, so the release exe carries only what users run.
//
// The notification helper (aroot-notify.exe) gets its application manifest here (vault:
// Notification Takeover): the `<msix>` element ties it to Aroot's identity package once
// `aroot --identity install` registered it; without that package Windows ignores the element.
// aroot.exe itself never carries it, so nothing Aroot launches can run inside the package.
use std::path::{Path, PathBuf};

/// Aroot's identity package (`src/system/identity.rs` reads these through `env!`) and the exe
/// that gets it.
const PACKAGE_NAME: &str = "Aroot";
const PUBLISHER: &str = "CN=Aroot";
const APP_ID: &str = "Aroot";
const HELPER: &str = "aroot-notify";

fn main() {
    println!("cargo:rustc-check-cfg=cfg(aroot_local)");
    println!("cargo:rustc-check-cfg=cfg(aroot_dev)");
    println!("cargo:rerun-if-changed=src/features/local");
    println!("cargo:rerun-if-changed=build.rs");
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
    embed_manifest();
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

/// aroot.exe (no package identity) and the helper (tied to Aroot's identity package).
fn embed_manifest() {
    embed("aroot", &exe_manifest("Aroot.Shell", ""));
    let msix = format!("  <msix xmlns=\"urn:schemas-microsoft-com:msix.v1\" publisher=\"{PUBLISHER}\" packageName=\"{PACKAGE_NAME}\" applicationId=\"{APP_ID}\"/>\n");
    embed(HELPER, &exe_manifest(PACKAGE_NAME, &msix));
}

/// Write `manifest` and link it in as resource 1 (RT_MANIFEST) of `bin`.
fn embed(bin: &str, manifest: &str) {
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let file = out.join(format!("{bin}.exe.manifest"));
    std::fs::write(&file, manifest).expect("write the exe manifest");
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}", file.display());
        return;
    }
    // GNU: windres (binutils, part of every MinGW-w64 toolchain) turns a one-line .rc into a COFF
    // object. gcc links MinGW's own `default-manifest.o` (asInvoker, longPathAware) into every
    // exe, and two manifests do not merge; ours is named the same and found first (`-B`), so it
    // takes that one's place (and keeps what it said). Each exe is linked with its own `-B`.
    let dir = out.join(format!("{bin}-manifest"));
    std::fs::create_dir_all(&dir).expect("manifest folder");
    let rc = dir.join("manifest.rc");
    let obj = dir.join("default-manifest.o");
    std::fs::write(&rc, format!("LANGUAGE 9, 1\n1 24 \"../{bin}.exe.manifest\"\n")).expect("write the manifest .rc");
    let _ = std::fs::remove_file(&obj);
    let candidates: Vec<String> = match std::env::var("WINDRES") {
        Ok(w) if !w.is_empty() => vec![w],
        _ => vec!["windres".into(), "x86_64-w64-mingw32-windres".into()],
    };
    for exe in &candidates {
        let status = std::process::Command::new(exe)
            .current_dir(&dir)
            .args(["--input", "manifest.rc", "--output", "default-manifest.o", "--output-format=coff", "--target=pe-x86-64"])
            .status();
        if let Ok(s) = status {
            if s.success() && obj.exists() {
                println!("cargo:rustc-link-arg-bin={bin}=-B{}", dir.display());
                return;
            }
        }
    }
    panic!("windres was not found (tried {candidates:?}): put MinGW-w64's bin folder on PATH or set WINDRES; {bin}.exe needs its manifest");
}
