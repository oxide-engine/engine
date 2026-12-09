//! Gaussian splats: `.ply` / `.spz` → `.oxsplat` (`oxide_render::splat::core`).
//!
//! The processed file sits at `<source>.oxsplat` in the manifest, so
//! `splats/plant.ply` loads as `splats/plant.ply.oxsplat`. A source that cannot
//! be read is a warning, not a failed import: the rest of the project imports.

use std::time::Instant;

use oxide_project::{AssetKind, AssetRecord, ManifestEntry, SplatAxes};
use oxide_render::splat::core::{self as splat, ConvertOptions, SourceAxes};
use rayon::prelude::*;

/// Changes with the `.oxsplat` layout or the conversion: invalidates every splat.
pub const SPLAT_PIPELINE_VERSION: u32 = splat::FORMAT_VERSION;

/// The import options of a splat, from its registry line.
pub fn options(record: &AssetRecord) -> ConvertOptions {
    let extension = record.path.rsplit_once('.').map_or("", |(_, e)| e);
    let settings = record.splat.clone().unwrap_or_default();
    ConvertOptions {
        axes: match settings.axes {
            Some(SplatAxes::YUp) => SourceAxes::YUp,
            Some(SplatAxes::YDown) => SourceAxes::YDown,
            None => splat::default_axes(extension),
        },
        max_sh_degree: settings.max_sh_degree.unwrap_or(3).min(3),
    }
}

/// The logical path of the processed file.
pub fn runtime_path(source: &str) -> String {
    format!("{source}.oxsplat")
}

pub(crate) fn import_splats(
    project: &oxide_project::Project,
    db: &oxide_project::AssetDatabase,
    import: &crate::ImportOptions,
    manifest: &mut oxide_project::Manifest,
    report: &mut crate::ImportReport,
) -> anyhow::Result<()> {
    let content = project.content_dir();
    let imported = project.imported_dir();
    let records: Vec<&AssetRecord> = db.assets.values().filter(|r| r.kind == AssetKind::Splat).collect();
    let start = Instant::now();
    let results: Vec<(&AssetRecord, anyhow::Result<(ManifestEntry, Option<usize>)>)> = records
        .par_iter()
        .map(|record| {
            let convert = options(record);
            let key = crate::import::cache_key(&[
                "splat",
                &SPLAT_PIPELINE_VERSION.to_string(),
                &format!("{convert:?}"),
                &record.hash,
            ]);
            let blob = format!("{key}.oxsplat");
            let out = imported.join(&blob);
            let result = (|| {
                let mut converted = None;
                if import.force || !out.is_file() {
                    let bytes = std::fs::read(content.join(&record.path))?;
                    let extension = record.path.rsplit_once('.').map_or("", |(_, e)| e);
                    let (file, cloud) = splat::convert(extension, &bytes, convert)?;
                    crate::import::write_atomic(&out, &file)?;
                    converted = Some(cloud.len());
                }
                let size = std::fs::metadata(&out)?.len();
                Ok((ManifestEntry { source: record.guid, blob, size }, converted))
            })();
            (*record, result)
        })
        .collect();
    for (record, result) in results {
        match result {
            Ok((entry, converted)) => {
                manifest.entries.insert(runtime_path(&record.path), entry);
                match converted {
                    Some(count) => {
                        report.splats_processed += 1;
                        report.splat_count += count as u64;
                        report.source_bytes += record.size;
                    }
                    None => report.splats_cached += 1,
                }
            }
            Err(error) => report.warnings.push(format!("{}: {error:#}", record.path)),
        }
    }
    report.splat_time += start.elapsed();
    Ok(())
}
