//! Risorse Windows dell'eseguibile: icona, `VERSIONINFO` e manifest.
//!
//! Generiamo noi il `.rc` e lo compiliamo con `rc.exe` del Windows SDK. Il
//! `.res` risultante va al linker come input (`-C link-arg=risorse.res`).
//! Crate come `winresource` o `embed-resource` fanno la stessa cosa ma da uno
//! script di build del gioco, e noi non vogliamo toccare il gioco.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use super::config::ProductInfo;

/// Il manifest: DPI per-monitor v2, percorsi lunghi, UTF-8 come code page
/// ANSI, controlli comuni v6 (per finestre di dialogo moderne) e nessuna
/// richiesta di privilegi.
pub fn manifest_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 e 11 -->
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </windowsSettings>
  </application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#
}

/// Il sorgente `.rc`. I percorsi sono relativi alla cartella del `.rc`.
pub fn rc_source(info: &ProductInfo, icon: Option<&str>, manifest: &str) -> String {
    let [a, b, c, d] = info.version_parts();
    let mut rc = String::new();
    // UTF-8: nomi con accenti finiscono giusti nei metadati.
    rc.push_str("#pragma code_page(65001)\n\n");
    if let Some(icon) = icon {
        // L'icona con l'ID più basso è quella che Esplora risorse mostra.
        let _ = writeln!(rc, "1 ICON \"{}\"", escape(icon));
    }
    // 24 = RT_MANIFEST, 1 = CREATEPROCESS_MANIFEST_RESOURCE_ID.
    let _ = writeln!(rc, "1 24 \"{}\"\n", escape(manifest));
    let _ = writeln!(rc, "1 VERSIONINFO");
    let _ = writeln!(rc, "FILEVERSION {a},{b},{c},{d}");
    let _ = writeln!(rc, "PRODUCTVERSION {a},{b},{c},{d}");
    rc.push_str("FILEFLAGSMASK 0x3fL\nFILEFLAGS 0x0L\nFILEOS 0x40004L\nFILETYPE 0x1L\nFILESUBTYPE 0x0L\n");
    rc.push_str("BEGIN\n  BLOCK \"StringFileInfo\"\n  BEGIN\n    BLOCK \"040904b0\"\n    BEGIN\n");
    let exe = format!("{}.exe", info.executable);
    let fields = [
        ("CompanyName", info.publisher.as_str()),
        ("FileDescription", info.description.as_str()),
        ("FileVersion", info.version.as_str()),
        ("InternalName", info.executable.as_str()),
        ("LegalCopyright", info.copyright.as_str()),
        ("OriginalFilename", exe.as_str()),
        ("ProductName", info.name.as_str()),
        ("ProductVersion", info.version.as_str()),
    ];
    for (key, value) in fields {
        if !value.is_empty() {
            let _ = writeln!(rc, "      VALUE \"{key}\", \"{}\"", escape(value));
        }
    }
    rc.push_str("    END\n  END\n  BLOCK \"VarFileInfo\"\n  BEGIN\n    VALUE \"Translation\", 0x409, 1200\n  END\nEND\n");
    rc
}

/// Nelle stringhe `.rc` le virgolette si raddoppiano e `\` è un escape.
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\"\"")
}

/// Scrive `.rc`, manifest e icona in `work_dir` e li compila in un `.res`.
pub fn compile(info: &ProductInfo, work_dir: &Path) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(work_dir)?;
    std::fs::write(work_dir.join("app.manifest"), manifest_xml())?;
    let icon = match &info.icon {
        Some(path) => {
            check_icon(path)?;
            std::fs::copy(path, work_dir.join("app.ico"))
                .with_context(|| format!("cannot copy the icon {}", path.display()))?;
            Some("app.ico")
        }
        None => None,
    };
    let rc_path = work_dir.join("app.rc");
    std::fs::write(&rc_path, rc_source(info, icon, "app.manifest"))?;
    let res_path = work_dir.join("app.res");
    let rc = find_rc()?;
    let mut command = Command::new(&rc);
    oxide_devloop::cargo::no_console_window(&mut command);
    let output = command
        .current_dir(work_dir)
        .args(["/nologo", "/fo", "app.res", "app.rc"])
        .output()
        .with_context(|| format!("cannot start {}", rc.display()))?;
    if !output.status.success() {
        bail!(
            "rc.exe failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(res_path)
}

/// Controllo minimo: rc.exe dà errori poco chiari su file che non sono `.ico`.
fn check_icon(path: &Path) -> anyhow::Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read the icon {}", path.display()))?;
    // ICONDIR: reserved = 0, type = 1 (icona), count > 0.
    if bytes.len() < 6 || bytes[0..4] != [0, 0, 1, 0] || u16::from_le_bytes([bytes[4], bytes[5]]) == 0 {
        bail!("{} is not a valid .ico file", path.display());
    }
    Ok(())
}

/// Trova `rc.exe`: `OXIDE_RC`, poi il PATH (prompt di Visual Studio), poi la
/// versione più recente del Windows 10/11 SDK.
pub fn find_rc() -> anyhow::Result<PathBuf> {
    if let Some(path) = std::env::var_os("OXIDE_RC") {
        return Ok(PathBuf::from(path));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Ok(candidate);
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
            let Some(version) = parse_sdk_version(&name) else { continue };
            let candidate = entry.path().join("x64").join("rc.exe");
            if candidate.is_file() && best.as_ref().is_none_or(|(v, _)| version > *v) {
                best = Some((version, candidate));
            }
        }
    }
    best.map(|(_, path)| path).context(
        "rc.exe non trovato: installa il Windows SDK (componente di Visual Studio) \
         oppure indica il percorso con OXIDE_RC",
    )
}

fn parse_sdk_version(name: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = name.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() == 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::config::ProductConfig;

    fn info() -> ProductInfo {
        let config = ProductConfig {
            name: Some("Gioco \"Bello\"".into()),
            publisher: Some("Città".into()),
            version: Some("1.2.3".into()),
            ..Default::default()
        };
        ProductInfo::resolve(&config, Path::new("."), "gioco", "0.1.0")
    }

    #[test]
    fn rc_contiene_versione_e_stringhe() {
        let rc = rc_source(&info(), Some("app.ico"), "app.manifest");
        assert!(rc.contains("FILEVERSION 1,2,3,0"));
        assert!(rc.contains("VALUE \"ProductName\", \"Gioco \"\"Bello\"\"\""));
        assert!(rc.contains("VALUE \"CompanyName\", \"Città\""));
        assert!(rc.contains("1 ICON \"app.ico\""));
        assert!(rc.contains("1 24 \"app.manifest\""));
    }

    #[test]
    fn versioni_sdk() {
        assert_eq!(parse_sdk_version("10.0.26100.0"), Some(vec![10, 0, 26100, 0]));
        assert_eq!(parse_sdk_version("arm64"), None);
    }

    #[test]
    fn manifest_ha_dpi_e_long_path() {
        let xml = manifest_xml();
        assert!(xml.contains("PerMonitorV2"));
        assert!(xml.contains("<longPathAware"));
    }
}
