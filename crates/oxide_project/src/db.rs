//! Database degli asset: scansione di `Content`, GUID e grafo delle dipendenze.
//!
//! La verità sta nei file: sorgente più sidecar `.oxmeta` con il GUID. Il file
//! `.oxide/assets.json` è solo una cache (hash, date, dipendenze risolte) che
//! rende veloci le scansioni successive e che l'editor può leggere senza
//! rifare il lavoro. Cancellarlo non perde nulla.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::gltf;
use crate::meta::{AssetMeta, META_EXTENSION};
use crate::{AssetGuid, AssetKind, ContentPath, GltfSettings, Project, TextureSettings};

pub const DATABASE_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetRecord {
    pub guid: AssetGuid,
    pub path: ContentPath,
    pub kind: AssetKind,
    pub size: u64,
    /// Data di modifica in nanosecondi dall'epoca Unix.
    pub modified: u64,
    /// BLAKE3 del contenuto, in esadecimale.
    pub hash: String,
    /// Asset da cui questo dipende (per un glTF: buffer e immagini).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<AssetGuid>,
    /// Riferimenti che non corrispondono a nessun file in `Content`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<TextureSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gltf: Option<GltfSettings>,
    /// glTF: le animazioni (clip) contenute.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<gltf::AnimationInfo>,
    /// glTF: ossa della prima pelle (0 = niente scheletro).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub joints: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssetDatabase {
    pub version: u32,
    pub assets: BTreeMap<AssetGuid, AssetRecord>,
    #[serde(skip)]
    by_path: HashMap<ContentPath, AssetGuid>,
}

/// Cosa è cambiato rispetto alla scansione precedente.
#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    pub added: Vec<ContentPath>,
    /// (da, a): stesso contenuto ritrovato altrove senza il suo sidecar.
    pub moved: Vec<(ContentPath, ContentPath)>,
    pub changed: Vec<ContentPath>,
    pub removed: Vec<ContentPath>,
    /// Sidecar copiati insieme alla sorgente: la copia riceve un GUID nuovo.
    pub regenerated_guid: Vec<ContentPath>,
    pub unchanged: usize,
    /// Byte effettivamente letti per calcolare gli hash.
    pub hashed_bytes: u64,
}

impl AssetDatabase {
    pub fn empty() -> Self {
        Self { version: DATABASE_VERSION, ..Default::default() }
    }

    /// Legge la cache; se manca o è di un'altra versione parte da vuoto.
    pub fn load(project: &Project) -> Self {
        let read = || -> anyhow::Result<Self> {
            let bytes = std::fs::read(project.database_path())?;
            let mut db: Self = serde_json::from_slice(&bytes)?;
            anyhow::ensure!(db.version == DATABASE_VERSION);
            db.reindex();
            Ok(db)
        };
        read().unwrap_or_else(|_| Self::empty())
    }

    pub fn save(&self, project: &Project) -> anyhow::Result<()> {
        std::fs::create_dir_all(project.cache_dir())?;
        std::fs::write(project.database_path(), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    fn reindex(&mut self) {
        self.by_path =
            self.assets.values().map(|record| (record.path.clone(), record.guid)).collect();
    }

    pub fn get(&self, guid: AssetGuid) -> Option<&AssetRecord> {
        self.assets.get(&guid)
    }

    pub fn by_path(&self, path: &str) -> Option<&AssetRecord> {
        self.by_path.get(path).and_then(|guid| self.assets.get(guid))
    }

    /// Chi dipende da `guid`: serve al hot reload per sapere cosa rifare.
    pub fn dependents(&self, guid: AssetGuid) -> Vec<AssetGuid> {
        self.assets
            .values()
            .filter(|record| record.dependencies.contains(&guid))
            .map(|record| record.guid)
            .collect()
    }

    /// Le radici più tutto ciò da cui dipendono, transitivamente: è
    /// l'insieme che finisce nel pacchetto.
    pub fn closure(&self, roots: impl IntoIterator<Item = AssetGuid>) -> BTreeSet<AssetGuid> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<_> = roots.into_iter().collect();
        while let Some(guid) = stack.pop() {
            if seen.insert(guid)
                && let Some(record) = self.assets.get(&guid)
            {
                stack.extend(record.dependencies.iter().copied());
            }
        }
        seen
    }

    /// Scansiona `Content`: assegna i GUID mancanti, riconosce gli spostamenti,
    /// ricalcola gli hash dei file cambiati e risolve le dipendenze. Scrive i
    /// sidecar nuovi ma non salva la cache: lo fa il chiamante con [`save`](Self::save).
    pub fn scan(project: &Project) -> anyhow::Result<(Self, ScanReport)> {
        let previous = Self::load(project);
        let content = project.content_dir();
        let mut report = ScanReport::default();

        let mut sources = Vec::new();
        let mut sidecars = Vec::new();
        walk(&content, "", &mut sources, &mut sidecars)
            .with_context(|| format!("scanning {}", content.display()))?;
        sources.sort();
        let source_set: HashSet<&str> = sources.iter().map(|(path, _)| path.as_str()).collect();

        // Sidecar rimasti senza sorgente: candidati per riconoscere uno spostamento.
        let mut orphans: HashMap<String, (AssetMeta, ContentPath, String)> = HashMap::new();
        let mut orphan_paths = Vec::new();
        for sidecar in &sidecars {
            let source = sidecar.strip_suffix(&format!(".{META_EXTENSION}")).unwrap_or(sidecar);
            if source_set.contains(source) {
                continue;
            }
            orphan_paths.push(sidecar.clone());
            let Ok(meta) = AssetMeta::read(&content.join(sidecar)) else { continue };
            if let Some(old) = previous.get(meta.guid) {
                orphans.insert(old.hash.clone(), (meta, old.path.clone(), sidecar.clone()));
            }
        }

        let mut db = Self::empty();
        let mut seen_guids = HashSet::new();
        for (path, kind) in &sources {
            let file = content.join(path);
            let sidecar = AssetMeta::sidecar_path(&file);
            let fs_meta = std::fs::metadata(&file)?;
            let size = fs_meta.len();
            let modified = fs_meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as u64);

            let mut meta = sidecar.is_file().then(|| AssetMeta::read(&sidecar)).transpose()?;
            if let Some(existing) = &meta
                && !seen_guids.insert(existing.guid)
            {
                // Sorgente copiata insieme al suo sidecar: due file, un GUID.
                report.regenerated_guid.push(path.clone());
                meta = Some(AssetMeta { guid: AssetGuid::new(), ..existing.clone() });
                meta.as_ref().unwrap().write(&sidecar)?;
            }

            let cached = meta
                .as_ref()
                .and_then(|m| previous.get(m.guid))
                .filter(|old| old.path == *path && old.size == size && old.modified == modified);
            let hash = match cached {
                Some(old) => old.hash.clone(),
                None => {
                    report.hashed_bytes += size;
                    hash_file(&file)?
                }
            };

            let meta = match meta {
                Some(meta) => {
                    match previous.get(meta.guid) {
                        None => report.added.push(path.clone()),
                        Some(old) if old.hash != hash => report.changed.push(path.clone()),
                        Some(_) => report.unchanged += 1,
                    }
                    meta
                }
                None => {
                    let meta = match orphans.remove(&hash) {
                        Some((meta, old_path, orphan_sidecar)) => {
                            std::fs::remove_file(content.join(&orphan_sidecar)).ok();
                            orphan_paths.retain(|p| *p != orphan_sidecar);
                            report.moved.push((old_path, path.clone()));
                            meta
                        }
                        None => {
                            report.added.push(path.clone());
                            AssetMeta::new(AssetGuid::new())
                        }
                    };
                    seen_guids.insert(meta.guid);
                    meta.write(&sidecar)?;
                    meta
                }
            };

            db.assets.insert(
                meta.guid,
                AssetRecord {
                    guid: meta.guid,
                    path: path.clone(),
                    kind: *kind,
                    size,
                    modified,
                    hash,
                    dependencies: Vec::new(),
                    missing: Vec::new(),
                    texture: meta.texture,
                    gltf: meta.gltf,
                    animations: Vec::new(),
                    joints: 0,
                },
            );
        }

        // Sidecar orfani senza un contenuto corrispondente: la sorgente è stata cancellata.
        for sidecar in orphan_paths {
            std::fs::remove_file(content.join(&sidecar)).ok();
        }
        for (guid, old) in &previous.assets {
            if !db.assets.contains_key(guid) && !report.moved.iter().any(|(from, _)| *from == old.path)
            {
                report.removed.push(old.path.clone());
            }
        }

        db.reindex();
        db.resolve_dependencies(&content)?;
        Ok((db, report))
    }

    fn resolve_dependencies(&mut self, content: &Path) -> anyhow::Result<()> {
        let gltfs: Vec<_> = self
            .assets
            .values()
            .filter(|record| record.kind == AssetKind::Gltf)
            .map(|record| (record.guid, record.path.clone()))
            .collect();
        for (guid, path) in gltfs {
            let bytes = std::fs::read(content.join(&path))?;
            let doc = gltf::parse_document(&bytes).with_context(|| format!("glTF {path}"))?;
            let mut dependencies = Vec::new();
            let mut missing = Vec::new();
            for reference in gltf::external_refs(&doc) {
                let target = gltf::resolve_uri(&path, reference.uri());
                match self.by_path.get(&target) {
                    Some(dep) if !dependencies.contains(dep) => dependencies.push(*dep),
                    Some(_) => {}
                    None => missing.push(target),
                }
            }
            let record = self.assets.get_mut(&guid).unwrap();
            record.dependencies = dependencies;
            record.missing = missing;
            record.animations = gltf::animations(&doc);
            record.joints = gltf::joint_count(&doc);
        }
        // Le macchine a stati dipendono dai glTF che nominano (modello e clip);
        // terreni, livelli, materiali, effetti e documenti della UI dagli asset
        // che nominano: il pacchetto li porta con sé.
        let graphs: Vec<_> = self
            .assets
            .values()
            .filter(|record| {
                matches!(
                    record.kind,
                    AssetKind::AnimGraph
                        | AssetKind::Terrain
                        | AssetKind::Scene
                        | AssetKind::Material
                        | AssetKind::MaterialInstance
                        | AssetKind::MaterialFunction
                        | AssetKind::Effect
                        | AssetKind::Ui
                        | AssetKind::UiTheme
                )
            })
            .map(|record| (record.guid, record.path.clone(), record.kind))
            .collect();
        for (guid, path, kind) in graphs {
            let text = std::fs::read_to_string(content.join(&path)).unwrap_or_default();
            let mut dependencies = Vec::new();
            let mut missing = Vec::new();
            let targets = match kind {
                AssetKind::AnimGraph => anim_graph_dependencies(&text),
                _ => named_assets(&text),
            };
            for target in targets {
                match self.by_path.get(&target) {
                    Some(dep) if *dep != guid && !dependencies.contains(dep) => dependencies.push(*dep),
                    Some(_) => {}
                    // Un testo che sembra un file ma non lo è (un nome, una
                    // chiave): solo i formati con riferimenti certi lo segnalano.
                    None if matches!(kind, AssetKind::Terrain | AssetKind::Scene) => missing.push(target),
                    None => {}
                }
            }
            let record = self.assets.get_mut(&guid).unwrap();
            record.dependencies = dependencies;
            record.missing = missing;
        }
        Ok(())
    }
}

/// I glTF nominati da un `.oxanim`: le stringhe tra virgolette che finiscono
/// in `.glb`/`.gltf` (prima di un `#`). Stessa regola di
/// `oxide_protocol::animation::scan_dependencies`, senza dipendere da quel crate.
pub fn anim_graph_dependencies(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 0 {
            continue;
        }
        let file = part.split('#').next().unwrap_or(part);
        let lower = file.to_ascii_lowercase();
        if (lower.ends_with(".glb") || lower.ends_with(".gltf")) && !out.iter().any(|f| f == file) {
            out.push(file.to_owned());
        }
    }
    out
}

/// Gli asset nominati in un testo (terreni, livelli, materiali, UI): le
/// stringhe tra virgolette con l'estensione di un asset (prima di un `#`).
pub fn named_assets(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split('"').skip(1).step_by(2) {
        let file = part.split('#').next().unwrap_or(part);
        if AssetKind::from_path(file).is_some() && !out.iter().any(|f| f == file) {
            out.push(file.to_owned());
        }
    }
    out
}

fn walk(
    root: &Path,
    prefix: &str,
    sources: &mut Vec<(ContentPath, AssetKind)>,
    sidecars: &mut Vec<ContentPath>,
) -> anyhow::Result<()> {
    let dir = if prefix.is_empty() { root.to_owned() } else { root.join(prefix) };
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if entry.file_type()?.is_dir() {
            walk(root, &path, sources, sidecars)?;
        } else if name.ends_with(&format!(".{META_EXTENSION}")) {
            sidecars.push(path);
        } else if let Some(kind) = AssetKind::from_path(&name) {
            sources.push((path, kind));
        }
    }
    Ok(())
}

pub fn hash_file(path: &Path) -> anyhow::Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_mmap_rayon(path).with_context(|| format!("hashing {}", path.display()))?;
    Ok(hasher.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_project(name: &str) -> Project {
        let dir = std::env::temp_dir().join(format!("oxide_db_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Project::create(&dir, name).unwrap()
    }

    const GLTF: &str = r#"{
      "asset": {"version": "2.0"},
      "buffers": [{"uri": "scena.bin", "byteLength": 4}],
      "images": [{"uri": "tex/colore.png"}, {"uri": "tex/manca.png"}],
      "textures": [{"source": 0}],
      "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]
    }"#;

    fn populate(project: &Project) {
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("tex")).unwrap();
        std::fs::write(content.join("scena.gltf"), GLTF).unwrap();
        std::fs::write(content.join("scena.bin"), [0u8; 4]).unwrap();
        std::fs::write(content.join("tex/colore.png"), b"png finto").unwrap();
        std::fs::write(content.join("leggimi.txt"), b"ignorato").unwrap();
    }

    #[test]
    fn scansione_guid_e_dipendenze() {
        let project = temp_project("deps");
        populate(&project);
        let (db, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.added.len(), 3);
        let scena = db.by_path("scena.gltf").unwrap();
        let colore = db.by_path("tex/colore.png").unwrap().guid;
        let bin = db.by_path("scena.bin").unwrap().guid;
        assert_eq!(scena.dependencies, vec![bin, colore]);
        assert_eq!(scena.missing, vec!["tex/manca.png".to_string()]);
        assert_eq!(db.dependents(colore), vec![scena.guid]);
        assert_eq!(db.closure([scena.guid]).len(), 3);
        assert!(project.content_dir().join("scena.gltf.oxmeta").is_file());

        // Seconda scansione: niente da rifare, GUID identici.
        db.save(&project).unwrap();
        let (again, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.unchanged, 3);
        assert_eq!(report.hashed_bytes, 0);
        assert_eq!(again.by_path("tex/colore.png").unwrap().guid, colore);
    }

    #[test]
    fn un_livello_porta_con_se_cio_che_usa() {
        let project = temp_project("level");
        populate(&project);
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("levels")).unwrap();
        std::fs::write(
            content.join("levels/main.scn.ron"),
            r#"(entities: { 1: (components: { "Name": "scena.gltf vista", "AssetInstance": (path: "scena.gltf"), "Sound": "tex/sparito.wav" }) })"#,
        )
        .unwrap();
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        let level = db.by_path("levels/main.scn.ron").unwrap();
        let scena = db.by_path("scena.gltf").unwrap().guid;
        assert_eq!(level.dependencies, vec![scena]);
        assert_eq!(level.missing, vec!["tex/sparito.wav".to_string()]);
        // Il pacchetto con il solo livello come radice ha anche glTF, buffer e texture.
        assert_eq!(db.closure([level.guid]).len(), 4);
    }

    #[test]
    fn spostamento_senza_sidecar_mantiene_il_guid() {
        let project = temp_project("move");
        populate(&project);
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        db.save(&project).unwrap();
        let colore = db.by_path("tex/colore.png").unwrap().guid;

        // Spostato da Esplora risorse: il sidecar resta indietro.
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("altro")).unwrap();
        std::fs::rename(content.join("tex/colore.png"), content.join("altro/colore.png")).unwrap();

        let (db, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.moved, vec![("tex/colore.png".into(), "altro/colore.png".into())]);
        assert_eq!(db.by_path("altro/colore.png").unwrap().guid, colore);
        assert!(!content.join("tex/colore.png.oxmeta").exists());
        // Il glTF punta ancora al vecchio percorso: è un riferimento del formato sorgente.
        assert_eq!(db.by_path("scena.gltf").unwrap().missing.len(), 2);
    }

    #[test]
    fn copia_con_sidecar_riceve_guid_nuovo() {
        let project = temp_project("copy");
        populate(&project);
        AssetDatabase::scan(&project).unwrap().0.save(&project).unwrap();
        let content = project.content_dir();
        std::fs::copy(content.join("tex/colore.png"), content.join("tex/copia.png")).unwrap();
        std::fs::copy(content.join("tex/colore.png.oxmeta"), content.join("tex/copia.png.oxmeta"))
            .unwrap();
        let (db, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.regenerated_guid.len(), 1);
        assert_ne!(
            db.by_path("tex/colore.png").unwrap().guid,
            db.by_path("tex/copia.png").unwrap().guid
        );
    }
}
