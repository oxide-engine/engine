//! Console variables in the game: registry, startup values and BRP methods.
//!
//! At startup these come in, from the lowest priority: `[cvars]` of the project file (in a
//! shipped game, the copy in its archive), `Saved/cvars.toml` of the project, `--set name=value` from the command
//! line. What the project says for each quality level (`[scalability.ultra]`) goes to the
//! quality groups of the renderer, which apply it. A broken file, an unknown name or a wrong value end up
//! in the log: the game starts anyway. See `docs/console-variables.md`.

use crate::assets::{PACK_ARG, PROJECT_ARG, ProjectAssets};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_cvar::{CvarKind, CvarPlugin, CvarSource, cvar_info, format_cvar_list, list_cvars, preset_cvar, reset_cvar, set_cvar};
use oxide_project::Project;
use oxide_project::cvars::{CvarFileKind, LevelValues, flatten, read_file, write_value};
use oxide_protocol::cvar::methods;
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::LIST, list_method)
        .with_method(methods::GET, get_method)
        .with_method(methods::SET, set_method)
        .with_method(methods::RESET, reset_method)
}

/// Where `Saved/cvars.toml` is, if the game runs inside a project.
#[derive(Resource, Default, Clone)]
pub struct CvarFiles {
    pub user: Option<PathBuf>,
}

/// The registry, the startup values and the engine's variables.
pub(crate) struct CvarGluePlugin;

impl Plugin for CvarGluePlugin {
    fn build(&self, app: &mut App) {
        // Tarsia adds it too if it is missing: whoever comes first creates it.
        if !app.is_plugin_added::<CvarPlugin>() {
            app.add_plugins(CvarPlugin);
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        let project = project_root(&args).and_then(|root| match Project::open(&root) {
            Ok(project) => Some(project),
            Err(err) => {
                warn!("console variables: cannot open the project in {}: {err:#}", root.display());
                None
            }
        });
        app.world_mut().get_resource_or_init::<oxide_cvar::CvarRegistry>().allow_dev = !shipping();
        // `ProjectAssetsPlugin` comes before Bevy's `AssetPlugin`, so before this one.
        let packed = app.world().get_resource::<ProjectAssets>().map(ProjectAssets::packed_cvars).unwrap_or_default();
        load_startup_values(app.world_mut(), project.as_ref(), packed, args);
    }

    fn finish(&self, app: &mut App) {
        // After the `build` of all the plugins: the resources exist and already have
        // the values of their own arguments (for example `--oxide-patina-hardware-rt`).
        #[cfg(feature = "render")]
        if app.world().contains_resource::<oxide_render::patina::PatinaSettings>() {
            use oxide_cvar::CvarAppExt;
            app.register_cvars::<oxide_render::patina::PatinaSettings>("r.patina");
        }
        #[cfg(not(feature = "render"))]
        let _ = app;
    }
}

/// Whether this is a Shipping build (profile `dist`, which `oxide_build` passes as
/// `OXIDE_PROFILE`): the DEV variables are refused, and the game listens to `oxide game`
/// only when it is started with `--oxide-brp-port`.
pub(crate) fn shipping() -> bool {
    is_shipping(option_env!("OXIDE_PROFILE"))
}

fn is_shipping(profile: Option<&str>) -> bool {
    profile == Some("dist")
}

/// Startup values: `[cvars]` and `[scalability.*]` of the project or `packed` in the archive of
/// a shipped game, `Saved/cvars.toml`, `--set`.
/// Every problem ends up in the log; nothing blocks the start.
pub(crate) fn load_startup_values(world: &mut World, project: Option<&Project>, (packed, mut levels): (Vec<(String, String)>, LevelValues), args: Vec<String>) {
    let mut startup: Vec<_> = packed.into_iter().map(|(name, value)| (name, value, CvarSource::Project)).collect();
    if let Some(project) = project {
        startup.extend(flatten(&project.config.cvars).into_iter().map(|(name, value)| (name, value, CvarSource::Project)));
        levels = project.config.scalability.flatten();
        let user = project.user_cvars_file();
        match read_file(&user) {
            Ok(values) => startup.extend(values.into_iter().map(|(name, value)| (name, value, CvarSource::User))),
            Err(err) => warn!("console variables: {err:#}"),
        }
        world.insert_resource(CvarFiles { user: Some(user) });
    } else {
        world.init_resource::<CvarFiles>();
    }
    #[cfg(feature = "render")]
    world.insert_resource(oxide_render::scalability_groups::ProjectLevels(levels));
    // Without a renderer there are no quality levels.
    #[cfg(not(feature = "render"))]
    drop(levels);
    startup.extend(oxide_cvar::parse_set_args(args).into_iter().map(|(name, value)| (name, value, CvarSource::CommandLine)));
    for (name, value, source) in startup {
        if let Err(err) = preset_cvar(world, &name, &value, source) {
            warn!("{err} (from {source})");
        }
    }
}

/// The project root: `--oxide-project`, `OXIDE_PROJECT` (the editor
/// sets it) or the current folder. The shipped game (`.oxpak` archive)
/// has no project.
pub(crate) fn project_root(args: &[String]) -> Option<PathBuf> {
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from);
    if arg(PACK_ARG).is_some() {
        return None;
    }
    if let Some(root) = arg(PROJECT_ARG).or_else(|| std::env::var_os("OXIDE_PROJECT").map(PathBuf::from)) {
        return Some(root);
    }
    if std::env::current_exe().is_ok_and(|exe| exe.with_extension("oxpak").is_file()) {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    Project::discover(&cwd).ok().map(|project| project.root)
}

fn text_param(params: &Value, key: &str) -> Option<String> {
    match params.get(key)? {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(if *flag { "1" } else { "0" }.to_owned()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn name_param(params: &Option<Value>) -> Result<(String, &Value), bevy::remote::BrpError> {
    let params = params.as_ref().ok_or_else(|| invalid_params("missing parameters"))?;
    let name = text_param(params, "name").ok_or_else(|| invalid_params("missing \"name\""))?;
    Ok((name, params))
}

fn list_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let prefix = params.as_ref().and_then(|p| text_param(p, "prefix")).unwrap_or_default();
    let list = list_cvars(world, &prefix);
    Ok(json!({ "text": format_cvar_list(&list), "cvars": list }))
}

fn get_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let (name, _) = name_param(&params)?;
    let info = cvar_info(world, &name).map_err(|err| internal_error(err.to_string()))?;
    serde_json::to_value(info).map_err(|err| internal_error(err.to_string()))
}

fn set_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let (name, params) = name_param(&params)?;
    let value = text_param(params, "value").ok_or_else(|| invalid_params("missing \"value\""))?;
    let save = params.get("save").and_then(Value::as_bool).unwrap_or(false);
    let source = if save { CvarSource::User } else { CvarSource::Runtime };
    let user = if save { Some(user_file(world)?) } else { None };
    let mut report = set_cvar(world, &name, &value, source).map_err(|err| internal_error(err.to_string()))?;
    if save {
        // Saving means "from now on this holds": the values of this session
        // (runtime and command line) must not cover it. The value has already
        // passed the check, so removing them loses nothing valid.
        for layer in [CvarSource::Runtime, CvarSource::CommandLine] {
            report.applied = reset_cvar(world, &name, layer).map_err(|err| internal_error(err.to_string()))?;
        }
    }
    if let Some(path) = user {
        let kind = file_kind(&cvar_info(world, &report.name).map_err(|err| internal_error(err.to_string()))?.kind);
        write_value(&path, &report.name, Some((&report.value, kind))).map_err(|err| internal_error(format!("{err:#}")))?;
    }
    serde_json::to_value(report).map_err(|err| internal_error(err.to_string()))
}

fn reset_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let (name, params) = name_param(&params)?;
    let save = params.get("save").and_then(Value::as_bool).unwrap_or(false);
    let user = if save { Some(user_file(world)?) } else { None };
    let mut sources = vec![CvarSource::Runtime, CvarSource::CommandLine];
    if save {
        sources.push(CvarSource::User);
    }
    for source in sources {
        reset_cvar(world, &name, source).map_err(|err| internal_error(err.to_string()))?;
    }
    let info = cvar_info(world, &name).map_err(|err| internal_error(err.to_string()))?;
    if let Some(path) = user {
        write_value(&path, &info.name, None).map_err(|err| internal_error(format!("{err:#}")))?;
    }
    serde_json::to_value(info).map_err(|err| internal_error(err.to_string()))
}

fn user_file(world: &World) -> Result<PathBuf, bevy::remote::BrpError> {
    world
        .get_resource::<CvarFiles>()
        .and_then(|files| files.user.clone())
        .ok_or_else(|| internal_error("the game is not running in a project: there is no Saved/cvars.toml"))
}

fn file_kind(kind: &CvarKind) -> CvarFileKind {
    match kind {
        CvarKind::Bool => CvarFileKind::Bool,
        CvarKind::Int { .. } => CvarFileKind::Int,
        CvarKind::Float { .. } => CvarFileKind::Float,
        CvarKind::Enum { .. } | CvarKind::String => CvarFileKind::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use oxide_cvar::{CvarAppExt, CvarHelp};

    #[test]
    fn dev_variables_are_refused_only_in_shipping() {
        assert!(!is_shipping(None));
        assert!(!is_shipping(Some("development")));
        assert!(!is_shipping(Some("dev")));
        assert!(is_shipping(Some("dist")));
    }

    #[derive(Resource, Reflect, Clone, Debug, PartialEq)]
    #[reflect(Resource)]
    struct Sample {
        #[reflect(@CvarHelp("Test switch."))]
        enabled: bool,
        scale: f32,
    }

    impl Default for Sample {
        fn default() -> Self {
            Self { enabled: true, scale: 1.0 }
        }
    }

    fn temp_project(tag: &str) -> Project {
        let root = std::env::temp_dir().join(format!("oxide_runtime_cvars_{tag}_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        Project::create(&root, "Test").unwrap()
    }

    fn app(project: Option<&Project>, args: &[&str]) -> App {
        app_with(project, &[], args)
    }

    fn app_with(project: Option<&Project>, packed: &[(&str, &str)], args: &[&str]) -> App {
        let mut app = App::new();
        app.add_plugins(CvarPlugin);
        let packed = packed.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        load_startup_values(app.world_mut(), project, (packed, default()), args.iter().map(|a| a.to_string()).collect());
        app.register_cvars::<Sample>("t");
        app
    }

    #[test]
    fn startup_sources_stack_in_order() {
        let mut project = temp_project("order");
        project.config.cvars = toml::from_str("[t]
scale = 2.0
enabled = false").unwrap();
        std::fs::create_dir_all(project.root.join("Saved")).unwrap();
        std::fs::write(project.user_cvars_file(), "\"t.scale\" = 3.0
").unwrap();
        let app = app(Some(&project), &["--set", "t.enabled=1"]);
        let sample = app.world().resource::<Sample>();
        assert_eq!(*sample, Sample { enabled: true, scale: 3.0 });
        assert_eq!(cvar_info(app.world(), "t.scale").unwrap().source, CvarSource::User);
        assert_eq!(cvar_info(app.world(), "t.enabled").unwrap().source, CvarSource::CommandLine);
        std::fs::remove_dir_all(&project.root).unwrap();
    }

    /// From the project file while it is made, from the archive when it is shipped: the same.
    #[cfg(feature = "render")]
    #[test]
    fn the_values_of_each_quality_level_reach_the_renderer() {
        use oxide_render::scalability_groups::ProjectLevels;
        let mut project = temp_project("levels");
        *project.config.scalability.get_mut("ultra").unwrap() = toml::from_str("\"t.scale\" = 2.0").unwrap();
        let making = app(Some(&project), &[]);
        let index = oxide_project::pack::PackIndex::of(&project.config);
        let mut shipped = App::new();
        shipped.add_plugins(CvarPlugin);
        load_startup_values(shipped.world_mut(), None, (index.cvars, index.scalability), vec![]);
        let wanted = ProjectLevels([vec![], vec![], vec![], vec![("t.scale".to_owned(), "2.0".to_owned())]]);
        assert_eq!(*making.world().resource::<ProjectLevels>(), wanted);
        assert_eq!(*shipped.world().resource::<ProjectLevels>(), wanted);
        std::fs::remove_dir_all(&project.root).unwrap();
    }

    #[test]
    fn a_shipped_game_has_the_variables_of_its_project() {
        let app = app_with(None, &[("t.scale", "2"), ("t.enabled", "0")], &["--set", "t.enabled=1"]);
        assert_eq!(*app.world().resource::<Sample>(), Sample { enabled: true, scale: 2.0 });
        assert_eq!(cvar_info(app.world(), "t.scale").unwrap().source, CvarSource::Project);
    }

    #[test]
    fn broken_files_and_unknown_names_do_not_stop_the_game() {
        let mut project = temp_project("broken");
        project.config.cvars = toml::from_str("\"t.nope\" = 1
\"t.scale\" = \"lots\"").unwrap();
        std::fs::create_dir_all(project.root.join("Saved")).unwrap();
        std::fs::write(project.user_cvars_file(), "this is not = = toml").unwrap();
        let mut app = app(Some(&project), &["--set", "t.enabled=maybe", "--set", "x.y=1"]);
        app.update();
        assert_eq!(*app.world().resource::<Sample>(), Sample::default());
        std::fs::remove_dir_all(&project.root).unwrap();
    }

    #[test]
    fn brp_set_save_and_reset() {
        let project = temp_project("brp");
        let mut app = app(Some(&project), &["--set", "t.scale=0.5"]);
        let world = app.world_mut();

        let list = world.run_system_once_with(list_method, Some(json!({ "prefix": "t." }))).unwrap().unwrap();
        assert_eq!(list["cvars"].as_array().unwrap().len(), 2);
        assert!(list["text"].as_str().unwrap().contains("t.enabled  1"));

        let report = world.run_system_once_with(set_method, Some(json!({ "name": "t.enabled", "value": false }))).unwrap().unwrap();
        assert_eq!(report["value"], "0");
        assert!(!world.resource::<Sample>().enabled);

        // Saving overrides the command-line value and writes the file.
        let report = world.run_system_once_with(set_method, Some(json!({ "name": "t.scale", "value": "2", "save": true }))).unwrap().unwrap();
        assert_eq!(report["applied"]["when"], "now");
        assert_eq!(world.resource::<Sample>().scale, 2.0);
        let saved = std::fs::read_to_string(project.user_cvars_file()).unwrap();
        assert!(saved.contains("\"t.scale\" = 2.0"), "{saved}");

        let info = world.run_system_once_with(reset_method, Some(json!({ "name": "t.scale", "save": true }))).unwrap().unwrap();
        assert_eq!(info["source"], "default");
        assert_eq!(world.resource::<Sample>().scale, 1.0);
        assert!(!std::fs::read_to_string(project.user_cvars_file()).unwrap().contains("t.scale"));

        let err = world.run_system_once_with(get_method, Some(json!({ "name": "t.nope" }))).unwrap().unwrap_err();
        assert!(err.message.contains("unknown console variable"), "{}", err.message);
        std::fs::remove_dir_all(&project.root).unwrap();
    }

    #[test]
    fn saving_without_a_project_is_an_error() {
        let mut app = app(None, &[]);
        let result = app.world_mut().run_system_once_with(set_method, Some(json!({ "name": "t.scale", "value": 2, "save": true }))).unwrap();
        assert!(result.is_err());
        assert_eq!(app.world().resource::<Sample>().scale, 1.0);
    }

    #[test]
    fn methods_initialize_without_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(list_method).initialize(&mut world);
        IntoSystem::into_system(get_method).initialize(&mut world);
        IntoSystem::into_system(set_method).initialize(&mut world);
        IntoSystem::into_system(reset_method).initialize(&mut world);
    }
}
