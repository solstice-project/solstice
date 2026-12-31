//! Build the small C bridge for Apple's block-based vmnet callbacks.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/os/macos/vmnet.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    // Another host building for macOS (a `cargo check` of the target, say) has no Apple SDK to
    // compile the bridge with: it is left out, and a link fails naming its functions.
    if !std::env::var("HOST").is_ok_and(|h| h.contains("apple")) {
        println!("cargo:warning=building for macOS on another host: the vmnet bridge is left out (the program will not link)");
        return;
    }
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let object = format!("{out}/vmnet.o");
    let archive = format!("{out}/libsolstice_vmnet.a");
    // The target's architecture, not the host's: an Intel Mac also builds for Apple silicon.
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        _ => "x86_64",
    };
    let compiled = Command::new("clang")
        .args(["-arch", arch, "-fblocks", "-std=c11", "-Wall", "-Wextra", "-c", "src/os/macos/vmnet.c", "-o", &object])
        .status()
        .expect("clang is required for macOS vmnet");
    assert!(compiled.success(), "compiling macOS vmnet bridge failed");
    let archived = Command::new("ar").args(["rcs", &archive, &object]).status().expect("ar");
    assert!(archived.success(), "archiving macOS vmnet bridge failed");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=solstice_vmnet");
    println!("cargo:rustc-link-lib=framework=vmnet");
}
