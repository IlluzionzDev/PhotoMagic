//! On a Mac, ONNX Runtime asks for the version of the system with a function that
//! comes with the C compiler. Rust brings one of its own, but that gets lost when
//! the whole program is optimised at once, as it is for releases.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |name: &str, value: &str| std::env::var(name).is_ok_and(|v| v == value);
    let has_runtime = std::env::var_os("CARGO_FEATURE_RUNTIME").is_some();
    if !has_runtime || !is("CARGO_CFG_TARGET_OS", "macos") {
        return;
    }
    let answer = Command::new("cc").arg("-print-runtime-dir").output();
    let folder = answer.ok().and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default();
    let folder = std::path::Path::new(folder.trim());
    if folder.join("libclang_rt.osx.a").is_file() {
        println!("cargo:rustc-link-search=native={}", folder.display());
        println!("cargo:rustc-link-lib=static:-bundle=clang_rt.osx");
    }
}
