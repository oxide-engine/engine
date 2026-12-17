use oxide_tarsia::bytecode::BytecodeModule;
use oxide_tarsia::checker::ReferenceTarget;
use oxide_tarsia::diagnostic::Severity;
use oxide_tarsia::ide::{CompletionKind, IdeAnalysis, SemanticKind};
use oxide_tarsia::lexer::lex;
use oxide_tarsia::parser::parse;
use oxide_tarsia::span::FileId;
use oxide_tarsia::types::WorldSchema;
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
    use oxide_tarsia::project::TarsiaProject;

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
