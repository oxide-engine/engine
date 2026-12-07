//! Console variables nel gioco: registro, valori di avvio e metodi BRP.
//!
//! All'avvio entrano, dalla priorità più bassa: `[cvars]` del file di progetto,
//! `Saved/cvars.toml` del progetto, `--set nome=valore` dalla riga di
//! comando. Un file rotto, un nome sconosciuto o un valore sbagliato finiscono
//! nel log: il gioco parte comunque. Vedi `docs/console-variables.md`.

use crate::assets::{PACK_ARG, PROJECT_ARG};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_cvar::{CvarKind, CvarPlugin, CvarSource, cvar_info, format_cvar_list, list_cvars, preset_cvar, reset_cvar, set_cvar};
use oxide_project::Project;
use oxide_project::cvars::{CvarFileKind, flatten, read_file, write_value};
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

/// Dove sta `Saved/cvars.toml`, se il gioco gira dentro un progetto.
#[derive(Resource, Default, Clone)]
pub struct CvarFiles {
    pub user: Option<PathBuf>,
}

/// Il registro, i valori di avvio e le variabili del motore.
pub(crate) struct CvarGluePlugin;

impl Plugin for CvarGluePlugin {
    fn build(&self, app: &mut App) {
        // Anche Tarsia lo aggiunge se manca: chi arriva prima lo crea.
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
        app.world_mut().get_resource_or_init::<oxide_cvar::CvarRegistry>().allow_dev = dev_allowed(option_env!("OXIDE_PROFILE"));
        load_startup_values(app.world_mut(), project.as_ref(), args);
    }

    fn finish(&self, app: &mut App) {
        // Dopo il `build` di tutti i plugin: le risorse esistono e hanno già
        // i valori degli argomenti propri (per esempio `--oxide-patina-hardware-rt`).
        #[cfg(feature = "render")]
        if app.world().contains_resource::<oxide_render::patina::PatinaSettings>() {
            use oxide_cvar::CvarAppExt;
            app.register_cvars::<oxide_render::patina::PatinaSettings>("r.patina");
        }
        #[cfg(not(feature = "render"))]
        let _ = app;
    }
}

/// Le variabili DEV valgono ovunque tranne che nelle build Shipping (profilo
/// `dist`, che `oxide_build` passa come `OXIDE_PROFILE`).
fn dev_allowed(profile: Option<&str>) -> bool {
    profile != Some("dist")
}

/// Valori di avvio: `[cvars]` del progetto, `Saved/cvars.toml`, `--set`.
/// Ogni problema finisce nel log; niente blocca l'avvio.
pub(crate) fn load_startup_values(world: &mut World, project: Option<&Project>, args: Vec<String>) {
    let mut startup = Vec::new();
    if let Some(project) = project {
        startup.extend(flatten(&project.config.cvars).into_iter().map(|(name, value)| (name, value, CvarSource::Project)));
        let user = project.user_cvars_file();
        match read_file(&user) {
            Ok(values) => startup.extend(values.into_iter().map(|(name, value)| (name, value, CvarSource::User))),
            Err(err) => warn!("console variables: {err:#}"),
        }
        world.insert_resource(CvarFiles { user: Some(user) });
    } else {
        world.init_resource::<CvarFiles>();
    }
    startup.extend(oxide_cvar::parse_set_args(args).into_iter().map(|(name, value)| (name, value, CvarSource::CommandLine)));
    for (name, value, source) in startup {
        if let Err(err) = preset_cvar(world, &name, &value, source) {
            warn!("{err} (from {source})");
        }
    }
}

/// La radice del progetto: `--oxide-project`, `OXIDE_PROJECT` (l'editor lo
/// imposta) o la cartella corrente. Il gioco distribuito (archivio `.oxpak`)
/// non ha un progetto.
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
        // Salvare vuol dire "da ora vale questo": i valori di questa sessione
        // (runtime e riga di comando) non devono coprirlo. Il valore è già
        // passato dal controllo, quindi toglierli non perde niente di valido.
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
        assert!(dev_allowed(None));
        assert!(dev_allowed(Some("development")));
        assert!(dev_allowed(Some("dev")));
        assert!(!dev_allowed(Some("dist")));
    }

    #[derive(Resource, Reflect, Clone, Debug, PartialEq)]
    #[reflect(Resource)]
    struct Prova {
        #[reflect(@CvarHelp("Test switch."))]
        enabled: bool,
        scale: f32,
    }

    impl Default for Prova {
        fn default() -> Self {
            Self { enabled: true, scale: 1.0 }
        }
    }

    fn temp_project(tag: &str) -> Project {
        let root = std::env::temp_dir().join(format!("oxide_runtime_cvars_{tag}_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        Project::create(&root, "Prova").unwrap()
    }

    fn app(project: Option<&Project>, args: &[&str]) -> App {
        let mut app = App::new();
        app.add_plugins(CvarPlugin);
        load_startup_values(app.world_mut(), project, args.iter().map(|a| a.to_string()).collect());
        app.register_cvars::<Prova>("t");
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
        let prova = app.world().resource::<Prova>();
        assert_eq!(*prova, Prova { enabled: true, scale: 3.0 });
        assert_eq!(cvar_info(app.world(), "t.scale").unwrap().source, CvarSource::User);
        assert_eq!(cvar_info(app.world(), "t.enabled").unwrap().source, CvarSource::CommandLine);
        std::fs::remove_dir_all(&project.root).unwrap();
    }

    #[test]
    fn broken_files_and_unknown_names_do_not_stop_the_game() {
        let mut project = temp_project("broken");
        project.config.cvars = toml::from_str("\"t.nope\" = 1
\"t.scale\" = \"tanto\"").unwrap();
        std::fs::create_dir_all(project.root.join("Saved")).unwrap();
        std::fs::write(project.user_cvars_file(), "questo non è = = toml").unwrap();
        let mut app = app(Some(&project), &["--set", "t.enabled=forse", "--set", "x.y=1"]);
        app.update();
        assert_eq!(*app.world().resource::<Prova>(), Prova::default());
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
        assert!(!world.resource::<Prova>().enabled);

        // Salvare scavalca il valore della riga di comando e scrive il file.
        let report = world.run_system_once_with(set_method, Some(json!({ "name": "t.scale", "value": "2", "save": true }))).unwrap().unwrap();
        assert_eq!(report["applied"]["when"], "now");
        assert_eq!(world.resource::<Prova>().scale, 2.0);
        let saved = std::fs::read_to_string(project.user_cvars_file()).unwrap();
        assert!(saved.contains("\"t.scale\" = 2.0"), "{saved}");

        let info = world.run_system_once_with(reset_method, Some(json!({ "name": "t.scale", "save": true }))).unwrap().unwrap();
        assert_eq!(info["source"], "default");
        assert_eq!(world.resource::<Prova>().scale, 1.0);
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
        assert_eq!(app.world().resource::<Prova>().scale, 1.0);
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
