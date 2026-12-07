//! Incorpora l'icona di OxideEngine (`assets/brand/oxide.ico`) nell'eseguibile
//! dell'editor come risorsa 1: la usano Esplora risorse, la barra delle
//! applicazioni e GPUI, che la carica per le sue finestre. La risorsa 2 è
//! l'icona dei file di progetto (`assets/brand/oxideprj.ico`): l'associazione
//! di `.oxideprj` la indica come `oxide_editor.exe,-2`.
//!
//! Il `.rc` si compila con `rc.exe` del Windows SDK, cercato come fa il
//! packaging (`oxide_build::package::resources::find_rc`): `OXIDE_RC`, il PATH,
//! poi il Windows 10/11 SDK più recente. Senza `rc.exe` l'editor si compila lo
//! stesso, solo senza icona.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    library_versions();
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
        println!("cargo:warning=icona dell'editor non incorporata: {err}");
    }
}

fn embed_icon(icon: &Path, project_icon: &Path) -> Result<(), String> {
    let rc = find_rc().ok_or("rc.exe non trovato (installa il Windows SDK o imposta OXIDE_RC)")?;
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
            "rc.exe è fallito: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    // Il linker MSVC accetta il .res come un qualunque input.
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

/// La cartella di questo crate, letta quando lo script gira, non quando si compila: con una build-dir condivisa
/// lo script può arrivare già compilato da un'altra copia dei sorgenti.
fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo imposta CARGO_MANIFEST_DIR"))
}

/// Le versioni di Bevy e GPUI per la finestra About, lette dal `Cargo.lock`
/// del workspace (l'editor non dipende da Bevy: è il gioco a usarlo).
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
