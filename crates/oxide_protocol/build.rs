//! Computes the protocol version: the fingerprint of `src` (see
//! `src/fingerprint.rs`).

#[path = "src/fingerprint.rs"]
#[allow(dead_code)]
mod fingerprint;

fn main() {
    println!("cargo:rerun-if-changed=src");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let version = fingerprint::source_fingerprint(&src).expect("cannot read the oxide_protocol sources");
    println!("cargo:rustc-env=OXIDE_PROTOCOL_FINGERPRINT={version}");
}
