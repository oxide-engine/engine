//! Benchmark di Tarsia: tempi di compilazione/ricarica e costi per tick su 1.000 entità.

use std::time::Instant;

use oxide_tarsia::bytecode::BytecodeModule;
use oxide_tarsia::diagnostic::Severity;
use oxide_tarsia::lexer::lex;
use oxide_tarsia::parser::parse;
use oxide_tarsia::project::TarsiaProject;
use oxide_tarsia::span::FileId;
use oxide_tarsia::types::WorldSchema;
use oxide_tarsia::vm::{NullHost, TaskInstance, Vm};

const SAMPLE: &str = r#"
component PatrolUnit {
    speed: float = 3.0
    dist: float = 0.0
    dir: float = 1.0

    initial state Walk {
        loop {
            dist += speed * 0.016 * dir
            if dist > 10.0 {
                dir = -1.0
            } else if dist < 0.0 {
                dir = 1.0
            }
            wait tick
        }
    }
}
"#;

fn main() {
    let schema = WorldSchema::with_oxide_builtins();

    // 1. Misura compilazione + check di progetto
    let t_compile = Instant::now();
    let mut proj = TarsiaProject::new();
    proj.add_or_update("scripts/patrol.ox", SAMPLE);
    let build = proj.check_and_compile(&schema);
    let compile_us = t_compile.elapsed().as_micros();
    assert!(!build
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error));

    // 2. Misura 1.000 entità attive per 100 tick
    let lx = lex(FileId(0), SAMPLE);
    let pr = parse(FileId(0), &lx);
    let bc = BytecodeModule::compile(&pr.module);
    let unit = &bc.units[0];
    let vm = Vm::default();
    let mut host = NullHost::default();
    let mut instances: Vec<TaskInstance> = (0..1000).map(|_| TaskInstance::from_unit(unit)).collect();

    let t_run = Instant::now();
    let ticks = 100;
    for _ in 0..ticks {
        for inst in &mut instances {
            vm.step_tick(unit, inst, 0.016, &mut host).unwrap();
        }
    }
    let total_run_us = t_run.elapsed().as_micros();
    let per_tick_ms = (total_run_us as f64 / ticks as f64) / 1000.0;

    println!("Tarsia compile+check: {compile_us} us");
    println!("Tarsia 1000 entities: {per_tick_ms:.3} ms/tick (avg over {ticks} ticks)");
}
