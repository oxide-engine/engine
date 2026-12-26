//! Windows packaging of an Oxide game.
//!
//! [`package`] produces, in `<out>`:
//!
//! ```text
//! <Name>-<version>-win64/             distribution folder
//!     <Name>.exe                      no console, with icon, version, manifest
//!     assets/                         from the AssetPackager
//!     THIRD_PARTY_LICENSES.txt
//! <Name>-<version>-win64.zip          the same folder, compressed
//! <Name>-<version>-win64-symbols/     .pdb to symbolize crash reports (not distributed)
//! package-report.json                 measurements and checks
//! ```
//!
//! The game does not need to be modified: GUI subsystem, static CRT and resources are
//! applied from the outside (see [`cargo`] and [`resources`]). The file log and
//! the panic report instead live in the runtime (`oxide_runtime::diagnostics`),
//! because they must work inside the game process.
//!
//! # Installer and signing (design only, not implemented)
//!
//! - **Signing**: `signtool sign /fd sha256 /tr <RFC 3161 server> /td sha256` on the
//!   `.exe` after the copy into the distribution folder and before the zip.
//!   The certificate (EV or Azure Trusted Signing) must not be in the repo: it is
//!   passed by thumbprint or through the signing service, and the installer
//!   must be signed too. Without a signature SmartScreen warns at first launch.
//! - **Installer**: the distribution folder is already self-sufficient (no
//!   redistributable to install, see [`dlls`]), so an installer that
//!   copies files and creates shortcuts is enough: MSIX for the Store and for clean
//!   updates, or Inno Setup/WiX for a classic `setup.exe`. Per-user
//!   install (`%LOCALAPPDATA%\Programs`) so as not to ask for privileges. The
//!   product name, the publisher and the version come from the same
//!   [`config::ProductInfo`] used for the executable resources.
//! - Steam and Epic distribute the folder directly: there only the zip is needed.

pub mod archive;
pub mod assets;
pub mod cancel;
pub mod cargo;
pub mod config;
pub mod dlls;
pub mod icon;
pub mod licenses;
pub mod paths;
pub mod resources;
pub mod server;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Context;
use serde::Serialize;

pub use assets::{AssetContext, AssetPackager, AssetReport, CopyDirPackager};
pub use cancel::{Cancel, Canceled};
pub use config::ProductInfo;
pub use server::Kind;

pub const LICENSES_FILE: &str = "THIRD_PARTY_LICENSES.txt";
pub const REPORT_FILE: &str = "package-report.json";

pub struct PackageOptions {
    /// `Cargo.toml` of the game.
    pub manifest: PathBuf,
    /// The project of the game: its name, icon and version, and what to build. Without it,
    /// everything comes from the `Cargo.toml`.
    pub project: Option<oxide_project::Project>,
    /// The game, or a dedicated server.
    pub kind: Kind,
    /// Output folder. Default: `<target>/package`.
    pub out_dir: Option<PathBuf>,
    pub zip: bool,
    /// Cargo profile of the build. Default: [`cargo::PROFILE`] (`dist`).
    pub profile: String,
    /// The asset system. Default: [`CopyDirPackager`] on the `assets` folder of the game.
    pub assets: Option<Box<dyn AssetPackager>>,
    /// Receives the packaging steps and the text of the compiler errors and
    /// warnings. Default: stderr. The editor can show them in its UI.
    pub progress: Option<Box<dyn Fn(&str)>>,
    /// Receives cargo's progress. Default: stderr.
    pub on_cargo: Option<Box<dyn Fn(cargo::CargoOutput)>>,
    /// To stop it from another thread: it ends with the error [`Canceled`].
    pub cancel: Cancel,
}

impl PackageOptions {
    /// Default options for the game with this `Cargo.toml`.
    pub fn new(manifest: impl Into<PathBuf>) -> Self {
        Self { manifest: manifest.into(), project: None, kind: Kind::Game, out_dir: None, zip: true, profile: cargo::PROFILE.to_owned(), assets: None, progress: None, on_cargo: None, cancel: Cancel::default() }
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
    pub kind: Kind,
    /// Of a program for Windows.
    pub dlls: Option<dlls::DllReport>,
    /// Of a program for Linux: the libraries it wants on the machine.
    pub libraries: Vec<String>,
    /// The personal folder of whoever made the package, if the game contains it.
    pub personal_paths: paths::PersonalPaths,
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
    /// Seconds of `cargo rustc` alone.
    pub cargo_build_s: f64,
    /// Seconds of the whole packaging.
    pub total_s: f64,
}

/// What the packaging is writing: if it is stopped nothing is left half done.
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
    let kind = options.kind;
    let product = kind.product(ProductInfo::resolve(options.project.as_ref(), &game.name, &game.version));
    let build_options = options.project.map(|project| project.config.package).unwrap_or_default();
    let binary = game.pick_binary(build_options.binary.as_deref())?;

    let out_dir = options.out_dir.clone().unwrap_or_else(|| game.target_dir.join("package"));
    let bundle = product.bundle_of(kind);
    let work_dir = game.target_dir.join(kind.target()).join("oxide-package").join(&bundle);
    std::fs::create_dir_all(&out_dir)?;

    let mut link_args = Vec::new();
    let mut cargo_options = Vec::new();
    if kind == Kind::ServerLinux {
        step("tools for Linux")?;
        server::prepare_linux(&game, &|what| progress(&format!("[oxide-package] {what}")))?;
        cargo_options = server::missing_libraries(&game, &work_dir)?;
    } else {
        step(&format!("resources of {} ({})", product.name, product.version))?;
        let res = resources::compile(&product, &work_dir)?;
        if kind == Kind::Game {
            // GUI application: Windows does not open a console. The entry
            // point stays the CRT one that calls `main`.
            link_args.extend(["/SUBSYSTEM:WINDOWS".to_owned(), "/ENTRY:mainCRTStartup".to_owned()]);
        }
        link_args.extend([
            // The manifest is already in the resources: the linker must not generate another.
            "/MANIFEST:NO".to_owned(),
            // The name of the symbols file, not the folder it was made in.
            "/PDBALTPATH:%_PDB%".to_owned(),
            res.display().to_string(),
        ]);
    }

    step(&format!("building {}/{binary}", game.name))?;
    let build = cargo::build(&cargo::BuildRequest {
        package: &game,
        kind,
        options: cargo_options,
        binary: &binary,
        features: &build_options.features,
        profile: &options.profile,
        on_cargo: options.on_cargo.as_deref(),
        cancel: &cancel,
        on_diagnostic: &|rendered: &str| progress(rendered.trim_end()),
        link_args,
    })?;

    step("distribution folder")?;
    let dist_dir = out_dir.join(&bundle);
    let zip_path = out_dir.join(format!("{bundle}.zip"));
    let unfinished = Unfinished { cancel: &cancel, dist_dir: dist_dir.clone(), zip: zip_path.clone() };
    if dist_dir.exists() {
        std::fs::remove_dir_all(&dist_dir).with_context(|| format!("cleaning {}", dist_dir.display()))?;
    }
    std::fs::create_dir_all(&dist_dir)?;
    let exe = dist_dir.join(kind.program(&product));
    let symbols_dir = out_dir.join(format!("{bundle}-symbols"));
    let mut symbols = None;
    if kind == Kind::ServerLinux {
        std::fs::create_dir_all(&symbols_dir)?;
        let apart = symbols_dir.join(format!("{}.debug", product.executable));
        server::split_symbols(&build.executable, &exe, &apart)?;
        symbols = Some(apart);
    } else {
        std::fs::copy(&build.executable, &exe)?;
    }
    if kind.is_server() {
        std::fs::write(dist_dir.join("README.txt"), server::readme(kind, &product))?;
    }
    if kind == Kind::ServerLinux {
        std::fs::write(dist_dir.join("Dockerfile"), server::dockerfile(&product))?;
        std::fs::write(dist_dir.join(server::service_file(&product)), server::service(&product))?;
    }

    let assets = options.assets.unwrap_or_else(|| Box::new(CopyDirPackager::default()));
    step(&format!("assets ({})", assets.name()))?;
    let asset_report = assets.package(&AssetContext { game_dir: &game.dir, dist_dir: &dist_dir, product: &product })?;

    step("third-party licenses")?;
    let licenses = licenses::write_third_party(&game, kind.target(), &product.name, &dist_dir.join(LICENSES_FILE))?;

    if let Some(pdb) = &build.pdb {
        std::fs::create_dir_all(&symbols_dir)?;
        // The .pdb name stays the one recorded in the executable, because
        // debuggers look for it by that name.
        let dest = symbols_dir.join(pdb.file_name().unwrap());
        std::fs::copy(pdb, &dest)?;
        symbols = Some(dest);
    }

    step("checking the libraries")?;
    let (dlls, libraries) = match kind {
        Kind::ServerLinux => (None, server::needed_libraries(&exe)?),
        _ => (Some(dlls::check(&exe)?), Vec::new()),
    };
    let personal_paths = paths::check(&exe)?;
    if let Some(first) = &personal_paths.first {
        progress(&format!(
            "warning: the game contains your personal folder in {} places, for example {first}. Look for env!(\"CARGO_MANIFEST_DIR\") or a path written in your code.",
            personal_paths.count
        ));
    }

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
    // From here it is done: a cancel that arrives late deletes nothing.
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
        kind,
        dlls,
        libraries,
        personal_paths,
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
