//! Packaging Windows di un gioco Oxide.
//!
//! [`package`] produce, in `<out>`:
//!
//! ```text
//! <Nome>-<versione>-win64/            cartella di distribuzione
//!     <Nome>.exe                      senza console, con icona, versione, manifest
//!     assets/                         dall'AssetPackager
//!     THIRD_PARTY_LICENSES.txt
//! <Nome>-<versione>-win64.zip         la stessa cartella, compressa
//! <Nome>-<versione>-win64-symbols/    .pdb per simbolizzare i crash report (non si distribuisce)
//! package-report.json                 misure e verifiche
//! ```
//!
//! Il gioco non va modificato: sottosistema GUI, CRT statico e risorse si
//! applicano dall'esterno (vedi [`cargo`] e [`resources`]). Il log su file e
//! il report dei panic invece stanno nel runtime (`oxide_runtime::diagnostics`),
//! perché devono funzionare dentro il processo del gioco.
//!
//! # Installer e firma (solo design, non implementati)
//!
//! - **Firma**: `signtool sign /fd sha256 /tr <server RFC 3161> /td sha256` sul
//!   `.exe` dopo la copia nella cartella di distribuzione e prima dello zip.
//!   Il certificato (EV o Azure Trusted Signing) non deve stare nel repo: si
//!   passa per thumbprint o tramite il servizio di firma, e la firma va fatta
//!   anche sull'installer. Senza firma SmartScreen avvisa al primo avvio.
//! - **Installer**: la cartella di distribuzione è già autosufficiente (niente
//!   redistributable da installare, vedi [`dlls`]), quindi basta un installer
//!   che copi file e crei collegamenti: MSIX per lo Store e per aggiornamenti
//!   puliti, oppure Inno Setup/WiX per un `setup.exe` classico. Installazione
//!   per utente (`%LOCALAPPDATA%\Programs`) per non chiedere privilegi. Il
//!   nome prodotto, l'editore e la versione arrivano dalla stessa
//!   [`config::ProductInfo`] usata per le risorse dell'eseguibile.
//! - Steam ed Epic distribuiscono direttamente la cartella: lì serve solo lo zip.

pub mod archive;
pub mod assets;
pub mod cancel;
pub mod cargo;
pub mod config;
pub mod dlls;
pub mod licenses;
pub mod resources;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Context;
use serde::Serialize;

pub use assets::{AssetContext, AssetPackager, AssetReport, CopyDirPackager};
pub use cancel::{Cancel, Canceled};
pub use config::{PackageConfig, ProductInfo};

pub const LICENSES_FILE: &str = "THIRD_PARTY_LICENSES.txt";
pub const REPORT_FILE: &str = "package-report.json";

pub struct PackageOptions {
    /// `Cargo.toml` del gioco.
    pub manifest: PathBuf,
    /// Cartella di output. Default: `<target>/package`.
    pub out_dir: Option<PathBuf>,
    pub zip: bool,
    /// Profilo cargo della build. Default: [`cargo::PROFILE`] (`dist`).
    pub profile: String,
    /// Il sistema asset. Default: [`CopyDirPackager`] sulla cartella indicata
    /// in configurazione. Qui la Fase 2 passa il packager dell'asset database.
    pub assets: Option<Box<dyn AssetPackager>>,
    /// Riceve i passi del packaging e il testo degli errori e avvisi del
    /// compilatore. Default: stderr. L'editor può mostrarli nella sua UI.
    pub progress: Option<Box<dyn Fn(&str)>>,
    /// Riceve l'avanzamento di cargo. Default: stderr.
    pub on_cargo: Option<Box<dyn Fn(cargo::CargoOutput)>>,
    /// Per fermarlo da un altro thread: finisce con l'errore [`Canceled`].
    pub cancel: Cancel,
}

impl PackageOptions {
    /// Opzioni di default per il gioco con questo `Cargo.toml`.
    pub fn new(manifest: impl Into<PathBuf>) -> Self {
        Self { manifest: manifest.into(), out_dir: None, zip: true, profile: cargo::PROFILE.to_owned(), assets: None, progress: None, on_cargo: None, cancel: Cancel::default() }
    }
}

#[derive(Debug, Serialize)]
pub struct PackageReport {
    pub product: ProductInfo,
    pub dist_dir: PathBuf,
    pub executable: PathBuf,
    pub zip: Option<PathBuf>,
    pub symbols: Option<PathBuf>,
    pub sizes: Sizes,
    pub timings: Timings,
    pub warnings_count: usize,
    pub diagnostics: Vec<cargo::Diagnostic>,
    pub assets: AssetReport,
    pub licenses: licenses::LicenseReport,
    pub dlls: dlls::DllReport,
}

#[derive(Debug, Default, Serialize)]
pub struct Sizes {
    pub executable: u64,
    pub dist_dir: u64,
    pub zip: Option<u64>,
    pub pdb: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
pub struct Timings {
    /// Secondi della sola `cargo rustc`.
    pub cargo_build_s: f64,
    /// Secondi dell'intero packaging.
    pub total_s: f64,
}

/// Ciò che il packaging sta scrivendo: se lo si ferma non resta a metà.
struct Unfinished<'a> {
    cancel: &'a Cancel,
    dist_dir: PathBuf,
    zip: PathBuf,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if self.cancel.requested() {
            let _ = std::fs::remove_dir_all(&self.dist_dir);
            let _ = std::fs::remove_file(&self.zip);
        }
    }
}

pub fn package(options: PackageOptions) -> anyhow::Result<PackageReport> {
    let start = Instant::now();
    let progress = options.progress.unwrap_or_else(|| Box::new(|msg: &str| eprintln!("{msg}")));
    let cancel = options.cancel;
    let step = |what: &str| {
        progress(&format!("[oxide-package] {what}"));
        cancel.check()
    };
    let game = cargo::GamePackage::locate(&options.manifest)?;
    let config = PackageConfig::load_or_default(&game.dir)?;
    let product = ProductInfo::resolve(&config.product, &game.dir, &game.name, &game.version);
    let binary = game.pick_binary(config.build.binary.as_deref())?;

    let out_dir = options.out_dir.clone().unwrap_or_else(|| game.target_dir.join("package"));
    let bundle = product.bundle_name();
    let work_dir = game.target_dir.join(cargo::TARGET).join("oxide-package").join(&bundle);
    std::fs::create_dir_all(&out_dir)?;

    step(&format!("resources of {} ({})", product.name, product.version))?;
    let res = resources::compile(&product, &work_dir)?;

    step(&format!("building {}/{binary}", game.name))?;
    let build = cargo::build(&cargo::BuildRequest {
        package: &game,
        binary: &binary,
        features: &config.build.features,
        profile: &options.profile,
        on_cargo: options.on_cargo.as_deref(),
        cancel: &cancel,
        on_diagnostic: &|rendered: &str| progress(rendered.trim_end()),
        link_args: vec![
            // Applicazione GUI: Windows non apre una console. Il punto di
            // ingresso resta quello del CRT che chiama `main`.
            "/SUBSYSTEM:WINDOWS".into(),
            "/ENTRY:mainCRTStartup".into(),
            // Il manifest è già nelle risorse: il linker non ne generi un altro.
            "/MANIFEST:NO".into(),
            res.display().to_string(),
        ],
    })?;

    step("distribution folder")?;
    let dist_dir = out_dir.join(&bundle);
    let zip_path = out_dir.join(format!("{bundle}.zip"));
    let unfinished = Unfinished { cancel: &cancel, dist_dir: dist_dir.clone(), zip: zip_path.clone() };
    if dist_dir.exists() {
        std::fs::remove_dir_all(&dist_dir).with_context(|| format!("cleaning {}", dist_dir.display()))?;
    }
    std::fs::create_dir_all(&dist_dir)?;
    let exe = dist_dir.join(format!("{}.exe", product.executable));
    std::fs::copy(&build.executable, &exe)?;

    let assets = options.assets.unwrap_or_else(|| {
        let source = config.build.assets.clone().unwrap_or_else(|| "assets".into());
        Box::new(CopyDirPackager { source, ..Default::default() })
    });
    step(&format!("assets ({})", assets.name()))?;
    let asset_report = assets.package(&AssetContext { game_dir: &game.dir, dist_dir: &dist_dir, product: &product })?;

    step("third-party licenses")?;
    let licenses = licenses::write_third_party(&game, &product.name, &dist_dir.join(LICENSES_FILE))?;

    let symbols = match &build.pdb {
        Some(pdb) => {
            let dir = out_dir.join(format!("{bundle}-symbols"));
            std::fs::create_dir_all(&dir)?;
            // Il nome del .pdb resta quello registrato nell'eseguibile, perché
            // i debugger lo cercano con quel nome.
            let dest = dir.join(pdb.file_name().unwrap());
            std::fs::copy(pdb, &dest)?;
            Some(dest)
        }
        None => None,
    };

    step("checking the DLLs")?;
    let dlls = dlls::check(&exe)?;

    let mut sizes = Sizes {
        executable: std::fs::metadata(&exe)?.len(),
        dist_dir: dir_size(&dist_dir)?,
        pdb: symbols.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()),
        zip: None,
    };
    let zip = if options.zip {
        step("zip")?;
        sizes.zip = Some(archive::zip_dir(&dist_dir, &zip_path, &cancel)?);
        Some(zip_path)
    } else {
        None
    };

    cancel.check()?;
    // Da qui è finito: un annulla arrivato tardi non cancella niente.
    std::mem::forget(unfinished);

    let report = PackageReport {
        product,
        executable: exe,
        dist_dir,
        zip,
        symbols,
        sizes,
        timings: Timings { cargo_build_s: build.duration.as_secs_f64(), total_s: start.elapsed().as_secs_f64() },
        warnings_count: build.diagnostics.iter().filter(|d| d.level == "warning").count(),
        diagnostics: build.diagnostics,
        assets: asset_report,
        licenses,
        dlls,
    };
    std::fs::write(out_dir.join(REPORT_FILE), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

fn dir_size(dir: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        total += if meta.is_dir() { dir_size(&entry.path())? } else { meta.len() };
    }
    Ok(total)
}
