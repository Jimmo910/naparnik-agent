//! Build facts for `naparnik --version`: the target triple and, when the release workflow sets
//! `NAPARNIK_RELEASE_VERSION` and `NAPARNIK_BUILD_COMMIT`, the version of the release (as
//! `naparnik_api::VERSION`) and the short commit. Also sets the stack reserve for naparnik.exe.
//!
//! Checked against the Cargo book (doc.rust-lang.org/cargo/reference/build-scripts.html and
//! environment-variables.html, 2026-12-18): `TARGET` is set by Cargo for build scripts only;
//! `cargo::rustc-env=VAR=VALUE` passes a value to `env!`/`option_env!` of the crate (the `cargo::`
//! form needs Cargo 1.77+); once any `rerun-if-*` line is printed, the script reruns only when one of
//! them changes, so `build.rs` itself is listed too.

#[path = "src/version_format.rs"]
mod version_format;

// Nested async calls in the dialogue can exhaust the default main thread stack.
// Select the target even when cross-compiling the Windows release on Linux.
fn windows_stack_reserve() {
    const STACK_BYTES: u32 = 8 * 1024 * 1024;
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let option = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => "/STACK:",
        Ok("gnu") => "-Wl,--stack,",
        _ => return,
    };
    println!("cargo::rustc-link-arg-bin=naparnik={option}{STACK_BYTES}");
}

fn main() {
    windows_stack_reserve();
    println!("cargo::rustc-check-cfg=cfg(hosted_ci)");
    println!("cargo::rerun-if-env-changed=GITHUB_ACTIONS");
    if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
        println!("cargo::rustc-cfg=hosted_ci");
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/version_format.rs");
    println!("cargo::rerun-if-env-changed=NAPARNIK_BUILD_COMMIT");
    println!("cargo::rerun-if-env-changed=NAPARNIK_RELEASE_VERSION");
    let target = std::env::var("TARGET").unwrap_or_else(|_| String::from("unknown"));
    println!("cargo::rustc-env=NAPARNIK_BUILD_TARGET={target}");
    // Only a plain commit id (maybe with `-dirty`) is passed on: it ends up in a single output line.
    let raw = std::env::var("NAPARNIK_BUILD_COMMIT").unwrap_or_default();
    let commit = version_format::clean_commit(&raw);
    println!("cargo::rustc-env=NAPARNIK_BUILD_COMMIT_CLEAN={commit}");
    let version = std::env::var("NAPARNIK_RELEASE_VERSION")
        .or_else(|_| std::env::var("CARGO_PKG_VERSION"))
        .unwrap_or_default();
    let line = version_format::format_version(&version, Some(commit), &target);
    println!("cargo::rustc-env=NAPARNIK_BUILD_VERSION={line}");
}
