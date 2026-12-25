use oxide_tarsia::actors::{ActorRoot, ActorSchema, ActorScript, ActorsKnown};
use oxide_tarsia::bytecode::BytecodeModule;
use oxide_tarsia::checker::ReferenceTarget;
use oxide_tarsia::diagnostic::Severity;
use oxide_tarsia::ide::{CompletionKind, IdeAnalysis, SemanticKind};
use oxide_tarsia::lexer::lex;
use oxide_tarsia::parser::parse;
use oxide_tarsia::project::TarsiaProject;
use oxide_tarsia::span::FileId;
use oxide_tarsia::types::{ComponentSchema, FieldSchema, Type, WorldSchema};
use oxide_tarsia::vm::{NullHost, StepOutcome, TaskInstance, Value, Vm, VmError};

const HUNTER_SRC: &str = r#"
component Hunter requires NavAgent {
    /// Maximum distance at which the player sees.
    @range(0.0..50.0) @unit("m")
    sight: float = 7.0
    chase_speed: float = 3.3
    patrol_speed: float = 2.2
    waypoints: [vec3] = []

    private last_seen: vec3? = none

    initial state Patrol {
        when let player = visible_player() {
            become Chase(player)
        }

        loop {
            for point in waypoints {
                NavAgent.move_to(point, speed: patrol_speed)
                wait 0.8s
            } else {
                wait tick
            }
        }
    }

    state Chase(target: entity) {
        sustained can_see(target) {
            loop {
                last_seen = target.Transform.position
                NavAgent.follow(target, speed: chase_speed)
                wait tick
            }
        }

        if let pos = last_seen {
            become Investigate(pos)
        } else {
            become Patrol
        }
    }

    state Investigate(pos: vec3) {
        when let player = visible_player() {
            become Chase(player)
        }
        defer { last_seen = none }

        NavAgent.move_to(pos, speed: chase_speed)
        wait 1.5s
        become Patrol
    }

    fn visible_player() -> entity? {
        let player = find_single(Player)?
        if can_see(player) { player } else { none }
    }

    fn can_see(target: entity) -> bool {
        let eye = Transform.position + vec3(0.0, 0.3, 0.0)
        let goal = target.Transform.position + vec3(0.0, 0.3, 0.0)
        distance(eye, goal) <= sight
            && !Physics.raycast_any(eye, goal, ignore: [self, target])
    }
}
"#;

#[test]
fn hunter_parses_checks_and_builds_state_graph() {
    let schema = WorldSchema::with_oxide_builtins();
    let analysis = IdeAnalysis::analyze(FileId(1), HUNTER_SRC, &schema);

    let errors: Vec<_> = analysis
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "Errori inattesi in Hunter: {errors:#?}");

    let graphs = analysis.state_graphs();
    assert_eq!(graphs.len(), 1);
    assert_eq!(graphs[0].owner, "Hunter");
    assert_eq!(graphs[0].nodes.len(), 3);
    assert!(graphs[0].edges.len() >= 4);
    assert!(analysis
        .semantic_tokens
        .iter()
        .any(|t| t.kind == SemanticKind::TemporalKeyword));
    assert!(analysis
        .semantic_tokens
        .iter()
        .any(|t| t.kind == SemanticKind::DocComment));
}

#[test]
fn ide_completion_recovers_on_incomplete_dot_and_become() {
    let schema = WorldSchema::with_oxide_builtins();

    let broken_dot = r#"
component Guard requires NavAgent {
    initial state Patrol {
        NavAgent.
    }
}
"#;
    let offset_dot = broken_dot.find("NavAgent.").unwrap() as u32 + "NavAgent.".len() as u32;
    let analysis = IdeAnalysis::analyze(FileId(2), broken_dot, &schema);
    let items = analysis.completions_at(offset_dot);
    assert!(items.iter().any(|i| i.label == "move_to" && i.kind == CompletionKind::Task));
    assert!(items.iter().any(|i| i.label == "speed" && i.kind == CompletionKind::Field));

    let broken_become = r#"
component Guard {
    initial state Patrol {
        become 
    }
    state Alert {
        wait tick
    }
}
"#;
    let offset_become = broken_become.find("become ").unwrap() as u32 + "become ".len() as u32;
    let analysis2 = IdeAnalysis::analyze(FileId(3), broken_become, &schema);
    let states = analysis2.completions_at(offset_become);
    assert!(states.iter().any(|i| i.label == "Alert" && i.kind == CompletionKind::State));
}

#[test]
fn ide_goto_definition_and_hover_work() {
    let schema = WorldSchema::with_oxide_builtins();
    let analysis = IdeAnalysis::analyze(FileId(4), HUNTER_SRC, &schema);

    let chase_call = HUNTER_SRC.find("become Chase").unwrap() as u32 + "become ".len() as u32;
    match analysis.goto_definition(chase_call) {
        Some(ReferenceTarget::SameFile(span)) => {
            let target_txt = &HUNTER_SRC[span.start as usize..span.end as usize];
            assert_eq!(target_txt, "Chase");
        }
        other => panic!("Expected SameFile(Chase), found {other:?}"),
    }

    let nav_call = HUNTER_SRC.find("NavAgent.move_to").unwrap() as u32 + "NavAgent.".len() as u32;
    assert!(matches!(
        analysis.goto_definition(nav_call),
        Some(ReferenceTarget::RustComponent { ref name, member: Some(ref m) })
        if name == "NavAgent" && m == "move_to"
    ));

    let hover = analysis.hover_at(nav_call).expect("hover su move_to");
    assert!(hover.documentation.is_some());
}

#[test]
fn checker_detects_infinite_loop_unreachable_state_and_recursive_task() {
    let schema = WorldSchema::with_oxide_builtins();
    let bad_src = r#"
component Bad {
    initial state Idle {
        loop {
            let x = 1
        }
    }
    state Ghost {
        wait tick
    }
    task spin() {
        spin()
    }
    fn sync_bad() {
        wait 1s
    }
}
"#;
    let analysis = IdeAnalysis::analyze(FileId(5), bad_src, &schema);
    let codes: Vec<_> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&"T0401"), "Missing insight for a loop without wait: {codes:?}");
    assert!(codes.contains(&"T0403"), "Missing insight for an unreachable state: {codes:?}");
    assert!(codes.contains(&"T0250"), "Missing error for task recursion: {codes:?}");
    assert!(codes.contains(&"T0213"), "Missing error for wait in fn: {codes:?}");
}

#[test]
fn vm_executes_state_wait_become_and_enforces_budget() {
    let src = r#"
component Counter {
    count: int = 0

    initial state StepOne {
        count += 1
        wait 0.5s
        become StepTwo
    }

    state StepTwo {
        count += 10
        wait forever
    }
}
"#;
    let lx = lex(FileId(6), src);
    let parsed = parse(FileId(6), &lx);
    let bc = BytecodeModule::compile(&parsed.module);
    let unit = &bc.units[0];
    let mut inst = TaskInstance::from_unit(unit);
    let vm = Vm::default();
    let mut host = NullHost::default();

    // Tick 1: increments count to 1, enters wait 0.5s
    let out1 = vm.step_tick(unit, &mut inst, 0.25, &mut host).unwrap();
    assert_eq!(out1, StepOutcome::WaitingDuration);
    assert_eq!(inst.fields["count"], Value::Int(1));

    // Tick 2 (0.25s): still waiting (0.5 - 0.25 = 0.25)
    let out2 = vm.step_tick(unit, &mut inst, 0.25, &mut host).unwrap();
    assert_eq!(out2, StepOutcome::WaitingDuration);

    // Tick 3 (0.25s): unblocks, moves to StepTwo, increments to 11 and stops
    let out3 = vm.step_tick(unit, &mut inst, 0.25, &mut host).unwrap();
    assert_eq!(out3, StepOutcome::WaitingForever);
    assert_eq!(inst.fields["count"], Value::Int(11));

    // Checks the instruction budget on an infinite loop
    let spin_src = r#"
component Spinner {
    initial state Spin {
        loop {
            let x = 1 + 2
        }
    }
}
"#;
    let lx2 = lex(FileId(7), spin_src);
    let parsed2 = parse(FileId(7), &lx2);
    let bc2 = BytecodeModule::compile(&parsed2.module);
    let unit2 = &bc2.units[0];
    let mut inst2 = TaskInstance::from_unit(unit2);
    let err = vm.step_tick(unit2, &mut inst2, 0.016, &mut host).unwrap_err();
    assert!(matches!(err, VmError::InstructionBudgetExceeded(_)));
}

#[test]
fn vm_executes_when_sustained_defer_race_sync_fn_and_for() {
    let src = r#"
fn double(x: int) -> int {
    x * 2
}

component Guard {
    alert: bool = false
    score: int = 0
    cleaned: bool = false

    initial state Patrol {
        when alert {
            become Alerted(double(5))
        }
        for i in 0..3 {
            score += i
        }
        wait tick
    }

    state Alerted(bonus: int) {
        defer {
            cleaned = true
        }
        score += bonus
        race {
            {
                wait 1.0s
                score += 100
            }
            {
                wait 0.2s
            }
        }
        become Done
    }

    state Done {
        wait forever
    }
}
"#;
    let lx = lex(FileId(8), src);
    let parsed = parse(FileId(8), &lx);
    let bc = BytecodeModule::compile(&parsed.module);
    let unit = &bc.units[0];
    let mut inst = TaskInstance::from_unit(unit);
    let vm = Vm::default();
    let mut host = NullHost::default();

    // Tick 1: Patrol runs `for i in 0..3` -> score = 0+1+2 = 3, then wait tick
    let out1 = vm.step_tick(unit, &mut inst, 0.1, &mut host).unwrap();
    assert_eq!(out1, StepOutcome::YieldedTick);
    assert_eq!(inst.fields["score"], Value::Int(3));

    // Activates the `when alert` guard -> moves to Alerted(10) -> score = 3 + 10 = 13, starts `race`
    inst.fields.insert("alert".into(), Value::Bool(true));
    let _ = vm.step_tick(unit, &mut inst, 0.1, &mut host).unwrap();
    assert_eq!(inst.fields["score"], Value::Int(13));
    assert_eq!(inst.fields["cleaned"], Value::Bool(false));

    // After 0.2s the fast branch of the `race` wins, runs `defer` (cleaned = true), moves to Done
    let _ = vm.step_tick(unit, &mut inst, 0.25, &mut host).unwrap();
    assert_eq!(inst.fields["cleaned"], Value::Bool(true));
    assert_eq!(inst.fields["score"], Value::Int(13));
}

#[test]
fn multi_file_use_and_live_patch_check_cleanly() {
    let mut proj = TarsiaProject::new();
    let math_id = proj.add_or_update(
        "scripts/math_ext.ox",
        r#"
pub fn add_bonus(x: int) -> int {
    x + 5
}
"#,
    );
    let main_id = proj.add_or_update(
        "scripts/hero.ox",
        r#"
use math_ext.add_bonus

component Hero {
    hp: int = 10

    initial state Idle {
        hp = add_bonus(hp)
        wait forever
    }
}
"#,
    );
    let patch_id = proj.add_or_update(
        "live/club.ox",
        r#"
patch Club {
    @node(10, 20)
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 120ms)
    signal knob = midi.cc(channel: 1, number: 21)

    bind Light("Stage Wash").intensity <- kick.range(0.0, 8000.0).smooth(20ms)
    bind RenderSettings.height_fog.density <- kick * knob
}
"#,
    );

    let schema = WorldSchema::with_oxide_builtins();
    let build = proj.check_and_compile(&schema);
    let errors: Vec<_> = build
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "Unexpected errors in the multi-file + live project: {errors:#?}");

    // Checks cross-file Ctrl+Click on `add_bonus`
    let main_file = proj.file(main_id).unwrap();
    let pr_main = parse(main_id, &lex(main_id, &main_file.source));
    let (imports, _) = proj.resolve_imports_for(main_id, &pr_main.module.uses, &schema);
    let analysis = IdeAnalysis::analyze_with_imports(main_id, &main_file.source, &schema, &imports);
    let call_off = main_file.source.find("add_bonus(hp)").unwrap() as u32 + 2;
    assert!(matches!(
        analysis.goto_definition(call_off),
        Some(ReferenceTarget::ScriptFile { file, .. }) if file == math_id
    ));

    // Checks the Live patch and semantic tokens
    let patch_file = proj.file(patch_id).unwrap();
    let patch_analysis = IdeAnalysis::analyze(patch_id, &patch_file.source, &schema);
    assert!(patch_analysis
        .diagnostics
        .iter()
        .all(|d| d.severity != Severity::Error));

    // Compiled multi-file execution: Hero calls add_bonus(10) -> hp = 15
    let unit = build.bytecode.units.iter().find(|u| u.name == "Hero").unwrap();
    let mut inst = TaskInstance::from_unit(unit);
    let vm = Vm::default();
    let mut host = NullHost::default();
    let _ = vm.step_tick(unit, &mut inst, 0.016, &mut host).unwrap();
    assert_eq!(inst.fields["hp"], Value::Int(15));

    // Checks binary serialization and re-reading of `.oxbc`
    let oxbc_bytes = build.bytecode.to_oxbc_bytes().expect("encode oxbc");
    assert_eq!(&oxbc_bytes[0..4], b"OXBC");
    let decoded = BytecodeModule::from_oxbc_bytes(&oxbc_bytes).expect("decode oxbc");
    assert_eq!(decoded.units.len(), build.bytecode.units.len());
}

#[oxide_tarsia::tarsia_fn(capability = "mod_safe")]
/// Weighted sum exposed to Tarsia through #[tarsia_fn].
pub fn weighted_sum(a: f32, b: f32, factor: i32) -> f32 {
    (a + b) * (factor as f32)
}

#[test]
fn tarsia_fn_macro_generates_schema_and_executes_in_vm() {
    let mut schema = WorldSchema::with_oxide_builtins();
    schema.register_tarsia_fn(WEIGHTED_SUM_TARSIA);

    let fn_schema = schema.functions.get("weighted_sum").expect("schema registrato");
    assert_eq!(fn_schema.params.len(), 3);
    assert!(fn_schema
        .rust_source
        .as_ref()
        .is_some_and(|loc| loc.file.contains("tarsia_core.rs")));

    let src = r#"
component MacroTester {
    out: float = 0.0

    initial state Run {
        out = weighted_sum(2.5, 1.5, 3)
        wait forever
    }
}
"#;
    let file = FileId(0);
    let pr = parse(file, &lex(file, src));
    let chk = oxide_tarsia::checker::check_module(&pr.module, &schema);
    assert!(chk.diagnostics.iter().all(|d| d.severity != Severity::Error));

    let bc = BytecodeModule::compile(&pr.module);
    let unit = &bc.units[0];
    let mut inst = TaskInstance::from_unit(unit);
    let mut vm = Vm::default();
    vm.custom_fns.register(WEIGHTED_SUM_TARSIA);
    let mut host = NullHost::default();
    vm.step_tick(unit, &mut inst, 0.016, &mut host).unwrap();
    assert_eq!(inst.fields["out"], Value::Float(12.0));
}

/// `camera.*` type-checks, and the modes reach the natives as their own text.
#[test]
fn camera_namespace_checks_and_passes_modes_as_text() {
    let schema = WorldSchema::with_oxide_builtins();
    let src = r#"
component Overlook {
    @unit("s")
    blend: float = 1.5

    initial state Show {
        camera.mode(TopDown, blend)
        wait 4s
        camera.mode(ThirdPerson, blend)
        camera.follow(self)
        camera.move_to(vec3(1.0, 2.0, 0.0))
        wait forever
    }
}
"#;
    let file = FileId(0);
    let pr = parse(file, &lex(file, src));
    assert!(pr.diagnostics.iter().all(|d| d.severity != Severity::Error), "{:?}", pr.diagnostics);
    let chk = oxide_tarsia::checker::check_module(&pr.module, &schema);
    let errors: Vec<_> = chk.diagnostics.iter().filter(|d| d.severity == Severity::Error).collect();
    assert!(errors.is_empty(), "{errors:?}");
    let bc = BytecodeModule::compile(&pr.module);
    let constants = &bc.units[0].constants;
    for mode in ["TopDown", "ThirdPerson"] {
        assert!(constants.contains(&Value::String(mode.into())), "{mode} in {constants:?}");
    }
}

/// Errors of one script, as `line [code] message`.
fn errors_of(source: &str) -> Vec<String> {
    errors_with(source, &WorldSchema::with_oxide_builtins())
}

fn errors_with(source: &str, schema: &WorldSchema) -> Vec<String> {
    use oxide_tarsia::span::LineIndex;

    let mut project = TarsiaProject::new();
    project.add_or_update("scripts/test.ox", source);
    let lines = LineIndex::new(source);
    project
        .check_and_compile(schema)
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| format!("{} [{}] {}", lines.line_col(d.span.start).line + 1, d.code, d.message))
        .collect()
}

/// The body of the only state of a component with a few fields.
fn errors_in_state(body: &str) -> Vec<String> {
    errors_of(&format!(
        "component Test requires NavAgent {{ speed: float = 1.0 points: [vec3] = [] label: string = \"\"\ninitial state Run {{\n{body}\nwait forever }} }}"
    ))
}

#[test]
fn a_field_that_does_not_exist_is_an_error() {
    assert_eq!(errors_in_state("log(Transform.position.banana)"), ["3 [T0224] `vec3` has no field `banana`"]);
    assert_eq!(errors_in_state("log(vec2(1.0, 2.0).z)"), ["3 [T0224] `vec2` has no field `z`"]);
    assert_eq!(errors_in_state("log(Transform.positon)"), ["3 [T0224] `Transform` has no field `positon`"]);
    assert_eq!(errors_in_state("log(points.size)"), ["3 [T0224] `[vec3]` has no field `size`"]);
    assert_eq!(errors_in_state("log(points.shuffle())"), ["3 [T0225] `[vec3]` has no function `shuffle`"]);
    assert_eq!(errors_in_state("log(label.length)"), ["3 [T0224] `string` has no field `length`"]);
    assert_eq!(errors_in_state("log(Transform.rotation.x)"), ["3 [T0224] `quat` has no field `x`"]);
    assert_eq!(errors_in_state("let d = 1.5s\nlog(d.minutes)"), ["4 [T0224] `Duration` has no field `minutes`"]);
    assert_eq!(errors_in_state("log(self.speed)"), ["3 [T0224] An entity has no component `speed`"]);
}

#[test]
fn a_function_that_does_not_exist_is_an_error() {
    assert_eq!(errors_in_state("this_function_is_missing(1)"), ["3 [T0225] There is no function `this_function_is_missing`"]);
    assert_eq!(errors_in_state("Physics.raycast(self)"), ["3 [T0225] `Physics` has no function `raycast`"]);
    assert_eq!(errors_in_state("NavAgent.fly_to(vec3(0.0, 0.0, 0.0))"), ["3 [T0225] `NavAgent` has no function `fly_to`"]);
    assert_eq!(errors_in_state("log(lfo(sine, period: 2.0))"), ["3 [T0225] `lfo` works only in the signals and binds of a patch"]);
    assert_eq!(errors_in_state("log(speed.floor())"), ["3 [T0225] `floor` works only in the signals of a patch"]);
    assert_eq!(errors_in_state("log(clock.beats)"), ["3 [T0224] `clock.beats` is a function: call it, `clock.beats(...)`"]);
    assert_eq!(errors_in_state("self.NavAgent.move_to(vec3(0.0, 0.0, 0.0), speed: 1.0)").len(), 1);
}

#[test]
fn a_name_close_to_the_right_one_is_suggested() {
    let schema = WorldSchema::with_oxide_builtins();
    let source = "component Test { initial state Run { log(distnce(Transform.positon, Transform.scale)) wait forever } }";
    let analysis = IdeAnalysis::analyze(FileId(1), source, &schema);
    let helps: Vec<_> = analysis.diagnostics.iter().filter_map(|d| d.help.as_deref()).collect();
    assert!(helps.contains(&"Did you mean `distance`?"), "{helps:?}");
    assert!(helps.contains(&"Did you mean `position`?"), "{helps:?}");
}

#[test]
fn a_script_reads_the_public_fields_of_another() {
    let source = r#"
component Plate { down: bool = false private weight: float = 0.0 }

component Gate {
    open: bool = false
    initial state Closed {
        for plate in entities with Plate {
            if plate.Plate.down { open = true }
            if plate.Plate.broken { open = false }
            if plate.Plate.weight > 1.0 { open = false }
            if Plate.down { open = false }
        }
        if let other = find_single(Plate) {
            open = other.Plate.down
            log(other.Transform.position.z)
        }
        log(Gate.open)
        wait forever
    }
}
"#;
    assert_eq!(
        errors_of(source),
        [
            "9 [T0224] `Plate` has no field `broken`",
            "10 [T0226] `Plate.weight` is private",
            "11 [T0226] `Plate.down` cannot be read here: it would always be `none`",
            "17 [T0226] `Gate.open` cannot be read here: it would always be `none`",
        ]
    );
    assert_eq!(errors_in_state("log(NavAgent.speed)"), ["3 [T0226] `NavAgent.speed` cannot be read here: it would always be `none`"]);
    assert_eq!(errors_in_state("let t = self.Transform\nlog(t)").len(), 1);
}

#[test]
fn what_follows_a_wrong_name_is_not_reported_again() {
    assert_eq!(errors_in_state("let a = missing(1)\nlet b = a.x + a.foo.bar\nspeed = b\nlog(a.do_it(b))").len(), 1);
    assert_eq!(errors_in_state("speed = Transform.position.banana.peel + 1.0").len(), 1);
    // The parser speaks of what is not written yet.
    assert!(errors_in_state("NavAgent.\n").iter().all(|e| !e.contains("<error>")));
}

#[test]
fn what_works_in_the_game_is_not_an_error() {
    let body = r#"
        let near = min(speed, max(1.0, abs(sin(time()) * cos(fixed_dt()) + sqrt(4.0))))
        log(points.len + points.len())
        if points.is_empty() { log("empty") }
        Transform.rotate_z(mix(0.0, near, 0.5))
        Transform.position.x
        log(self.Transform.position.y)
        camera.follow(Entity("Boss"))
        if let p = find_single(Player) { log(distance(p.Transform.position, Transform.position)) }
        send SomewhereElse(near, Transform.position)
        let spark = spawn { Transform(position: Transform.position) }
        despawn(spark)
    "#;
    assert_eq!(errors_in_state(body), Vec::<String>::new());
    let source = r#"
system Director {
    waves: int = 0
    initial state Run { waves = next(waves) wait forever }
    fn next(n: int) -> int { n + 1 }
    on tick(dt: Duration) { log(dt.seconds() + dt.seconds) }
    on SomewhereElse(near, place) { log(place.x) }
}
"#;
    assert_eq!(errors_of(source), Vec::<String>::new());
}

#[test]
fn spawn_says_what_it_cannot_do() {
    let source = |spawn: &str| {
        format!("component Spark {{ life: Duration = 1s owner: entity? = none }}\ncomponent Other {{ size: float = 1.0 }}\ncomponent Test {{ initial state S {{ {spawn} wait forever }} }}")
    };
    for fine in [
        "spawn { Transform(position: vec3(1.0, 0.0, 0.0), scale: vec3(2.0, 2.0, 2.0)), Spark(life: 0.4s, owner: self) }",
        "spawn { Spark }",
        "spawn Spark { Transform.position: Transform.position, life: 0.4s }",
        "spawn Spark { position: Transform.position, Spark.life: 0.4s }",
    ] {
        assert_eq!(errors_of(&source(fine)), Vec::<String>::new(), "{fine}");
    }
    for (wrong, error) in [
        ("spawn { Lifetime(0.4s) }", "3 [T0231] Say which field of `Lifetime` takes this value"),
        ("spawn { Spark(0.4s) }", "3 [T0231] Say which field of `Spark` takes this value"),
        ("spawn { Spark(lite: 0.4s) }", "3 [T0231] `Spark` has no field `lite`"),
        ("spawn { Spark(life: true) }", "3 [T0229] `life` of `Spark` is `Duration`, found `bool`"),
        ("spawn { Spark(life: 1s), Other(size: 2.0) }", "3 [T0231] An entity runs one script: it has `Spark` already"),
        ("spawn Spark { Other.size: 2.0 }", "3 [T0231] `spawn Spark` cannot write `Other.size`"),
        ("spawn Spark { lief: 2s }", "3 [T0231] `Spark` has no field `lief`"),
        ("for (mut tf: Transform, s: Spark) in entities { log(1) }", "3 [T0232] The components of an entity cannot be taken apart in the `for` yet: these names have no value"),
    ] {
        assert_eq!(errors_of(&source(wrong)), [error], "{wrong}");
    }
}

#[test]
fn a_function_of_the_game_is_known_from_its_sources() {
    let folder = std::env::temp_dir().join(format!("oxide_tarsia_fns_{}", std::process::id()));
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join("src/main.rs"), "#[tarsia_fn]\npub fn gold() -> f32 { 0.0 }\n#[tarsia_fn(name = \"quest.start\")]\nfn start(name: String) {}\n").unwrap();
    let source = "component Shop { initial state Open { log(gold()) quest.start(\"intro\") quest.stop() wait forever } }";
    let mut schema = WorldSchema::with_oxide_builtins();
    assert_eq!(errors_with(source, &schema).len(), 3);
    schema.add_rust_fns(&folder);
    assert_eq!(errors_with(source, &schema), ["1 [T0225] `quest` has no function `stop`"]);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn the_length_of_a_list_is_read_also_as_a_call() {
    let src = "component Path { points: [int] = [4, 5, 6] a: int = 0 b: int = 0 empty: bool = true secs: float = 0.0\n\
               initial state Run { a = points.len b = points.len() empty = points.is_empty() let d = 1.5s secs = d.seconds() wait forever } }";
    let parsed = parse(FileId(9), &lex(FileId(9), src));
    let bc = BytecodeModule::compile(&parsed.module);
    let unit = &bc.units[0];
    let mut inst = TaskInstance::from_unit(unit);
    let mut host = NullHost::default();
    Vm::default().step_tick(unit, &mut inst, 0.1, &mut host).unwrap();
    assert_eq!(inst.fields["a"], Value::Int(3));
    assert_eq!(inst.fields["b"], Value::Int(3));
    assert_eq!(inst.fields["empty"], Value::Bool(false));
    assert_eq!(inst.fields["secs"], Value::Float(1.5));
}

/// Every script of the demo games and of the templates compiles without errors.
#[test]
fn the_scripts_of_the_repository_have_no_errors() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut scripts = 0;
    for folder in ["games", "templates"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap().flatten() {
            let content = entry.path().join("Content");
            let mut project = TarsiaProject::new();
            if !content.is_dir() || project.load_dir(&content).is_err() || project.files().is_empty() {
                continue;
            }
            scripts += project.files().len();
            let mut schema = WorldSchema::with_oxide_builtins();
            schema.add_rust_fns(&entry.path());
            let build = project.check_and_compile(&schema);
            let errors: Vec<_> = build.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| &d.message).collect();
            assert!(errors.is_empty(), "{}: {errors:?}", entry.path().display());
        }
    }
    assert!(scripts >= 10, "only {scripts} scripts found");
}

/// The fields of a component after some ticks of its script.
fn fields_after(source: &str, ticks: usize) -> std::collections::HashMap<String, Value> {
    assert_eq!(errors_of(source), Vec::<String>::new());
    let parsed = parse(FileId(9), &lex(FileId(9), source));
    let bc = BytecodeModule::compile(&parsed.module);
    let unit = &bc.units[0];
    let mut inst = TaskInstance::from_unit(unit);
    let mut host = NullHost::default();
    for _ in 0..ticks {
        Vm::default().step_tick(unit, &mut inst, 0.1, &mut host).unwrap();
    }
    inst.fields.into_iter().collect()
}

#[test]
fn an_axis_of_a_vector_is_written() {
    let fields = fields_after(
        "component Test { place: vec3 = vec3(1.0, 2.0, 3.0) flat: vec2 = vec2(1.0, 2.0) half: vec3 = vec3(0.0, 0.0, 0.0) back: vec3 = vec3(0.0, 0.0, 0.0)\n\
         initial state Run { place.z = 9.0 place.x += 0.5 flat.y *= 4.0 let mut local = place local.y = 0.0 half = local / 2.0 back = -local wait forever } }",
        1,
    );
    assert_eq!(fields["place"], Value::Vec3([1.5, 2.0, 9.0]));
    assert_eq!(fields["flat"], Value::Vec2([1.0, 8.0]));
    assert_eq!(fields["half"], Value::Vec3([0.75, 0.0, 4.5]));
    assert_eq!(fields["back"], Value::Vec3([-1.5, 0.0, -9.0]));
}

#[test]
fn blends_and_lists_do_what_they_say() {
    let fields = fields_after(
        "component Test { points: [int] = [4, 5, 6] mid: vec3 = vec3(0.0, 0.0, 0.0) number: float = 0.0 second: int = 0 seventh: int = 0 outside: bool = false two: int = 0 sum: int = 0 odd: int = 0 all: int = 0\n\
         initial state Run {\n\
           mid = lerp(vec3(0.0, 0.0, 0.0), vec3(2.0, 4.0, 6.0), 0.5)\n number = lerp(1, 2.0, 0.25)\n\
           if let p = points.get(1) { second = p }\n if let p = points.cycled().get(6) { seventh = p }\n\
           if let p = points.get(3) { outside = false } else { outside = true }\n two = points.take(2).len\n\
           for p in points.cycled().take(5) { sum += p }\n for p in points { if p == 5 { continue } odd += p }\n\
           for p in points.shuffled() { all += p }\n wait forever } }",
        1,
    );
    assert_eq!(fields["mid"], Value::Vec3([1.0, 2.0, 3.0]));
    assert_eq!(fields["number"], Value::Float(1.25));
    assert_eq!(fields["second"], Value::Int(5));
    assert_eq!(fields["seventh"], Value::Int(4));
    assert_eq!(fields["outside"], Value::Bool(true));
    assert_eq!(fields["two"], Value::Int(2));
    assert_eq!(fields["sum"], Value::Int(24), "4 5 6 4 5");
    assert_eq!(fields["odd"], Value::Int(10), "`continue` goes on with the next item");
    assert_eq!(fields["all"], Value::Int(15));
}

#[test]
fn a_default_is_a_value_that_is_known() {
    let fields = fields_after("component Test { a: vec3 = -vec3(1.0, 2.0, 3.0) * 2.0 b: [vec2] = [vec2(1.0, 0.0)] c: float = 1.0 / 4.0 initial state Run { wait forever } }", 1);
    assert_eq!(fields["a"], Value::Vec3([-2.0, -4.0, -6.0]));
    assert_eq!(fields["b"], Value::List(vec![Value::Vec2([1.0, 0.0])]));
    assert_eq!(fields["c"], Value::Float(0.25));
    assert_eq!(errors_of("component Test { at: float = time() }"), ["1 [T0230] `at` cannot start from this"]);
}

#[test]
fn what_cannot_be_written_is_an_error() {
    let of_state = |body: &str| errors_in_state(&format!("if let other = find_single(Player) {{\n{body}\n}}"));
    assert_eq!(of_state("other.Transform.position.x = 1.0"), ["4 [T0227] A script moves only its own entity"]);
    assert_eq!(errors_in_state("points.len = 3"), ["3 [T0227] `len` cannot be written"]);
    assert_eq!(errors_in_state("Transform.position.z = 2.0\nself.Transform.position += vec3(1.0, 0.0, 0.0)"), Vec::<String>::new());
    let source = "component Plate { down: bool = false }\ncomponent Gate { initial state Run {\nfor p in entities with Plate { p.Plate.down = true }\nwait forever } }";
    assert_eq!(errors_of(source), ["3 [T0227] `Plate.down` belongs to another script, which alone writes it"]);
    let source = "system Director { initial state Run {\nTransform.position = vec3(0.0, 0.0, 0.0)\nwait forever } }";
    assert_eq!(errors_of(source), ["2 [T0227] A system has no entity of its own to move"]);
}

#[test]
fn the_arguments_of_a_function_are_checked() {
    assert_eq!(errors_in_state("log(distance(self.Transform.position))"), ["3 [T0228] `distance` takes 2 arguments, 1 given"]);
    assert_eq!(errors_in_state("log(abs(1.0, 2.0))"), ["3 [T0228] `abs` takes 1 argument, 2 given"]);
    assert_eq!(errors_in_state("NavAgent.move_to(1.0)"), ["3 [T0229] `point` of `NavAgent.move_to` wants `vec3`, found `float`"]);
    assert_eq!(errors_in_state("NavAgent.move_to(vec3(0.0, 0.0, 0.0), quick: 1.0)").len(), 1);
    assert_eq!(errors_in_state("log(points.get(\"a\"))"), ["3 [T0229] `index` of `get` wants `int`, found `string`"]);
    assert_eq!(
        errors_in_state("log(lerp(vec3(0.0, 0.0, 0.0), 1.0, 0.5))"),
        ["3 [T0229] `lerp` goes between two values of one type, found `vec3` and `float`"]
    );
    // What has a value of its own can be left out.
    assert_eq!(errors_in_state("NavAgent.move_to(vec3(0.0, 0.0, 0.0))\nlog(lerp(1, 2.5, 0.5))"), Vec::<String>::new());
    let source = "event Hit(power: float)\ncomponent Test { initial state Run {\nsend Hit(\"hard\")\nsend Hit()\nsend Hit(2.0)\nwait forever } }";
    let errors = errors_of(source);
    assert_eq!(errors.len(), 2, "{errors:?}");
}

/// Two orcs' actors, a door, and what the game says of its Rust components.
fn schema_with_actors(known: ActorsKnown) -> WorldSchema {
    let field = |name: &str, ty: Type| FieldSchema { name: name.into(), ty, doc: None, unit: None, range: None, cvar: None };
    let health = ComponentSchema { name: "Health".into(), doc: None, fields: vec![field("current", Type::Float)], methods: vec![], rust_source: None };
    let actor = |actor: &str, script: &str| ActorSchema {
        actor: actor.into(),
        doc: Some("Green and angry.".into()),
        root: Some(ActorRoot { script: Some(ActorScript { script: script.into(), component: String::new() }), components: vec![health.clone()] }),
        source: None,
    };
    let mut schema = WorldSchema::with_oxide_builtins();
    schema.actors = vec![
        actor("enemies/orc.oxactor", "ai/orc.ox"),
        actor("a/Lamp.oxactor", ""),
        actor("b/Lamp.oxactor", ""),
        ActorSchema { actor: "Enemies/Turret".into(), ..Default::default() },
    ];
    schema.actors_known = known;
    if known == ActorsKnown::All {
        schema.rust_components.insert("Health".into(), health);
        let light = ComponentSchema { name: "PointLight".into(), doc: None, fields: vec![field("intensity", Type::Float)], methods: vec![], rust_source: None };
        schema.rust_components.insert("PointLight".into(), light);
    }
    schema
}

const ORC: &str = "component Orc {\n    /// Metres per second.\n    speed: float = 1.0\n    target: entity? = none\n    private anger: int = 0\n}\n";

/// The diagnostics of a script that spawns actors, beside the script of the orc.
fn spawning(body: &str, known: ActorsKnown) -> (Vec<String>, oxide_tarsia::bytecode::BytecodeModule) {
    let mut project = TarsiaProject::new();
    project.add_or_update("ai/orc.ox", ORC);
    project.add_or_update("spawner.ox", format!("component Spawner {{ kind: actor = \"\" number: int = 1 initial state S {{ {body} wait forever }} }}"));
    let build = project.check_and_compile(&schema_with_actors(known));
    let shown = build.diagnostics.iter().filter(|d| d.code.starts_with("T02"));
    let mark = |d: &oxide_tarsia::diagnostic::Diagnostic| if d.severity == Severity::Error { "" } else { "warning " };
    (shown.map(|d| format!("{}[{}] {}", mark(d), d.code, d.message)).collect(), build.bytecode)
}

#[test]
fn spawn_knows_the_actors_and_their_fields() {
    for fine in [
        "spawn Orc",
        "let orc = spawn Orc { position: vec3(1.0, 0.0, 0.0), speed: 3, target: self }",
        "spawn Orc { Orc.speed: 3.0, Health.current: 5, Transform.scale: vec3(2.0, 2.0, 2.0) }",
        "spawn \"enemies/orc.oxactor\" { speed: 3.0 }",
        "spawn \"a/Lamp.oxactor\" { rotation: Transform.rotation }",
        "spawn Turret { ammo: 3 }",
        "spawn (kind) { speed: 3.0, whatever: true }",
        "spawn (\"Orc\")",
        "spawn { PointLight(intensity: 800.0) }",
        "spawn Orc { PointLight.intensity: 800.0 }",
    ] {
        assert_eq!(spawning(fine, ActorsKnown::All).0, Vec::<String>::new(), "{fine}");
    }
    for (wrong, error) in [
        ("spawn Orc { sped: 3.0 }", "[T0231] `orc` has no field `sped`"),
        ("spawn Orc { anger: 3 }", "[T0231] `orc` has no field `anger`"),
        ("spawn Orc { speed: true }", "[T0229] `speed` of `orc` is `float`, found `bool`"),
        ("spawn Orc { position: 3.0 }", "[T0229] `position` of `Transform` is `vec3`, found `float`"),
        ("spawn Orc { current: 3.0 }", "[T0231] `orc` has no field `current`"),
        ("spawn Orc { Health.curent: 3.0 }", "[T0231] `Health` has no field `curent`"),
        ("spawn Orc { Health.current: self }", "[T0229] `current` of `Health` is `float`, found `entity<Spawner>`"),
        ("spawn Orc { Helth.current: 3.0 }", "[T0231] There is no component `Helth`"),
        ("spawn Orc { Spawner.number: 3 }", "[T0231] `spawn orc` cannot write `Spawner.number`"),
        ("spawn Lamp", "[T0234] `Lamp` can be 2 actors: `a/Lamp.oxactor`, `b/Lamp.oxactor`"),
        ("spawn Goblin", "[T0235] There is no actor `Goblin`"),
        ("spawn \"enemies/ork.oxactor\"", "[T0235] There is no actor `enemies/ork.oxactor`"),
        ("spawn (number)", "[T0236] `spawn (…)` takes an `actor`, found `int`"),
        ("spawn { PointLight(brightness: 1.0) }", "[T0231] `PointLight` has no field `brightness`"),
    ] {
        assert_eq!(spawning(wrong, ActorsKnown::All).0, [error], "{wrong}");
    }
}

/// Without the game some actors and the Rust components are not known: what may be right
/// does not stop an import.
#[test]
fn without_the_game_only_what_is_certain_is_an_error() {
    let of = |body: &str| spawning(body, ActorsKnown::Files).0;
    assert_eq!(of("spawn Goblin { rage: 3 }"), ["warning [T0235] There is no actor `Goblin` among the files of the project"]);
    assert_eq!(of("spawn \"enemies/ork.oxactor\""), ["[T0235] There is no actor `enemies/ork.oxactor`"]);
    assert_eq!(of("spawn Orc { Health.max: 3.0 }"), ["warning [T0233] Has `Health` a field `max`?"]);
    assert_eq!(of("spawn Orc { PointLight.intensity: 3.0 }"), Vec::<String>::new());
    assert_eq!(of("spawn Orc { speed: true }"), ["[T0229] `speed` of `orc` is `float`, found `bool`"]);
}

#[test]
fn the_name_of_an_actor_becomes_its_path() {
    use oxide_tarsia::bytecode::{Op, SpawnOp};
    let spawned = |body: &str| {
        let bytecode = spawning(body, ActorsKnown::Files).1;
        let unit = bytecode.units.iter().find(|unit| unit.name == "Spawner").unwrap();
        let what = unit.code.iter().find_map(|op| if let Op::EmitSpawn { what, .. } = op { Some(*what) } else { None }).unwrap();
        match what {
            SpawnOp::Actor(name) => format!("actor {}", unit.strings[name as usize]),
            SpawnOp::Component(name) => format!("component {}", unit.strings[name as usize]),
            other => format!("{other:?}").split('(').next().unwrap().to_owned(),
        }
    };
    // The component of the same name is what the actor runs.
    assert_eq!(spawned("spawn Orc"), "actor enemies/orc.oxactor");
    assert_eq!(spawned("spawn Turret { }"), "actor Enemies/Turret");
    assert_eq!(spawned("spawn Goblin"), "actor Goblin");
    assert_eq!(spawned("spawn Spawner"), "component Spawner");
    assert_eq!(spawned("spawn (kind)"), "Value");
    assert_eq!(spawned("spawn { Orc(speed: 2.0) }"), "Components");
}

/// What the VM asks of the game.
#[test]
fn the_vm_asks_for_the_actor_with_its_values() {
    use oxide_tarsia::vm::{HostBridge, Spawn, TaskInstance, Vm};
    #[derive(Default)]
    struct Host(Vec<(Spawn, Vec<(String, Value)>)>);
    impl HostBridge for Host {
        fn call_native(&mut self, _: &str, _: &[Value]) -> Value {
            Value::None
        }
        fn emit_send(&mut self, _: &str, _: Vec<Value>, _: Option<u64>) {}
        fn emit_spawn(&mut self, what: Spawn, fields: Vec<(String, Value)>) -> u64 {
            self.0.push((what, fields));
            self.0.len() as u64
        }
    }
    let (_, bytecode) = spawning("let orc = spawn Orc { speed: 1.0 + 2.0, target: self } kind = \"Enemies/Turret\" spawn (kind) spawn Orc { target: orc }", ActorsKnown::All);
    let unit = bytecode.units.iter().find(|unit| unit.name == "Spawner").unwrap();
    let mut host = Host::default();
    Vm::default().step_tick(unit, &mut TaskInstance::from_unit(unit), 0.1, &mut host).unwrap();
    let orc = Spawn::Actor("enemies/orc.oxactor".into());
    assert_eq!(
        host.0,
        [
            (orc.clone(), vec![("speed".into(), Value::Float(3.0)), ("target".into(), Value::Entity(0))]),
            (Spawn::Actor("Enemies/Turret".into()), vec![]),
            (orc, vec![("target".into(), Value::Entity(1))]),
        ]
    );
}

#[test]
fn a_field_can_hold_an_actor() {
    let (diagnostics, bytecode) = spawning("wait tick", ActorsKnown::All);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let unit = bytecode.units.iter().find(|unit| unit.name == "Spawner").unwrap();
    let kind = unit.fields.iter().find(|field| field.name == "kind").unwrap();
    assert!(kind.is_actor());

    let errors = |field: &str| errors_with(&format!("component Spawner {{ {field} }}"), &schema_with_actors(ActorsKnown::All));
    assert_eq!(errors("kind: actor"), Vec::<String>::new());
    assert_eq!(errors("kind: actor = \"enemies/orc.oxactor\""), Vec::<String>::new());
    assert_eq!(errors("kind: actor? = none"), Vec::<String>::new());
    assert_eq!(errors("kind: actor = \"enemies/ork.oxactor\""), ["1 [T0235] There is no actor `enemies/ork.oxactor`"]);
    assert_eq!(errors("kind: actor = 3"), ["1 [T0203] Initial value of `kind` has type `int`, expected `actor`"]);
}

/// The editor beside the text: what can be written, what it is and where it is.
#[test]
fn the_editor_knows_the_actors() {
    let schema = schema_with_actors(ActorsKnown::All);
    let mut project = TarsiaProject::new();
    let orc = project.add_or_update("ai/orc.ox", ORC);
    let at_cursor = |body: &str| {
        let mut project = TarsiaProject::new();
        project.add_or_update("ai/orc.ox", ORC);
        let text = format!("component Spawner {{ initial state S {{ {body}");
        let file = project.add_or_update("spawner.ox", text.replace('|', ""));
        let (imports, _) = project.resolve_imports_for(file, &[], &schema);
        let source = text.replace('|', "");
        let analysis = IdeAnalysis::analyze_with_imports(file, &source, &schema, &imports);
        let items = analysis.completions_at(text.find('|').unwrap() as u32);
        items.into_iter().map(|item| item.insert_text).collect::<Vec<_>>()
    };
    assert_eq!(at_cursor("spawn |"), ["\"a/Lamp.oxactor\" { }", "\"b/Lamp.oxactor\" { }", "Turret { }", "orc { }", "Spawner { }"]);
    assert_eq!(at_cursor("spawn \"enemies/o|"), ["orc.oxactor"]);
    let fields = ["speed: ", "target: ", "position: ", "rotation: ", "scale: ", "Health."];
    assert_eq!(at_cursor("spawn Orc { |"), fields);
    assert_eq!(at_cursor("spawn Orc { speed: max(1.0, 2.0), po|"), fields);
    assert_eq!(at_cursor("spawn \"enemies/orc.oxactor\" { |"), fields);
    assert_eq!(at_cursor("spawn Orc { Health.|"), ["current: "]);
    assert_eq!(at_cursor("spawn (kind) { |"), fields[2..5]);
    assert_eq!(at_cursor("spawn { |"), ["Transform()", "Spawner()", "Health()", "PointLight()"]);
    assert_eq!(at_cursor("spawn { PointLight(|"), ["intensity: "]);
    assert!(at_cursor("spawn Orc { speed: |").contains(&"distance()".to_owned()), "a value, not a field");

    let source = "component Spawner { initial state S { spawn Orc { speed: 3.0, Health.current: 2.0 } wait forever } }";
    let file = project.add_or_update("spawner.ox", source);
    let (imports, _) = project.resolve_imports_for(file, &[], &schema);
    let analysis = IdeAnalysis::analyze_with_imports(file, source, &schema, &imports);
    let on = |word: &str| source.find(word).unwrap() as u32 + 1;
    let hover = analysis.hover_at(on("Orc")).unwrap();
    assert_eq!((hover.title.as_str(), hover.type_sig.as_str()), ("actor orc", "actor"));
    assert!(hover.documentation.unwrap().contains("Green and angry."));
    assert!(matches!(analysis.goto_definition(on("Orc")), Some(ReferenceTarget::Actor { actor, .. }) if actor == "enemies/orc.oxactor"));
    let hover = analysis.hover_at(on("speed")).unwrap();
    assert_eq!((hover.title.as_str(), hover.documentation.as_deref()), ("speed: float", Some("Metres per second.")));
    assert!(matches!(analysis.goto_definition(on("speed")), Some(ReferenceTarget::ScriptFile { file, .. }) if file == orc));
    assert!(matches!(analysis.goto_definition(on("current")), Some(ReferenceTarget::RustComponent { member: Some(member), .. }) if member == "current"));
}
