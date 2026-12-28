//! Oxide: `bevy_shader::ShaderCache`, made to compose many shaders at once and to keep what it
//! composed.
//!
//! Putting a shader together with everything it imports takes five or ten times as long as the
//! rest of the way to the driver, and Bevy's cache did it under one lock: one shader at a time,
//! whatever the threads. Here the lock is only for the books. The text of a composed shader can
//! also be kept by somebody else, a file for instance ([`ComposedShaders`]), and then the next
//! start of the game does not compose at all.

use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};
use bevy_asset::AssetId;
use bevy_log::warn;
use bevy_platform::collections::{HashMap, HashSet};
use bevy_platform::time::Instant;
use bevy_shader::{
    CachedPipelineId, Shader, ShaderCacheError, ShaderCacheSource, ShaderDefVal, ShaderImport,
    ShaderResolver, Source, ValidateShader,
};
use core::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;
use wesl::syntax::{ModulePath, PathOrigin};

/// Where composed shaders are kept from a run of the game to the next.
///
/// The key covers the sources of the shader and of all it imports, and its definitions: a
/// shader that changes has another one.
pub trait ComposedShaders: Send + Sync + 'static {
    fn get(&self, key: u128) -> Option<Composed>;
    fn put(&self, key: u128, composed: &Composed);
}

/// A shader with everything it imports in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Composed {
    pub wgsl: String,
    /// The modules that are in it, and the hash of each: one can be used without an `import`,
    /// and then the key does not cover it.
    pub modules: Vec<(String, u128)>,
}

/// How long an import can be late before it is missing.
const MISSING_IMPORT_AFTER: Duration = Duration::from_secs(5);

type Module<T> = Result<Arc<T>, ShaderCacheError>;
type LoadModule<T, D> = fn(&D, ShaderCacheSource, &ValidateShader) -> Result<T, ShaderCacheError>;

/// The place of a module: who comes first makes it, the others wait there.
type Slot<T> = Arc<OnceLock<Option<Arc<T>>>>;

struct ShaderData<T> {
    pipelines: HashSet<CachedPipelineId>,
    modules: HashMap<Vec<ShaderDefVal>, Slot<T>>,
    resolved_imports: HashMap<ShaderImport, AssetId<Shader>>,
    dependents: HashSet<AssetId<Shader>>,
}

impl<T> Default for ShaderData<T> {
    fn default() -> Self {
        Self {
            pipelines: Default::default(),
            modules: Default::default(),
            resolved_imports: Default::default(),
            dependents: Default::default(),
        }
    }
}

/// What composing reads: shared with the threads that are at it, and copied when it changes
/// meanwhile.
#[derive(Clone, Default)]
struct Library {
    by_module: HashMap<ModulePath, AssetId<Shader>>,
    shaders: HashMap<AssetId<Shader>, Shader>,
    /// Of the source and the definitions of each shader.
    hashes: HashMap<AssetId<Shader>, u128>,
    by_import: HashMap<ShaderImport, AssetId<Shader>>,
}

struct Books<T> {
    library: Arc<Library>,
    data: HashMap<AssetId<Shader>, ShaderData<T>>,
    waiting_on_import: HashMap<ShaderImport, Vec<AssetId<Shader>>>,
    /// Since when a shader misses an import, and `None` when it was said.
    missing_imports: HashMap<AssetId<Shader>, Option<Instant>>,
}

pub(crate) struct ShaderCache<T, D> {
    device: D,
    load_module: LoadModule<T, D>,
    books: Mutex<Books<T>>,
    composed: OnceLock<Arc<dyn ComposedShaders>>,
}

impl<T, D> ShaderCache<T, D> {
    pub(crate) fn new(device: D, load_module: LoadModule<T, D>) -> Self {
        let books = Books {
            library: Default::default(),
            data: Default::default(),
            waiting_on_import: Default::default(),
            missing_imports: Default::default(),
        };
        Self { device, load_module, books: Mutex::new(books), composed: OnceLock::new() }
    }

    /// Where to look for composed shaders first. Only the first one given counts.
    pub(crate) fn keep_composed_in(&self, composed: Arc<dyn ComposedShaders>) {
        let _ = self.composed.set(composed);
    }

    pub(crate) fn source(&self, id: AssetId<Shader>) -> Option<String> {
        Some(self.books().library.shaders.get(&id)?.source.as_str().to_string())
    }

    fn books(&self) -> std::sync::MutexGuard<'_, Books<T>> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The module of a shader with these definitions, made now if there is not one.
    pub(crate) fn get(&self, pipeline: CachedPipelineId, id: AssetId<Shader>, defs: &[ShaderDefVal]) -> Module<T> {
        let (library, slot) = {
            let mut books = self.books();
            let books = &mut *books;
            let shader = books.library.shaders.get(&id).ok_or(ShaderCacheError::ShaderNotLoaded(id))?;
            let data = books.data.entry(id).or_default();
            // Wesl imports are scanned as both module and item candidates.
            if !matches!(shader.source, Source::Wesl(_)) {
                let assets = |import: &&ShaderImport| matches!(import, ShaderImport::AssetPath(_));
                if shader.imports.iter().filter(assets).count() != data.resolved_imports.keys().filter(assets).count() {
                    return Err(ShaderCacheError::ShaderImportNotYetAvailable);
                }
            }
            data.pipelines.insert(pipeline);
            (books.library.clone(), data.modules.entry(defs.to_vec()).or_default().clone())
        };
        let mut error = None;
        let module = slot.get_or_init(|| match self.make(&library, id, defs) {
            Ok(module) => Some(Arc::new(module)),
            Err(why) => {
                error = Some(why);
                None
            }
        });
        if let Some(module) = module {
            return Ok(module.clone());
        }
        // It may do better next time: when what it imports has arrived, or was corrected.
        let mut books = self.books();
        if let Some(data) = books.data.get_mut(&id)
            && data.modules.get(defs).is_some_and(|kept| Arc::ptr_eq(kept, &slot))
        {
            data.modules.remove(defs);
        }
        // Who waited for somebody else's attempt makes its own.
        Err(error.unwrap_or(ShaderCacheError::ShaderImportNotYetAvailable))
    }

    fn make(&self, library: &Library, id: AssetId<Shader>, defs: &[ShaderDefVal]) -> Result<T, ShaderCacheError> {
        let shader = &library.shaders[&id];
        let source = match &shader.source {
            Source::SpirV(data) => ShaderCacheSource::SpirV(data.as_ref()),
            Source::Wgsl(source) => ShaderCacheSource::Wgsl(source.to_string()),
            Source::Wesl(_) => ShaderCacheSource::Wgsl(self.composed(library, id, defs)?),
        };
        (self.load_module)(&self.device, source, &shader.validate_shader)
    }

    fn composed(&self, library: &Library, id: AssetId<Shader>, defs: &[ShaderDefVal]) -> Result<String, ShaderCacheError> {
        let shader = &library.shaders[&id];
        // All that it can reach, itself first.
        let mut reached = Vec::new();
        let mut seen = HashSet::new();
        let mut to_visit = alloc::vec![id];
        while let Some(next) = to_visit.pop() {
            if !seen.insert(next) {
                continue;
            }
            let Some(shader) = library.shaders.get(&next) else { continue };
            reached.push(next);
            to_visit.extend(shader.imports.iter().filter_map(|import| library.by_import.get(import).copied()));
        }
        let kept = self.composed.get();
        let key = kept.map(|_| library.key(id, &reached, defs));
        if let (Some(kept), Some(key)) = (kept, key)
            && let Some(composed) = kept.get(key)
            && composed.modules.iter().all(|(name, hash)| library.hash_of_module(name) == Some(*hash))
        {
            self.depends_on(library, id, &composed.modules);
            return Ok(composed.wgsl);
        }
        let composed = self.compose(library, shader, id, &reached, defs)?;
        self.depends_on(library, id, &composed.modules);
        if let (Some(kept), Some(key)) = (kept, key) {
            kept.put(key, &composed);
        }
        Ok(composed.wgsl)
    }

    fn depends_on(&self, library: &Library, id: AssetId<Shader>, modules: &[(String, u128)]) {
        let used = modules.iter().filter_map(|(name, _)| library.by_module.get(&module_of_name(name)?).copied());
        let mut books = self.books();
        for used in used.filter(|used| *used != id) {
            books.data.entry(used).or_default().dependents.insert(id);
        }
    }

    fn compose(
        &self,
        library: &Library,
        shader: &Shader,
        id: AssetId<Shader>,
        reached: &[AssetId<Shader>],
        defs: &[ShaderDefVal],
    ) -> Result<Composed, ShaderCacheError> {
        let Some(module_path) = module_of(&shader.import_path) else {
            return Err(ShaderCacheError::ProcessShaderError(alloc::format!(
                "Wesl shader `{}` has a malformed import path `{:?}`",
                shader.path, shader.import_path
            )));
        };
        let mut options = wesl::CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        };
        let mut constants = BTreeMap::new();
        let of_the_imports = reached.iter().filter(|other| **other != id).flat_map(|other| &library.shaders[other].shader_defs);
        for def in of_the_imports.chain(defs).chain(&shader.shader_defs) {
            let (key, flag) = match def {
                ShaderDefVal::Bool(key, value) => (key, *value),
                ShaderDefVal::Int(key, value) => {
                    constants.insert(key.as_ref(), value.to_string());
                    (key, true)
                }
                ShaderDefVal::UInt(key, value) => {
                    constants.insert(key.as_ref(), value.to_string());
                    (key, true)
                }
            };
            options.features.flags.insert(key.to_string(), flag.into());
        }
        let constants: String = constants.iter().map(|(name, value)| alloc::format!("const {name} = {value};\n")).collect();
        let resolver = ShaderResolver::new(&library.by_module, &library.shaders, &constants);
        let compiled = wesl::compile(&module_path, &options, &resolver).map_err(|error| {
            // We use render_plain to avoid rendering ANSI codes
            // Workaround for: https://github.com/tokio-rs/tracing/issues/3378
            if is_module_not_found(&error) {
                // At the start it is only late.
                let mut books = self.books();
                let since = books.missing_imports.entry(id).or_insert_with(|| Some(Instant::now()));
                if since.take_if(|since| since.elapsed() > MISSING_IMPORT_AFTER).is_some() {
                    warn!("Shader `{}` has an unresolved import:\n{}", shader.path, error.diagnostic().render_plain());
                }
                ShaderCacheError::ShaderImportNotYetAvailable
            } else {
                ShaderCacheError::ProcessShaderError(error.diagnostic().render_plain())
            }
        })?;
        let names = compiled.modules.iter().map(|used| name_of_module(&used.path));
        let modules = names.filter_map(|name| library.hash_of_module(&name).map(|hash| (name, hash))).collect();
        Ok(Composed { wgsl: compiled.to_string(), modules })
    }

    /// Inserts and possibly replaces a shader at the given asset id.
    ///
    /// Returns a vec of which cached pipelines depended on it
    /// (directly or indirectly via a shader import) and thus must be recompiled.
    pub(crate) fn set_shader(&self, id: AssetId<Shader>, shader: Shader) -> Vec<CachedPipelineId> {
        let mut books = self.books();
        let books = &mut *books;
        // Those that were said can be said again.
        books.missing_imports.retain(|_, since| since.is_some());
        let mut pipelines = books.clear(id);
        let library = Arc::make_mut(&mut books.library);
        library.by_import.insert(shader.import_path.clone(), id);
        for waiting in books.waiting_on_import.get_mut(&shader.import_path).into_iter().flat_map(|waiting| waiting.drain(..)) {
            books.data.entry(waiting).or_default().resolved_imports.insert(shader.import_path.clone(), id);
            books.data.entry(id).or_default().dependents.insert(waiting);
        }
        for import in &shader.imports {
            if let Some(imported) = library.by_import.get(import).copied() {
                books.data.entry(id).or_default().resolved_imports.insert(import.clone(), imported);
                books.data.entry(imported).or_default().dependents.insert(id);
            } else {
                books.waiting_on_import.entry(import.clone()).or_default().push(id);
            }
        }
        let mut replaced = None;
        if let Source::Wesl(_) = shader.source {
            match module_of(&shader.import_path) {
                Some(path) => {
                    replaced = library.by_module.insert(path, id).filter(|before| *before != id);
                }
                None => warn!("Shader `{}` has a malformed import path `{:?}`", shader.path, shader.import_path),
            }
        }
        let hash = hash_of(&(shader.source.as_str(), &shader.import_path, &shader.shader_defs));
        library.hashes.insert(id, hash);
        library.shaders.insert(id, shader);
        // One that says the same can stay.
        if let Some(before) = replaced
            && library.hashes.get(&before) != Some(&hash)
        {
            pipelines.extend(books.clear(before));
        }
        pipelines
    }

    /// Removes the shader with the given asset id.
    ///
    /// Returns a vec of which cached pipelines depended on it
    /// (directly or indirectly via a shader import) and thus must be recompiled.
    pub(crate) fn remove(&self, id: AssetId<Shader>) -> Vec<CachedPipelineId> {
        let mut books = self.books();
        let pipelines = books.clear(id);
        let library = Arc::make_mut(&mut books.library);
        library.hashes.remove(&id);
        if let Some(shader) = library.shaders.remove(&id) {
            if library.by_import.get(&shader.import_path) == Some(&id) {
                // Another with the same name can take its place.
                match library.shaders.iter().find(|(_, other)| other.import_path == shader.import_path) {
                    Some((other, _)) => library.by_import.insert(shader.import_path.clone(), *other),
                    None => library.by_import.remove(&shader.import_path),
                };
            }
            if let Source::Wesl(_) = shader.source
                && let Some(path) = module_of(&shader.import_path)
                && library.by_module.get(&path) == Some(&id)
            {
                match library.by_import.get(&shader.import_path) {
                    Some(other) => library.by_module.insert(path, *other),
                    None => library.by_module.remove(&path),
                };
            }
        }
        pipelines
    }
}

impl<T> Books<T> {
    fn clear(&mut self, id: AssetId<Shader>) -> Vec<CachedPipelineId> {
        let mut to_clear = alloc::vec![id];
        let mut visited = HashSet::new();
        let mut pipelines = Vec::new();
        while let Some(next) = to_clear.pop() {
            if !visited.insert(next) {
                continue;
            }
            if let Some(data) = self.data.get_mut(&next) {
                data.modules.clear();
                pipelines.extend(data.pipelines.iter().copied());
                to_clear.extend(data.dependents.iter().copied());
            }
        }
        pipelines
    }
}

impl Library {
    /// `None` for what is not a file: the module of the constants.
    fn hash_of_module(&self, name: &str) -> Option<u128> {
        self.hashes.get(self.by_module.get(&module_of_name(name)?)?).copied()
    }

    fn key(&self, id: AssetId<Shader>, reached: &[AssetId<Shader>], defs: &[ShaderDefVal]) -> u128 {
        // The order in which they were reached depends on that of the imports only.
        let sources: Vec<u128> = reached.iter().map(|reached| self.hashes[reached]).collect();
        // `wesl` itself changes with the version of this crate.
        hash_of(&(env!("CARGO_PKG_VERSION"), self.hashes[&id], sources, defs))
    }
}

/// The same in every run of the game, and 128 bits: nobody checks for collisions.
pub(super) fn hash_of(value: &impl Hash) -> u128 {
    let half = |seed: u64| {
        let mut hasher = Fnv(0xcbf2_9ce4_8422_2325 ^ seed);
        value.hash(&mut hasher);
        // The last bytes too must reach every bit.
        let mut h = hasher.0 ^ seed.rotate_left(17);
        h = (h ^ (h >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
        h = (h ^ (h >> 33)).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        h ^ (h >> 33)
    };
    u128::from(half(0)) << 64 | u128::from(half(0x9e37_79b9_7f4a_7c15))
}

/// FNV-1a on words, with a rotation so that the high bits come back down.
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut mix = |word: u64| self.0 = (self.0 ^ word).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
        let (words, rest) = bytes.as_chunks::<8>();
        words.iter().for_each(|word| mix(u64::from_le_bytes(*word)));
        rest.iter().for_each(|byte| mix(u64::from(*byte)));
        mix(bytes.len() as u64);
    }
}

fn module_of(import: &ShaderImport) -> Option<ModulePath> {
    match import {
        ShaderImport::Custom(name) => {
            let mut segments = name.split("::");
            let package = segments.next().filter(|s| !s.is_empty())?;
            let components = segments.map(|s| (!s.is_empty()).then(|| s.to_string())).collect::<Option<Vec<_>>>()?;
            Some(ModulePath { origin: PathOrigin::Package(package.to_string()), components })
        }
        // `ModulePath::from_path` would strip anything after a `.` as an extension.
        ShaderImport::AssetPath(path) => {
            let components: Vec<String> = path.split('/').filter(|part| !part.is_empty()).map(str::to_string).collect();
            (!components.is_empty()).then_some(ModulePath { origin: PathOrigin::Absolute, components })
        }
    }
}

/// A module as a name that can be written in a file: `/shaders/noise.wesl`, `bevy_pbr::utils`.
fn name_of_module(path: &ModulePath) -> String {
    match &path.origin {
        PathOrigin::Package(package) => {
            // Of a package inside another only the last name counts.
            let package = package.rsplit('/').next().unwrap_or(package);
            core::iter::once(package).chain(path.components.iter().map(String::as_str)).collect::<Vec<_>>().join("::")
        }
        _ => alloc::format!("/{}", path.components.join("/")),
    }
}

fn module_of_name(name: &str) -> Option<ModulePath> {
    module_of(&match name.starts_with('/') {
        true => ShaderImport::AssetPath(name.into()),
        false => ShaderImport::Custom(name.into()),
    })
}

fn is_module_not_found(error: &wesl::Error) -> bool {
    use wesl::error::{ImportError, ResolveError};
    match error {
        wesl::Error::ResolveError(ResolveError::ModuleNotFound(..))
        | wesl::Error::ImportError(ImportError::ResolveError(ResolveError::ModuleNotFound(..))) => true,
        wesl::Error::Error(diagnostic) => is_module_not_found(&diagnostic.error),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_asset::uuid::Uuid;

    #[derive(Default)]
    struct Kept(Mutex<HashMap<u128, Composed>>);

    impl ComposedShaders for Kept {
        fn get(&self, key: u128) -> Option<Composed> {
            self.0.lock().unwrap().get(&key).cloned()
        }
        fn put(&self, key: u128, composed: &Composed) {
            self.0.lock().unwrap().insert(key, composed.clone());
        }
    }

    fn cache() -> ShaderCache<String, ()> {
        ShaderCache::new((), |_, source, _| match source {
            ShaderCacheSource::Wgsl(wgsl) => Ok(wgsl),
            _ => panic!("expected wgsl output"),
        })
    }

    fn id(n: u128) -> AssetId<Shader> {
        AssetId::Uuid { uuid: Uuid::from_u128(n) }
    }

    const MATHS: &str = "fn double(x: f32) -> f32 { return x * 2.0; }";
    const LIGHTING: &str = "fn brighten(x: f32) -> f32 { return x + 0.1; }";
    const ROOT: &str = "
        import bevy_pbr::render::lighting::brighten;
        @fragment fn fragment() -> @location(0) vec4<f32> {
            var value = bevy_render::maths::double(1.0);
            @if(BRIGHT) { value = brighten(value); }
            return vec4<f32>(value);
        }";

    fn fill(cache: &ShaderCache<String, ()>, maths: &str) {
        cache.set_shader(id(1), Shader::from_wesl(maths.to_string(), "embedded://bevy_render/maths.wesl"));
        cache.set_shader(id(2), Shader::from_wesl(LIGHTING, "embedded://bevy_pbr/render/lighting.wesl"));
        cache.set_shader(id(3), Shader::from_wesl(ROOT, "shaders/root.wesl"));
    }

    #[test]
    fn imports_are_resolved_and_followed() {
        let (cache, kept) = (cache(), Arc::new(Kept::default()));
        cache.keep_composed_in(kept.clone());
        fill(&cache, MATHS);
        let bright = ["BRIGHT".into()];
        let composed = cache.get(0, id(3), &bright).unwrap();
        assert!(composed.contains("fn fragment") && composed.contains("* 2.0") && composed.contains("+ 0.1"));
        // One is imported and the other only named.
        assert_eq!(cache.set_shader(id(2), Shader::from_wesl(LIGHTING, "embedded://bevy_pbr/render/lighting.wesl")), [0]);
        let _ = cache.get(0, id(3), &bright);
        assert_eq!(cache.set_shader(id(1), Shader::from_wesl(MATHS, "embedded://bevy_render/maths.wesl")), [0]);

        // In another run with other maths, what was kept is not used.
        let cache = self::cache();
        cache.keep_composed_in(kept);
        fill(&cache, "fn double(x: f32) -> f32 { return x * 3.0; }");
        assert!(cache.get(0, id(3), &bright).unwrap().contains("* 3.0"));
    }

    #[test]
    fn many_threads_get_the_same_module() {
        let cache = cache();
        cache.set_shader(id(1), Shader::from_wesl("@fragment fn fragment() -> @location(0) vec4f { return vec4f(1.0); }", "shaders/main.wesl"));
        let modules: Vec<Arc<String>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8).map(|n| { let cache = &cache; scope.spawn(move || cache.get(n, id(1), &[]).unwrap()) }).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert!(modules.iter().all(|module| Arc::ptr_eq(module, &modules[0])));
        assert_eq!(cache.set_shader(id(1), Shader::from_wesl("fn other() {}", "shaders/main.wesl")).len(), 8, "they are made again");
    }

    #[test]
    fn what_is_kept_is_not_composed_again() {
        let kept = Arc::new(Kept::default());
        let make = |value: &str, defs: &[ShaderDefVal]| {
            let cache = cache();
            cache.keep_composed_in(kept.clone());
            cache.set_shader(id(1), Shader::from_wesl(alloc::format!("const VALUE = {value};\n@fragment fn fragment() -> @location(0) vec4f {{ return vec4f(VALUE); }}"), "shaders/main.wesl"));
            (cache.get(0, id(1), defs).unwrap(), kept.0.lock().unwrap().len())
        };
        let (first, count) = make("1.0", &[]);
        assert_eq!(count, 1);
        assert_eq!(make("1.0", &[]), (first.clone(), 1));
        // Another source, or other definitions, are another shader.
        let (other, count) = make("2.0", &[]);
        assert_eq!(count, 2);
        assert_ne!(first, other);
        assert_eq!(make("1.0", &["TWICE".into()]).1, 3);
    }

    #[test]
    fn an_error_is_not_kept() {
        let cache = cache();
        assert!(matches!(cache.get(0, id(1), &[]), Err(ShaderCacheError::ShaderNotLoaded(_))));
        cache.set_shader(id(1), Shader::from_wesl("fn broken( {", "shaders/main.wesl"));
        assert!(matches!(cache.get(0, id(1), &[]), Err(ShaderCacheError::ProcessShaderError(_))));
        assert_eq!(cache.set_shader(id(1), Shader::from_wesl("fn right() {}", "shaders/main.wesl")), [0]);
        assert!(cache.get(0, id(1), &[]).is_ok());
    }

    #[test]
    fn modules_have_names_that_come_back() {
        for name in ["/shaders/noise.wesl", "bevy_pbr::utils", "bevy_render::maths"] {
            assert_eq!(name_of_module(&module_of_name(name).unwrap()), name);
        }
    }

    #[test]
    fn hashes_are_the_same_in_every_run_and_differ_a_lot() {
        assert_eq!(hash_of(&"a shader"), hash_of(&"a shader"));
        let near = hash_of(&"a shader") ^ hash_of(&"a shadeR");
        assert!(near.count_ones() > 40, "{near:x}");
    }
}
