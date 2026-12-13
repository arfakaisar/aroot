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

fn exe_manifest() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <assemblyIdentity version="0.0.0.0" name="{PACKAGE_NAME}"/>
  <msix xmlns="urn:schemas-microsoft-com:msix.v1" publisher="{PUBLISHER}" packageName="{PACKAGE_NAME}" applicationId="{APP_ID}"/>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings xmlns:ws2="http://schemas.microsoft.com/SMI/2016/WindowsSettings">
      <ws2:longPathAware>true</ws2:longPathAware>
    </windowsSettings>
  </application>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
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

/// Write the manifest and link it in as resource 1 (RT_MANIFEST) of the helper exe.
fn embed_manifest() {
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = out.join("helper.exe.manifest");
    std::fs::write(&manifest, exe_manifest()).expect("write the exe manifest");
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        println!("cargo:rustc-link-arg-bin={HELPER}=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin={HELPER}=/MANIFESTINPUT:{}", manifest.display());
        return;
    }
    // GNU: windres (binutils, part of every MinGW-w64 toolchain) turns a one-line .rc into a COFF
    // object. gcc links MinGW's own `default-manifest.o` (asInvoker, longPathAware) into every
    // exe, and two manifests do not merge; ours is named the same and found first (`-B`), so it
    // takes that one's place (and keeps what it said). Only the helper is linked with `-B`.
    let dir = out.join("helper-manifest");
    std::fs::create_dir_all(&dir).expect("manifest folder");
    let rc = dir.join("manifest.rc");
    let obj = dir.join("default-manifest.o");
    std::fs::write(&rc, "LANGUAGE 9, 1\n1 24 \"../helper.exe.manifest\"\n").expect("write the manifest .rc");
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
                println!("cargo:rustc-link-arg-bin={HELPER}=-B{}", dir.display());
                return;
            }
        }
    }
    panic!("windres was not found (tried {candidates:?}): put MinGW-w64's bin folder on PATH or set WINDRES; {HELPER}.exe needs its manifest for package identity");
}
