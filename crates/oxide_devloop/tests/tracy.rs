//! The Tracy program in the setup must be the one of the client that games link: with
//! another version of the protocol it refuses them.

use std::path::Path;

#[test]
fn the_tracy_of_the_setup_is_the_one_games_are_built_with() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap_or_else(|error| panic!("{file}: {error}"));
    let tracy: serde_json::Value = serde_json::from_str(&read("tools/release/tracy/tracy.json")).unwrap();
    let lock = read("Cargo.lock").replace("\r\n", "\n");
    let client = lock.split("name = \"tracy-client-sys\"\nversion = \"").nth(1).and_then(|rest| rest.split('"').next()).unwrap();
    assert_eq!(tracy["client"], client, "Bevy brings another Tracy: update tools/release/tracy/tracy.json (tools/release/tracy.ps1 says how)");
    // Pinned, or the project of a game, whose lock file is its own, takes a later one.
    let pin = format!("tracy-client-sys = {{ version = \"={client}\"");
    assert!(read("Cargo.toml").contains(&pin), "no `{pin}` in the root Cargo.toml");
    let version = tracy["version"].as_str().unwrap();
    assert!(tracy["url"].as_str().unwrap().ends_with(&format!("/v{version}/windows-{version}.zip")));
    assert_eq!(tracy["sha256"].as_str().unwrap().len(), 64);
}
