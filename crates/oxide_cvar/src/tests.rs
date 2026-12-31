use super::*;
use bevy::ecs::system::IntoSystem;

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
enum Format {
    #[default]
    Small,
    Large,
}

#[derive(Reflect, Clone, Debug, PartialEq)]
struct Quality {
    probes: u32,
    #[reflect(@CvarFlags::DEV)]
    debug: bool,
}

#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource)]
struct TestSettings {
    #[reflect(@CvarRange::new(0.0, 4.0), @CvarHelp("Scales every distance."))]
    scale: f32,
    enabled: bool,
    format: Format,
    label: String,
    #[reflect(@CvarFlags::RESTART)]
    pool_mb: u16,
    #[reflect(@CvarFlags::GAMEPLAY)]
    gravity: f64,
    #[reflect(@CvarFlags::READ_ONLY)]
    gpu_memory: u64,
    #[reflect(@CvarSkip)]
    hidden: i32,
    /// Not supported: no variable.
    offsets: Vec<f32>,
    quality: Quality,
}

impl Default for TestSettings {
    fn default() -> Self {
        Self {
            scale: 1.0,
            enabled: true,
            format: Format::Small,
            label: "base".into(),
            pool_mb: 64,
            gravity: 9.81,
            gpu_memory: 8192,
            hidden: 3,
            offsets: Vec::new(),
            quality: Quality { probes: 16, debug: false },
        }
    }
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(CvarPlugin).register_cvars::<TestSettings>("t");
    app
}

fn settings(app: &App) -> &TestSettings {
    app.world().resource::<TestSettings>()
}

#[test]
fn fields_become_named_variables() {
    let app = app();
    let registry = app.world().resource::<CvarRegistry>();
    assert_eq!(
        registry.names(),
        [
            "t.enabled",
            "t.format",
            "t.gpu_memory",
            "t.gravity",
            "t.label",
            "t.pool_mb",
            "t.quality.debug",
            "t.quality.probes",
            "t.scale",
        ]
    );
    let info = cvar_info(app.world(), "T.Scale").unwrap();
    assert_eq!(info.value.as_deref(), Some("1"));
    assert_eq!(info.default, "1");
    assert_eq!(info.source, CvarSource::Default);
    assert_eq!(info.help, "Scales every distance.");
    assert_eq!(info.range, Some(CvarRange::new(0.0, 4.0)));
    assert_eq!(cvar_info(app.world(), "t.quality.debug").unwrap().flags, ["dev"]);
    assert_eq!(list_cvars(app.world(), "t.quality").len(), 2);
}

#[test]
fn values_convert_from_text() {
    let mut app = app();
    let world = app.world_mut();
    set_cvar(world, "t.enabled", "off", CvarSource::Runtime).unwrap();
    set_cvar(world, "t.format", "LARGE", CvarSource::Runtime).unwrap();
    set_cvar(world, "t.label", "new", CvarSource::Runtime).unwrap();
    set_cvar(world, "t.quality.probes", " 32 ", CvarSource::Runtime).unwrap();
    let report = set_cvar(world, "t.scale", "9", CvarSource::Runtime).unwrap();
    assert!(report.clamped);
    assert_eq!(report.value, "4");
    assert_eq!(report.applied, CvarApplied::Now);

    let current = settings(&app);
    assert!(!current.enabled);
    assert_eq!(current.format, Format::Large);
    assert_eq!(current.label, "new");
    assert_eq!(current.quality.probes, 32);
    assert_eq!(current.scale, 4.0);

    // Variants can also be chosen by position.
    set_cvar(app.world_mut(), "t.format", "0", CvarSource::Runtime).unwrap();
    assert_eq!(settings(&app).format, Format::Small);
    assert!(set_cvar(app.world_mut(), "t.format", "2", CvarSource::Runtime).is_err());
}

#[test]
fn invalid_values_change_nothing() {
    let mut app = app();
    let world = app.world_mut();
    for (name, value) in [("t.enabled", "maybe"), ("t.format", "Medium"), ("t.quality.probes", "-1"), ("t.scale", "abc")] {
        let err = set_cvar(world, name, value, CvarSource::Runtime).unwrap_err();
        assert!(matches!(err, CvarError::Invalid { .. }), "{name}={value}: {err}");
    }
    assert_eq!(*settings(&app), TestSettings::default());
    assert_eq!(cvar_info(app.world(), "t.enabled").unwrap().source, CvarSource::Default);
}

#[test]
fn unknown_names_suggest_similar_ones() {
    let mut app = app();
    let err = set_cvar(app.world_mut(), "x.probes", "1", CvarSource::Runtime).unwrap_err();
    assert_eq!(err, CvarError::Unknown { name: "x.probes".into(), suggestions: vec!["t.quality.probes".into()] });
}

#[test]
fn higher_sources_win_and_reset_falls_back() {
    let mut app = app();
    let world = app.world_mut();
    set_cvar(world, "t.scale", "2", CvarSource::CommandLine).unwrap();
    let report = set_cvar(world, "t.scale", "3", CvarSource::Project).unwrap();
    assert_eq!(report.applied, CvarApplied::Overridden(CvarSource::CommandLine));
    assert_eq!(world.resource::<TestSettings>().scale, 2.0);

    set_cvar(world, "t.scale", "0.5", CvarSource::Runtime).unwrap();
    assert_eq!(world.resource::<TestSettings>().scale, 0.5);

    reset_cvar(world, "t.scale", CvarSource::Runtime).unwrap();
    assert_eq!(world.resource::<TestSettings>().scale, 2.0);
    reset_cvar(world, "t.scale", CvarSource::CommandLine).unwrap();
    assert_eq!(world.resource::<TestSettings>().scale, 3.0);
    assert_eq!(cvar_info(world, "t.scale").unwrap().source, CvarSource::Project);
    reset_cvar(world, "t.scale", CvarSource::Project).unwrap();
    assert_eq!(world.resource::<TestSettings>().scale, 1.0);

    assert_eq!(set_cvar(world, "t.scale", "1", CvarSource::Default).unwrap_err(), CvarError::DefaultSource);
}

#[test]
fn read_only_and_dev_are_enforced() {
    let mut app = app();
    let world = app.world_mut();
    assert!(matches!(set_cvar(world, "t.gpu_memory", "1", CvarSource::Runtime), Err(CvarError::ReadOnly(_))));
    set_cvar(world, "t.quality.debug", "1", CvarSource::Runtime).unwrap();
    world.resource_mut::<CvarRegistry>().allow_dev = false;
    assert!(matches!(set_cvar(world, "t.quality.debug", "0", CvarSource::Runtime), Err(CvarError::DevOnly(_))));
}

#[test]
fn restart_and_gameplay_wait_after_startup() {
    let mut app = app();
    // Before startup they take effect immediately.
    set_cvar(app.world_mut(), "t.pool_mb", "128", CvarSource::CommandLine).unwrap();
    assert_eq!(settings(&app).pool_mb, 128);
    app.update();
    assert!(app.world().resource::<CvarRegistry>().is_started());

    let world = app.world_mut();
    let report = set_cvar(world, "t.pool_mb", "256", CvarSource::Runtime).unwrap();
    assert_eq!(report.applied, CvarApplied::NextRestart);
    assert_eq!(world.resource::<TestSettings>().pool_mb, 128);
    assert!(cvar_info(world, "t.pool_mb").unwrap().pending_restart);
    // Going back to the current value removes the wait.
    reset_cvar(world, "t.pool_mb", CvarSource::Runtime).unwrap();
    assert!(!cvar_info(world, "t.pool_mb").unwrap().pending_restart);

    let report = set_cvar(world, "t.gravity", "1.62", CvarSource::Runtime).unwrap();
    assert_eq!(report.applied, CvarApplied::NextFixedTick);
    assert_eq!(world.resource::<TestSettings>().gravity, 9.81);
    world.run_schedule(FixedFirst);
    assert_eq!(app.world().resource::<TestSettings>().gravity, 1.62);
}

#[test]
fn presets_wait_for_registration() {
    let mut app = App::new();
    app.add_plugins(CvarPlugin);
    let world = app.world_mut();
    preset_cvar(world, "t.scale", "2.5", CvarSource::CommandLine).unwrap();
    preset_cvar(world, "t.nope", "1", CvarSource::CommandLine).unwrap();
    app.register_cvars::<TestSettings>("t");
    assert_eq!(settings(&app).scale, 2.5);
    assert_eq!(cvar_info(app.world(), "t.scale").unwrap().source, CvarSource::CommandLine);
    // At the end of startup the unknown name goes to the log and the queue empties.
    app.update();
    assert!(app.world().resource::<CvarRegistry>().is_started());
}

#[test]
fn unchanged_values_do_not_trigger_change_detection() {
    let mut app = app();
    app.update();
    let tick = app.world().resource_ref::<TestSettings>().last_changed();
    app.update();
    set_cvar(app.world_mut(), "t.enabled", "1", CvarSource::Runtime).unwrap();
    assert_eq!(app.world().resource_ref::<TestSettings>().last_changed(), tick);
    set_cvar(app.world_mut(), "t.enabled", "0", CvarSource::Runtime).unwrap();
    assert_ne!(app.world().resource_ref::<TestSettings>().last_changed(), tick);
}

#[test]
fn changes_are_announced() {
    let mut app = app();
    app.update();
    set_cvar(app.world_mut(), "t.label", "base", CvarSource::Runtime).unwrap();
    set_cvar(app.world_mut(), "t.label", "x", CvarSource::Runtime).unwrap();
    let messages = app.world().resource::<Messages<CvarChanged>>();
    let sent: Vec<_> = messages.iter_current_update_messages().cloned().collect();
    assert_eq!(sent, [CvarChanged { name: "t.label".into(), value: "x".into(), source: CvarSource::Runtime }]);
}

#[test]
fn list_is_readable() {
    let mut app = app();
    set_cvar(app.world_mut(), "t.scale", "2", CvarSource::CommandLine).unwrap();
    let text = format_cvar_list(&list_cvars(app.world(), "t.s"));
    assert_eq!(text, "t.scale  2  command_line  Scales every distance.\n");
}

#[test]
fn set_args_are_parsed() {
    let args = ["--set", "r.a=1", "--fullscreen", "--set=r.b= x ", "--set", "no_equals_sign"].map(String::from);
    assert_eq!(parse_set_args(args), [("r.a".into(), "1".into()), ("r.b".into(), " x ".into())]);
}

#[test]
fn systems_initialize_without_conflicts() {
    let mut world = World::new();
    IntoSystem::into_system(registry::finish_startup).initialize(&mut world);
    IntoSystem::into_system(registry::apply_gameplay_cvars).initialize(&mut world);
}

#[test]
fn commands_run_with_their_arguments() {
    let mut app = app();
    app.add_console_command("echo", "<text>", "Repeats the text.", |_, args| Ok(args.join(" ")))
        .add_console_command("fail", "", "Always fails.", |_, _| Err("it failed".into()));
    let world = app.world_mut();
    assert_eq!(run_console_line(world, "ECHO a  \"b c\"").unwrap(), "a b c");
    assert_eq!(run_console_line(world, "fail"), Err(CommandError::Failed("it failed".into())));
    assert!(list_commands(world).iter().any(|info| info.name == "echo"));
    let help = run_console_line(world, "help").unwrap();
    assert!(help.contains("echo <text>") && help.contains("Repeats the text."), "{help}");
    assert_eq!(run_console_line(world, "help echo").unwrap(), "echo <text>: Repeats the text.");
}

#[test]
fn the_console_line_also_reads_and_sets_variables() {
    let mut app = app();
    let world = app.world_mut();
    assert_eq!(run_console_line(world, "t.enabled 0").unwrap(), "t.enabled = 0");
    assert_eq!(run_console_line(world, "t.enabled").unwrap(), "t.enabled = 0 (runtime)");
    assert!(run_console_line(world, "t.scale ?").unwrap().starts_with("t.scale: Scales every distance."));
    assert!(run_console_line(world, "help t.scale").unwrap().contains("Default: 1"));
    let err = run_console_line(world, "nosuchthing 1").unwrap_err();
    assert_eq!(err.to_string(), "Unknown command or variable: nosuchthing");
    let err = run_console_line(world, "scale").unwrap_err();
    assert!(err.to_string().contains("t.scale"), "{err}");
    assert_eq!(run_console_line(world, "   "), Err(CommandError::Empty));
}

#[test]
fn lines_split_on_spaces_outside_quotes() {
    assert_eq!(split_line(r#"screenshot "my shot.png"  now"#), vec!["screenshot", "my shot.png", "now"]);
    assert_eq!(split_line(r#"a """#), vec!["a", ""]);
    assert!(split_line("   ").is_empty());
}

/// A variable named after a keyword.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource)]
struct NamedSettings {
    #[reflect(@CvarName("virtual"))]
    virtual_maps: bool,
}

#[test]
fn a_variable_may_have_a_name_its_field_cannot() {
    let mut app = App::new();
    app.add_plugins(CvarPlugin).register_cvars::<NamedSettings>("n");
    set_cvar(app.world_mut(), "n.virtual", "1", CvarSource::Runtime).unwrap();
    assert!(app.world().resource::<NamedSettings>().virtual_maps);
    assert!(set_cvar(app.world_mut(), "n.virtual_maps", "0", CvarSource::Runtime).is_err());
}
