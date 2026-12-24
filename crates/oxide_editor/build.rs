//! Embeds the OxideEngine icon (`assets/brand/oxide.ico`) in the editor
//! executable as resource 1: File Explorer, the taskbar and GPUI (which loads
//! it for its windows) use it. Resource 2 is the icon of the project files
//! (`assets/brand/oxideprj.ico`): the `.oxideprj` association refers to it as
//! `oxide_editor.exe,-2`.
//!
//! The `.rc` is compiled with the Windows SDK `rc.exe`, found the way
//! packaging does (`oxide_build::package::resources::find_rc`): `OXIDE_RC`, the
//! PATH, then the latest Windows 10/11 SDK. Without `rc.exe` the editor still
//! builds, just without an icon.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    library_versions();
    changelog_media();
    let icon = manifest_dir().join("assets").join("brand").join("oxide.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let project_icon = manifest_dir().join("assets").join("brand").join("oxideprj.ico");
    println!("cargo:rerun-if-changed={}", project_icon.display());
    println!("cargo:rerun-if-env-changed=OXIDE_RC");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    if let Err(err) = embed_icon(&icon, &project_icon) {
        println!("cargo:warning=editor icon not embedded: {err}");
    }
}

/// Embeds the pictures and the clips of `assets/changelog`: `MEDIA`, by name.
fn changelog_media() {
    let folder = manifest_dir().join("assets").join("changelog");
    println!("cargo:rerun-if-changed={}", folder.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    files.retain(|file| file.extension().is_some_and(|extension| extension != "toml"));
    files.sort();
    let mut table = String::from("pub const MEDIA: &[(&str, &[u8])] = &[\n");
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        table.push_str(&format!("    ({name:?}, include_bytes!({:?})),\n", file.display().to_string()));
    }
    table.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("changelog_media.rs");
    std::fs::write(&out, table).expect("cannot write the table of the changelog media");
}

fn embed_icon(icon: &Path, project_icon: &Path) -> Result<(), String> {
    let rc = find_rc().ok_or("rc.exe not found (install the Windows SDK or set OXIDE_RC)")?;
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(|err| err.to_string())?);
    let script = out.join("editor.rc");
    let res = out.join("editor.res");
    let path = |icon: &Path| icon.display().to_string().replace('\\', "\\\\");
    std::fs::write(&script, format!("1 ICON \"{}\"\n2 ICON \"{}\"\n", path(icon), path(project_icon))).map_err(|err| err.to_string())?;
    let output = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .output()
        .map_err(|err| format!("{}: {err}", rc.display()))?;
    if !output.status.success() {
        return Err(format!(
            "rc.exe failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    // The MSVC linker accepts the .res like any other input.
    println!("cargo:rustc-link-arg-bins={}", res.display());
    Ok(())
}

fn find_rc() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("OXIDE_RC") {
        return Some(PathBuf::from(path));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let roots = [std::env::var_os("ProgramFiles(x86)"), std::env::var_os("ProgramFiles")];
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in roots.into_iter().flatten() {
        let bin = PathBuf::from(root).join("Windows Kits").join("10").join("bin");
        let Ok(entries) = std::fs::read_dir(&bin) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let version: Option<Vec<u32>> = name.split('.').map(|part| part.parse().ok()).collect();
            let Some(version) = version.filter(|parts| parts.len() == 4) else { continue };
            let candidate = entry.path().join("x64").join("rc.exe");
            if candidate.is_file() && best.as_ref().is_none_or(|(v, _)| version > *v) {
                best = Some((version, candidate));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// The folder of this crate, read when the script runs, not when it is compiled: with a shared build dir
/// the script may arrive already compiled from another copy of the sources.
fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"))
}

/// The Bevy and GPUI versions for the About window, read from the workspace
/// `Cargo.lock` (the editor does not depend on Bevy: the game uses it).
fn library_versions() {
    let lock = manifest_dir().join("..").join("..").join("Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock.display());
    let text = std::fs::read_to_string(&lock).unwrap_or_default();
    let version_of = |name: &str| -> String {
        let header = format!("name = \"{name}\"\nversion = \"");
        text.replace("\r\n", "\n")
            .split("[[package]]\n")
            .find_map(|block| block.strip_prefix(&header).and_then(|rest| rest.split('"').next()).map(str::to_owned))
            .unwrap_or_else(|| "?".to_owned())
    };
    println!("cargo:rustc-env=OXIDE_BEVY_VERSION={}", version_of("bevy"));
    println!("cargo:rustc-env=OXIDE_GPUI_VERSION={}", version_of("gpui-pre"));
    println!("cargo:rustc-env=OXIDE_GPUI_COMPONENT_VERSION={}", version_of("gpui-component"));
}
