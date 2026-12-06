// Machine-local extensions (`src/features/local/`, not published) are compiled in when present
// (see `src/features/ext.rs`). AROOT_PUBLIC_BUILD=1 builds without them, as published.
// Developer tooling (off-screen renders, glass benches, menu tests: `cfg(aroot_dev)`) is in every
// build except the published one, so the release exe carries only what users run.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(aroot_local)");
    println!("cargo:rustc-check-cfg=cfg(aroot_dev)");
    println!("cargo:rerun-if-changed=src/features/local");
    println!("cargo:rerun-if-env-changed=AROOT_PUBLIC_BUILD");
    let public = std::env::var_os("AROOT_PUBLIC_BUILD").is_some();
    if std::path::Path::new("src/features/local/mod.rs").exists() && !public {
        println!("cargo:rustc-cfg=aroot_local");
    }
    if !public {
        println!("cargo:rustc-cfg=aroot_dev");
    }
}
