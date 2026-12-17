//! Named, switchable optimization passes at the Problem (esm-libraries-spec
//! §2.5.14, API_SPEC §5.8 "`passes`"): `ProblemOptions::passes` reaches the
//! build, a solve with any one backend pass off (or all of them) has the bits
//! of the default build, and the compiler report lists the document passes
//! and then the backend passes of the backend that built the right-hand side.
//! The tape-level check against the per-cell oracle, per pass and per
//! executor, is `simulate_array/tape/passes_tests.rs`.

#![cfg(all(feature = "solve", not(target_arch = "wasm32")))]

use earthsci_ast::{
    Compiler, EsmProblem, PassLevel, PassSwitches, ProblemOptions, Rhs, SolveOptions, esm_problem,
    optimization_passes, solve,
};

use crate::common;

const FIXTURE: &str = "bench/interp_bracket/interp_bracket_const_compose_N59.esm";

fn build(compiler: Compiler, passes: PassSwitches) -> EsmProblem {
    let path = common::repo_root().join(FIXTURE);
    esm_problem(
        path.as_path(),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            passes,
            rhs: Rhs::Always,
            ..Default::default()
        },
    )
    .expect("builds")
}

fn bits(p: &EsmProblem) -> Vec<Vec<u64>> {
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.5, 1.0]),
        ..Default::default()
    };
    solve(p, &opts)
        .expect("solves")
        .state
        .iter()
        .map(|r| r.iter().map(|x| x.to_bits()).collect())
        .collect()
}

fn backend_passes() -> impl Iterator<Item = &'static str> {
    optimization_passes()
        .iter()
        .filter(|p| p.level == PassLevel::Backend)
        .map(|p| p.name)
}

#[test]
fn the_report_lists_document_passes_then_the_tape_passes() {
    let p = build(Compiler::Native, PassSwitches::new());
    let report = p.compiler_report();
    let names: Vec<_> = report.passes().iter().map(|r| r.name).collect();
    let want: Vec<_> = optimization_passes()
        .iter()
        .filter(|i| i.level == PassLevel::Document || i.backends.contains(&"tape"))
        .map(|i| i.name)
        .collect();
    assert_eq!(names, want);
    let pd = report.pass("projection_pushdown").unwrap();
    assert_eq!(
        (pd.level, pd.backend, pd.ran),
        (PassLevel::Document, None, false)
    );
    for r in report
        .passes()
        .iter()
        .filter(|r| r.level == PassLevel::Backend)
    {
        assert_eq!(r.backend, Some("tape"), "{}", r.name);
        assert!(r.ran, "{} runs by default", r.name);
    }
    assert!(report.pass("count_fold").unwrap().fired > 0);
    // Power lowering runs by default; the fixture has no power it rewrites.
    let pl = report.pass("power_lowering").unwrap();
    assert_eq!(
        (pl.level, pl.backend, pl.ran, pl.fired),
        (PassLevel::Document, None, true, 0)
    );
}

#[test]
fn the_interpreter_reports_only_the_document_passes() {
    let p = build(Compiler::Interpreter, PassSwitches::new());
    let names: Vec<_> = p
        .compiler_report()
        .passes()
        .iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(names, ["projection_pushdown", "power_lowering"]);
}

#[test]
fn each_backend_pass_off_solves_to_the_same_bits() {
    let reference = bits(&build(Compiler::Native, PassSwitches::new()));
    for name in backend_passes() {
        let p = build(
            Compiler::Native,
            PassSwitches::new().with(name, false).unwrap(),
        );
        let r = p.compiler_report().pass(name).expect("reported");
        assert!(!r.ran && r.fired == 0, "{name}: {r:?}");
        assert_eq!(bits(&p), reference, "{name} off");
    }
    let all_off = build(
        Compiler::Native,
        PassSwitches::new().all_off(PassLevel::Backend),
    );
    assert_eq!(bits(&all_off), reference, "every backend pass off");
}

#[test]
fn switches_name_passes_and_nothing_else() {
    assert!(PassSwitches::parse("no_such_pass=off").is_err());
    assert!(PassSwitches::parse("fuse=maybe").is_err());
    assert!(PassSwitches::new().with("no_such_pass", true).is_err());
    let s = PassSwitches::parse("fuse=off, count_fold=on").unwrap();
    assert_eq!(s.is_on("fuse"), Ok(false));
    assert_eq!(s.is_on("count_fold"), Ok(true));
    assert_eq!(
        s.is_on("narrow"),
        Ok(true),
        "a pass not named runs at its default"
    );
    assert_eq!(PassSwitches::parse(&s.to_string()).unwrap(), s);
}
