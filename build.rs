// Machine-local extensions (`src/features/local/`, not published) are compiled in when present
// (see `src/features/ext.rs`). AROOT_PUBLIC_BUILD=1 builds without them, as published.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(aroot_local)");
    println!("cargo:rerun-if-changed=src/features/local");
    println!("cargo:rerun-if-env-changed=AROOT_PUBLIC_BUILD");
    if std::path::Path::new("src/features/local/mod.rs").exists() && std::env::var_os("AROOT_PUBLIC_BUILD").is_none() {
        println!("cargo:rustc-cfg=aroot_local");
    }
}
