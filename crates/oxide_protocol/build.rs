//! Computes the protocol version: the fingerprint of `src` (see
//! `src/fingerprint.rs`).

#[path = "src/fingerprint.rs"]
#[allow(dead_code)]
mod fingerprint;

fn main() {
    println!("cargo:rerun-if-changed=src");
    // Read when the script runs, not baked in when it is compiled: worktrees
    // that share a build dir reuse the same compiled script.
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let src = std::path::Path::new(&manifest).join("src");
    let version = fingerprint::source_fingerprint(&src).expect("cannot read the oxide_protocol sources");
    println!("cargo:rustc-env=OXIDE_PROTOCOL_FINGERPRINT={version}");
}
