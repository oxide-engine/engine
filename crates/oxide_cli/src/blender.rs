//! `oxide blender`: the OxideEngine Link add-on for Blender
//! (`oxide_devloop::blender`): the Blender installations, installing the
//! add-on, the zip for Blender's "Install from Disk".

use std::path::{Path, PathBuf};

use anyhow::bail;
use oxide_devloop::blender;
use serde_json::json;

pub struct BlenderArgs<'a> {
    pub positional: &'a [String],
    pub engine: anyhow::Result<PathBuf>,
    pub blender: Option<&'a str>,
    pub out: Option<&'a str>,
    pub json: bool,
}

pub fn run(args: BlenderArgs) -> anyhow::Result<()> {
    let usage = "usage: oxide blender list|install|zip [--blender <blender.exe>] [--out <file.zip>] [--engine <engine folder>] [--json]";
    match args.positional.first().map(String::as_str) {
        Some("list") => list(args.engine.ok().as_deref(), args.json),
        Some("install") => {
            let engine = args.engine?;
            let installation = blender::pick(args.blender.map(Path::new))?;
            let zip = blender::addon_zip(&engine, &blender::temp_zip())?;
            let report = blender::install(&installation, &zip);
            let _ = std::fs::remove_file(&zip);
            let report = report?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{} installed in {} ({})", blender::ADDON_NAME, installation.label(), installation.exe.display());
            }
            Ok(())
        }
        Some("zip") => {
            let engine = args.engine?;
            let out = PathBuf::from(args.out.unwrap_or("oxide_link.zip"));
            let zip = std::path::absolute(blender::addon_zip(&engine, &out)?)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&json!({ "zip": zip }))?);
            } else {
                println!("{}", zip.display());
                println!("In Blender: Edit > Preferences > Get Extensions (Add-ons before 4.2) > Install from Disk");
            }
            Ok(())
        }
        _ => bail!(usage),
    }
}

fn list(engine: Option<&Path>, json: bool) -> anyhow::Result<()> {
    let installations = blender::find_installations();
    let available = engine.is_some_and(blender::addon_available);
    let version = engine.and_then(blender::addon_version);
    if json {
        let status = json!({ "installations": installations, "addon_available": available, "addon_version": version });
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    if installations.is_empty() {
        println!("Blender is not installed on this computer");
    }
    for installation in &installations {
        println!("{:<14} {}  ({})", installation.label(), installation.exe.display(), installation.method());
    }
    if available {
        println!("add-on {} available", version.as_deref().unwrap_or("(unknown version)"));
    } else {
        println!("the add-on is not in this engine copy: run `git submodule update --init tools/blender`");
    }
    Ok(())
}
