//! The compiled (XLA) right-hand side against the interpreter, over the
//! `compiled_rhs` conformance tier's own fixtures and probes.
//!
//! This is the in-crate half of the phase-2 gate. The cross-language half is
//! `scripts/run-compiled-rhs-conformance.py --engine compiled`, which compares
//! the same numbers against the Julia-interpreter golden; here the reference
//! is THIS crate's interpreter (`SolveRhs::oracle`), so a
//! divergence localizes to the emitter rather than to the two bindings'
//! evaluators.
//!
//! Three things are asserted, and the third is the one that keeps the file
//! honest:
//!
//! 1. every fixture the emitter lowers agrees with the interpreter inside its
//!    manifest tolerance class, at every manifest probe;
//! 2. every fixture it refuses names a rule and a reason — a refusal with an
//!    empty rule would reach the tier's report as an unattributable exclusion;
//! 3. the SET of lowered fixtures is exactly the list below. Coverage that
//!    silently shrinks is the failure mode a pass/refuse-agnostic test cannot
//!    see: without this, an emitter that refused everything would be green.
//!
//! The whole file is behind the `xla` feature and additionally skips (loudly,
//! not silently) when `XLA_EXTENSION_DIR` is unset.
#![cfg(feature = "xla")]

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use earthsci_ast::load_string;
use earthsci_ast::simulate_array::{ArrayCompiled, SolveRhs};
use earthsci_ast::xla_runtime::{CompileRhsError, CompiledRhs};
use serde_json::Value;

use crate::common;

/// Fixture ids the emitter is expected to lower completely. Anything else in
/// the manifest must refuse, by name — see assertion 3 in the module docs.
///
/// As of the `Instr::ConstArray` / `Instr::Reduce` tape growth this is EVERY
/// fixture in the tier. The four that used to refuse — `elementwise_gather`,
/// `explicit_gather`, `pde_inline_observed_rank2`,
/// `pde_inline_observed_param_rank2` — did so because their `const` data was
/// array-valued, which the lowering bailed on wholesale; the emitter needed no
/// change beyond an arm for the new instruction.
const EXPECTED_LOWERED: &[&str] = &[
    "elementwise_gather",
    "explicit_gather",
    "diffusion_1d_dirichlet_n4",
    "diffusion_1d_neumann_n4",
    "diffusion_1d_zero_gradient_n4",
    "diffusion_1d_robin_n4",
    "diffusion_1d_periodic_n4",
    "diffusion_1d_periodic_n8",
    "diffusion_2d_dirichlet_n3",
    "advection_1d_periodic_n4",
    "events_cross_system_meteorology",
    "expr_graphs_variable_deps",
    "pde_inline_observed_indexed_lhs",
    "pde_inline_observed_rank2",
    "pde_inline_observed_param_rank2",
    "pde_inline_observed_state_dependent",
    "mount_rename_atm_column",
    "mount_rename_soil_column",
    "units_registry_grammar",
    // Added by the fixture the tier gained after this list was written; the Rust
    // lowering and the fixture landed on separate branches, so nothing had ever
    // run one against the other until the two were merged.
    "datetime_log10",
];

fn manifest() -> Value {
    let p = common::repo_root().join("tests/conformance/compiled_rhs/manifest.json");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()));
    serde_json::from_str(&text).expect("manifest parses")
}

/// `true` when the XLA runtime is configured on this machine. The extension is
/// a separately-fetched 144 MB release; a developer without it must get a
/// message, not a failure and not a silent pass.
fn runtime_available() -> bool {
    if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
        eprintln!(
            "SKIP: XLA_EXTENSION_DIR is unset, so there is no XLA runtime to test \
             against. Fetch one with scripts/fetch-xla-extension.sh and re-run with \
             --features xla."
        );
        return false;
    }
    true
}

fn build(path: &Path) -> Rc<ArrayCompiled> {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let file = load_string(&text).unwrap_or_else(|e| panic!("load {}: {e:?}", path.display()));
    Rc::new(
        ArrayCompiled::from_file(&file)
            .unwrap_or_else(|e| panic!("compile {}: {e:?}", path.display())),
    )
}

/// The per-cell oracle over `compiled` with `params` over its defaults: the
/// reference, and the positional parameter vector `CompiledRhs` reads.
fn oracle(compiled: &Rc<ArrayCompiled>, params: &HashMap<String, f64>) -> SolveRhs {
    SolveRhs::oracle(Rc::clone(compiled), params)
}

/// `|got - want| <= atol + rtol * |want|` with the manifest's classes. The
/// `reduction` class's `atol` is SCALED by the probe's largest magnitude, so
/// an exact zero beside a large entry is not given an impossible bound (the
/// tier README's reading 7).
fn within(class: &str, got: f64, want: f64, scale: f64) -> bool {
    let (rtol, atol) = match class {
        "algebraic" => (1e-13, 1e-300),
        "transcendental" => (1e-12, 1e-300),
        "reduction" => (1e-11, 1e-14 * scale),
        "float32" => (1e-5, 1e-30),
        other => panic!("unknown tolerance class {other:?}"),
    };
    if got == want {
        return true;
    }
    (got - want).abs() <= atol + rtol * want.abs()
}

/// What one fixture did.
enum Outcome {
    /// Lowered; carries the worst `|got - want| / tolerance` ratio seen.
    Ok {
        worst: f64,
        probes: usize,
    },
    Refused {
        rule: String,
        reason: String,
    },
}

fn run_fixture(fx: &Value) -> Outcome {
    let rel = fx["path"].as_str().expect("fixture.path");
    let class = fx["tolerance_class"].as_str().expect("tolerance_class");
    let path = common::repo_root().join("tests").join(rel);
    let compiled = build(&path);
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => {
            return Outcome::Refused {
                rule: e.rule,
                reason: e.reason,
            };
        }
        Err(CompileRhsError::Runtime(m)) => panic!("{rel}: xla runtime: {m}"),
    };
    let names: Vec<String> = compiled.state_variable_names().to_vec();
    let params: HashMap<String, f64> = HashMap::new();
    let param_vec = oracle(&compiled, &params).params().to_vec();

    let mut worst = 0.0f64;
    let mut probes = 0usize;
    for probe in fx["rhs_probes"].as_array().expect("rhs_probes") {
        let pid = probe["id"].as_str().unwrap_or("?");
        let t = probe["t"].as_f64().unwrap_or(0.0);
        let state_obj = probe["state"].as_object().expect("probe.state");
        let u: Vec<f64> = names
            .iter()
            .map(|n| {
                let bare = n.split_once('.').map(|x| x.1).unwrap_or(n);
                state_obj
                    .get(n)
                    .or_else(|| state_obj.get(bare))
                    .and_then(Value::as_f64)
                    .unwrap_or_else(|| panic!("{rel} probe {pid}: no state for {bare}"))
            })
            .collect();
        let want = oracle(&compiled, &params).eval(&u, t);
        let got = program.eval(&u, &param_vec, t).expect("compiled eval");
        assert_eq!(got.len(), want.len(), "{rel} probe {pid}: length");
        let scale = want.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
            assert!(
                within(class, *g, *w, scale),
                "{rel} probe {pid} element {} ({}): compiled {g:e} vs interpreter {w:e} \
                 (class {class})",
                i,
                names[i]
            );
            let denom = match class {
                "reduction" => 1e-14 * scale + 1e-11 * w.abs(),
                "transcendental" => 1e-12 * w.abs(),
                _ => 1e-13 * w.abs(),
            };
            if denom > 0.0 {
                worst = worst.max((g - w).abs() / denom);
            }
        }
        probes += 1;
    }
    Outcome::Ok { worst, probes }
}

#[test]
fn compiled_rhs_matches_the_interpreter_over_the_tier() {
    if !runtime_available() {
        return;
    }
    let m = manifest();
    let mut lowered: HashSet<String> = HashSet::new();
    let mut refused: Vec<(String, String, String)> = Vec::new();
    for fx in m["fixtures"].as_array().expect("fixtures") {
        let id = fx["id"].as_str().expect("id").to_string();
        match run_fixture(fx) {
            Outcome::Ok { worst, probes } => {
                eprintln!("{id:38} ok   {probes} probes, worst {worst:.3e} of tolerance");
                lowered.insert(id);
            }
            Outcome::Refused { rule, reason } => {
                assert!(!rule.is_empty(), "{id}: refusal with no rule named");
                assert!(!reason.is_empty(), "{id}: refusal with no reason");
                eprintln!("{id:38} refused (rule {rule}): {reason}");
                refused.push((id, rule, reason));
            }
        }
    }
    let expected: HashSet<String> = EXPECTED_LOWERED.iter().map(|s| s.to_string()).collect();
    let missing: Vec<&String> = expected.difference(&lowered).collect();
    let extra: Vec<&String> = lowered.difference(&expected).collect();
    assert!(
        missing.is_empty(),
        "fixtures that used to lower now refuse: {missing:?} (refusals were {refused:?})"
    );
    assert!(
        extra.is_empty(),
        "fixtures now lower that EXPECTED_LOWERED does not list: {extra:?} — coverage \
         grew; add them to the list (and to `compiled_required` in the manifest, which \
         the tier coordinator owns)"
    );
}

/// A model with a `Fallback` rule is a HARD refusal naming the rule, never a
/// mixed run and never a silent pass.
///
/// The fixture is a CAUSAL SELF-REFERENCE whose self-read sits inside an
/// array-valued part of its cell body (a nested `faq` over `j`): the tape
/// lowers a recurrence as a sweep that evaluates each self-read one scalar
/// cell at a time, so this rule stays a `Fallback`. (A plain recurrence is on
/// the tape now and runs where the program has a check channel. See
/// [`a_recurrence_sweep_is_refused_by_name`].)
#[test]
fn a_fallback_rule_is_refused_by_name() {
    if !runtime_available() {
        return;
    }
    let text = r#"{
        "esm": "2.0.0",
        "metadata": {"name": "XlaFallback"},
        "index_sets": {"steps": {"kind": "interval", "size": 4}},
        "models": {"R": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "default": 1.0},
                "s": {"type": "unknown", "units": "1", "shape": ["steps"]}
            },
            "equations": [
                {"lhs": "s", "rhs": {
                    "op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": {"from": "steps"}},
                    "expr": {"op": "ifelse", "args": [
                        {"op": "<=", "args": ["k", 1]},
                        1.0,
                        {"op": "index", "args": [
                            {"op": "faq", "args": [], "output_idx": ["j"],
                             "ranges": {"j": [1, 2]},
                             "expr": {"op": "*", "args": [
                                 {"op": "index", "args": ["s", {"op": "-", "args": ["k", 1]}]},
                                 "j"]}},
                            2]}
                    ]}}},
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                 "rhs": {"op": "*", "args": [-0.01, "u", {"op": "index", "args": ["s", 4]}]}}
            ]
        }}
    }"#;
    let file = load_string(text).expect("fixture loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("fixture compiles"));
    match CompiledRhs::compile(&compiled) {
        Ok(_) => panic!(
            "the fixture now lowers completely. If the tape really did learn a \
             self-read inside an array-valued part of a recurrence body, move this to \
             another fallback-carrying fixture; if it did not, the emitter is silently \
             dropping a Fallback instruction."
        ),
        Err(CompileRhsError::Refused(e)) => {
            assert!(!e.rule.is_empty(), "refusal names no rule");
            assert!(
                e.reason.contains("not on the tape") || e.reason.contains("no lowering"),
                "refusal reason does not say what could not be lowered: {}",
                e.reason
            );
            eprintln!("refused rule {}: {}", e.rule, e.reason);
        }
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    }
}

/// This recurrence's ordered `Sweep` can fail closed on a causal self-read.
/// Checked XLA RHS programs report the first fault. `CompiledRhs` has no
/// check channel, so it refuses the sweep and names the rule and construct
/// (CONFORMANCE_SPEC §5.19.3b).
#[test]
fn a_recurrence_sweep_is_refused_by_name() {
    if !runtime_available() {
        return;
    }
    let path = common::repo_root().join("tests/fixtures/recurrence/01_recurrence_doubling.esm");
    let compiled = build(&path);
    match CompiledRhs::compile(&compiled) {
        Ok(_) => panic!(
            "{} lowered to XLA: the sweep must be refused",
            path.display()
        ),
        Err(CompileRhsError::Refused(e)) => {
            assert!(!e.rule.is_empty(), "refusal names no rule");
            assert!(e.reason.contains("recurrence"), "{}", e.reason);
            assert!(e.reason.contains("check channel"), "{}", e.reason);
        }
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    }
}

/// `true` when this process asked for a GPU client. The client is a
/// process-wide singleton keyed off `EARTHSCI_XLA_PLATFORM`, so the whole test
/// binary runs on one platform; a GPU run is `EARTHSCI_XLA_PLATFORM=gpu cargo
/// test`, not a per-test choice.
fn gpu_requested() -> bool {
    matches!(
        std::env::var("EARTHSCI_XLA_PLATFORM").as_deref(),
        Ok("gpu") | Ok("cuda")
    )
}

/// The tier on the GPU: the same fixtures, the same tolerance classes, the
/// same expected lowering set.
///
/// Two things this asserts that the CPU arm cannot:
///
/// 1. that the client really is a GPU one. `PjRtClient::gpu` failing would
///    reach [`CompileRhsError::Runtime`], but a build that silently fell back
///    to CPU would pass every numeric assertion in this file while proving
///    nothing about a device. The platform name is checked first, before any
///    fixture runs.
/// 2. that the DEVICE-RESIDENT path agrees with the host round trip *exactly*.
///    Not within a tolerance: the two run the identical executable on the
///    identical inputs, so the only way they differ is if one of them is
///    reading a buffer it should not — a stale output, an argument on the
///    wrong device. A tolerance here would hide precisely the bug the path can
///    have.
///
/// Skips loudly when `EARTHSCI_XLA_PLATFORM` is not `gpu`: on a machine with
/// no device this must be a message, not a failure, and not a silent pass.
#[test]
fn compiled_rhs_on_the_gpu() {
    if !runtime_available() {
        return;
    }
    if !gpu_requested() {
        eprintln!(
            "SKIP: EARTHSCI_XLA_PLATFORM is not set to gpu, so this arm has no device \
             to run on. A GPU run needs the CUDA extension \
             (scripts/fetch-xla-extension.sh --variant cuda12), the CUDA libraries it \
             hard-links (scripts/setup-xla-gpu-libs.sh), and \
             EARTHSCI_XLA_PLATFORM=gpu."
        );
        return;
    }

    let platform = earthsci_ast::xla_runtime::client()
        .unwrap_or_else(|e| panic!("GPU client: {e}"))
        .platform_name();
    assert!(
        platform.to_ascii_lowercase().contains("cuda")
            || platform.to_ascii_lowercase().contains("gpu"),
        "EARTHSCI_XLA_PLATFORM=gpu was asked for but the client reports platform \
         {platform:?}; this run would have proved nothing about a device"
    );
    eprintln!("GPU client platform: {platform}");

    let m = manifest();
    let mut lowered: HashSet<String> = HashSet::new();
    for fx in m["fixtures"].as_array().expect("fixtures") {
        let id = fx["id"].as_str().expect("id").to_string();
        match run_fixture(fx) {
            Outcome::Ok { worst, probes } => {
                eprintln!("{id:38} ok   {probes} probes, worst {worst:.3e} of tolerance");
                lowered.insert(id);
            }
            Outcome::Refused { rule, reason } => {
                assert!(!rule.is_empty(), "{id}: refusal with no rule named");
                eprintln!("{id:38} refused (rule {rule}): {reason}");
            }
        }
    }
    let expected: HashSet<String> = EXPECTED_LOWERED.iter().map(|s| s.to_string()).collect();
    let missing: Vec<&String> = expected.difference(&lowered).collect();
    assert!(
        missing.is_empty(),
        "these fixtures lower on the CPU but not on the GPU: {missing:?} — the \
         emitter is platform-independent, so a difference here is a backend gap, \
         not a model one"
    );
    let extra: Vec<&String> = lowered.difference(&expected).collect();
    assert!(
        extra.is_empty(),
        "fixtures lowered on the GPU that the CPU list does not have: {extra:?}"
    );
}

/// The device-resident evaluator against the host round trip, on whatever
/// platform this binary is running.
///
/// Runs on CPU too, deliberately: residency is a transfer question, not a GPU
/// question, and the aliasing mistakes it can make (reusing a stale output,
/// forgetting to re-upload) are visible on either backend. The GPU is where it
/// PAYS, not where it is correct or not.
#[test]
fn the_device_resident_path_agrees_with_the_host_round_trip() {
    if !runtime_available() {
        return;
    }
    let m = manifest();
    let mut checked = 0usize;
    for fx in m["fixtures"].as_array().expect("fixtures") {
        let rel = fx["path"].as_str().expect("fixture.path");
        let path = common::repo_root().join("tests").join(rel);
        let compiled = build(&path);
        let program = match CompiledRhs::compile(&compiled) {
            Ok(p) => p,
            Err(CompileRhsError::Refused(_)) => continue,
            Err(CompileRhsError::Runtime(msg)) => panic!("{rel}: xla runtime: {msg}"),
        };
        let params: HashMap<String, f64> = HashMap::new();
        let pv = oracle(&compiled, &params).params().to_vec();
        let names: Vec<String> = compiled.state_variable_names().to_vec();

        for probe in fx["rhs_probes"].as_array().expect("rhs_probes") {
            let t = probe["t"].as_f64().unwrap_or(0.0);
            let state_obj = probe["state"].as_object().expect("probe.state");
            let u: Vec<f64> = names
                .iter()
                .map(|n| {
                    let bare = n.split_once('.').map(|x| x.1).unwrap_or(n);
                    state_obj
                        .get(n)
                        .or_else(|| state_obj.get(bare))
                        .and_then(Value::as_f64)
                        .expect("probe state")
                })
                .collect();
            let host = program.eval(&u, &pv, t).expect("host round trip");
            let mut dev = program.on_device(&u, &pv).expect("upload");
            dev.eval_at(t).expect("resident eval");
            let resident = dev.du_to_host().expect("copy back");
            assert_eq!(
                host, resident,
                "{rel}: the device-resident path and the host round trip ran the same \
                 executable on the same inputs and disagreed; one of them is not \
                 evaluating what it claims"
            );

            // A second evaluation must not return the first one's buffer: set
            // a different state and require the answer to move (or to be
            // legitimately identical because the right-hand side is constant,
            // which the interpreter settles).
            let mut shifted = u.clone();
            for v in shifted.iter_mut() {
                *v += 0.5;
            }
            dev.set_state(&shifted).expect("re-upload");
            dev.eval_at(t).expect("resident eval 2");
            let after = dev.du_to_host().expect("copy back 2");
            let expected_after = program.eval(&shifted, &pv, t).expect("host round trip 2");
            assert_eq!(
                after, expected_after,
                "{rel}: after set_state the resident path did not re-evaluate — a \
                 stale output buffer would look exactly like this"
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "no fixture exercised the device-resident path");
    eprintln!("device-resident path matched the host round trip on {checked} probe states");
}

/// The on-device time loop: `u <- u + dt * f(u, p, t)` with nothing crossing
/// to the host between steps, against the same recurrence done through the
/// host.
///
/// The comparison is a TOLERANCE one, unlike the two above, and for a reason
/// worth stating: the device loop keeps `u` in device memory across steps
/// while the host loop rounds it into a `Vec<f64>` and back. Both are f64 and
/// both do the same arithmetic, so they should agree to the last bit — but the
/// device update is a separate compiled program, and XLA is free to fuse and
/// reassociate it. A step count this small keeps any such difference far
/// inside the algebraic class.
#[test]
fn the_on_device_euler_loop_tracks_the_host_loop() {
    if !runtime_available() {
        return;
    }
    let path = common::repo_root()
        .join("tests/conformance/pde_simulation/fixtures/diffusion_1d_periodic_n8.esm");
    let compiled = build(&path);
    let program = CompiledRhs::compile(&compiled).expect("diffusion_1d_periodic_n8 lowers");
    let params: HashMap<String, f64> = HashMap::new();
    let pv = oracle(&compiled, &params).params().to_vec();
    let n = program.n_states();
    let u0: Vec<f64> = (0..n).map(|i| 1.0 + 0.25 * i as f64).collect();
    let dt = 1e-6;
    let steps = 20;

    let mut host = u0.clone();
    for k in 0..steps {
        let du = program.eval(&host, &pv, dt * k as f64).expect("host rhs");
        for (h, d) in host.iter_mut().zip(du.iter()) {
            *h += dt * d;
        }
    }

    let mut dev = program.on_device(&u0, &pv).expect("upload");
    for k in 0..steps {
        dev.euler_step(dt * k as f64, dt).expect("device step");
    }
    let device = dev.state_to_host().expect("copy back");

    assert_eq!(device.len(), host.len());
    let scale = host.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    for (i, (d, h)) in device.iter().zip(host.iter()).enumerate() {
        assert!(
            within("algebraic", *d, *h, scale),
            "slot {i}: on-device loop {d:e} vs host loop {h:e} after {steps} steps"
        );
    }
    eprintln!("on-device euler loop tracked the host loop over {steps} steps on {n} slots");
}

/// The loop-owning tape instructions — a prefix scan (`Instr::Scan`), a
/// `makearray` assembled in one instruction (`Instr::Assemble`) and a
/// contraction folded by one `Instr::Reduce` over its promoted box — lower
/// through the emitter and agree with the interpreter within the `reduction`
/// tolerance class (XLA does not pin a fold's association).
#[test]
fn scans_assemblies_and_promoted_contractions_lower() {
    if !runtime_available() {
        return;
    }
    let n = 9;
    let u_j = r#"{"op": "index", "args": ["u", "j"]}"#;
    let u_i = r#"{"op": "index", "args": ["u", "i"]}"#;
    let doc = format!(
        r#"{{
  "esm": "2.0.0",
  "metadata": {{"name": "XlaLoopProbe"}},
  "index_sets": {{"x": {{"kind": "interval", "size": {n}}}}},
  "models": {{"M": {{
    "variables": {{
      "u": {{"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0}},
      "b": {{"type": "unknown", "units": "1", "shape": ["x"]}},
      "c": {{"type": "unknown", "units": "1", "shape": ["x"]}}
    }},
    "equations": [
      {{"lhs": "b", "rhs": {{"op": "faq", "args": [], "output_idx": ["i"],
          "ranges": {{"i": {{"from": "x"}}, "j": {{"from": "x"}}}},
          "filter": {{"op": "<", "args": ["j", "i"]}},
          "expr": {{"op": "*", "args": [{u_j}, 0.5]}}}}}},
      {{"lhs": "c", "rhs": {{"op": "faq", "args": [], "output_idx": ["i"],
          "ranges": {{"i": {{"from": "x"}}, "j": {{"from": "x"}}}},
          "expr": {{"op": "*", "args": [{u_j}, {{"op": "cos", "args": [{{"op": "*", "args": ["i", "j"]}}]}}]}}}}}},
      {{"lhs": {{"op": "faq", "args": [], "output_idx": ["i"],
               "expr": {{"op": "D", "args": [{u_i}], "wrt": "t"}},
               "ranges": {{"i": {{"from": "x"}}}}}},
       "rhs": {{"op": "faq", "args": [], "output_idx": ["i"], "ranges": {{"i": {{"from": "x"}}}},
          "expr": {{"op": "+", "args": [
            {{"op": "index", "args": ["b", "i"]}},
            {{"op": "index", "args": ["c", "i"]}},
            {{"op": "index", "args": [{{"op": "makearray", "args": [],
                "regions": [[[1, {n}]], [[1, 1]], [[{n}, {n}]]],
                "values": [{u_i}, -1.0, {{"op": "*", "args": [2.0, {u_i}]}}]}}, "i"]}}
          ]}}}}}}
    ]
  }}}}
}}"#
    );
    let file = load_string(&doc).expect("the probe document loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("it compiles"));
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => {
            panic!("the emitter refused rule {}: {}", e.rule, e.reason)
        }
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    // The three rules lowered to the loop-owning instructions this test is
    // about, one each, and not to the per-step or unrolled forms: without
    // this the agreement below would hold just as well over those.
    for op in ["Scan", "Assemble", "Reduce"] {
        assert_eq!(
            program.opcode_count(op),
            1,
            "the lowered tape carries {} `{op}` instructions, expected one",
            program.opcode_count(op)
        );
    }
    let params: HashMap<String, f64> = HashMap::new();
    let pv = oracle(&compiled, &params).params().to_vec();
    let m = compiled.state_variable_names().len();
    for seed in 0..4 {
        let u: Vec<f64> = (0..m)
            .map(|k| ((k * 7 + seed * 3) % 11) as f64 * 0.37 - 1.5)
            .collect();
        let want = oracle(&compiled, &params).eval(&u, 0.0);
        let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
        let scale = want.iter().fold(0.0f64, |a, v| a.max(v.abs()));
        for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
            assert!(
                within("reduction", *g, *w, scale),
                "seed {seed} tendency {i}: compiled {g:e} vs interpreter {w:e}"
            );
        }
    }
}

/// A prefix-scan document over `n` cells: one inclusive and one exclusive
/// running sum and one reverse (suffix) sum, all read by the state's tendency.
fn scan_doc(n: usize) -> String {
    let u_j = r#"{"op": "index", "args": ["u", "j"]}"#;
    format!(
        r#"{{
  "esm": "2.0.0",
  "metadata": {{"name": "XlaScanProbe"}},
  "index_sets": {{"x": {{"kind": "interval", "size": {n}}}}},
  "models": {{"M": {{
    "variables": {{
      "u": {{"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0}},
      "incl": {{"type": "unknown", "units": "1", "shape": ["x"]}},
      "excl": {{"type": "unknown", "units": "1", "shape": ["x"]}},
      "suff": {{"type": "unknown", "units": "1", "shape": ["x"]}}
    }},
    "equations": [
      {{"lhs": "incl", "rhs": {{"op": "faq", "args": [], "output_idx": ["i"],
          "ranges": {{"i": {{"from": "x"}}, "j": {{"from": "x"}}}},
          "filter": {{"op": "<=", "args": ["j", "i"]}},
          "expr": {{"op": "*", "args": [{u_j}, 0.1]}}}}}},
      {{"lhs": "excl", "rhs": {{"op": "faq", "args": [], "output_idx": ["i"],
          "ranges": {{"i": {{"from": "x"}}, "j": {{"from": "x"}}}},
          "filter": {{"op": "<", "args": ["j", "i"]}},
          "expr": {{"op": "*", "args": [{u_j}, 0.3]}}}}}},
      {{"lhs": "suff", "rhs": {{"op": "faq", "args": [], "output_idx": ["i"],
          "ranges": {{"i": {{"from": "x"}}, "j": {{"from": "x"}}}},
          "filter": {{"op": ">=", "args": ["j", "i"]}},
          "expr": {{"op": "*", "args": [{u_j}, 0.7]}}}}}},
      {{"lhs": {{"op": "faq", "args": [], "output_idx": ["i"],
               "expr": {{"op": "D", "args": [{{"op": "index", "args": ["u", "i"]}}], "wrt": "t"}},
               "ranges": {{"i": {{"from": "x"}}}}}},
       "rhs": {{"op": "faq", "args": [], "output_idx": ["i"], "ranges": {{"i": {{"from": "x"}}}},
          "expr": {{"op": "+", "args": [
            {{"op": "-", "args": [
              {{"op": "index", "args": ["incl", "i"]}},
              {{"op": "index", "args": ["excl", "i"]}}]}},
            {{"op": "index", "args": ["suff", "i"]}}]}}}}}}
    ]
  }}}}
}}"#
    )
}

/// `Instr::Scan` lowers to one `while` loop, so the emitted program does not
/// grow with the scanned length — and because the loop folds plane after
/// plane in the sweep's order (descending for the suffix sum), each running
/// sum is the interpreter's own association, bit for bit.
#[test]
fn scan_lowering_is_flat_in_the_scanned_length() {
    if !runtime_available() {
        return;
    }
    use earthsci_ast::simulate_array::tape::xla_emit::emit_rhs;
    let hlo_len = |n: usize| {
        let file = load_string(&scan_doc(n)).expect("the probe document loads");
        let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("it compiles"));
        let emitted = emit_rhs(&compiled).expect("the emitter lowers the scans");
        emitted.hlo_text().expect("HLO text").len()
    };
    let (small, large) = (hlo_len(8), hlo_len(512));
    // The lengths differ only in the digits of the extents and loop bounds.
    assert!(
        large.abs_diff(small) < 256,
        "the emitted program grew with the scan: {small} bytes at n = 8, {large} at n = 512"
    );

    let n = 300;
    let file = load_string(&scan_doc(n)).expect("the probe document loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("it compiles"));
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => {
            panic!("the emitter refused rule {}: {}", e.rule, e.reason)
        }
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    assert_eq!(program.opcode_count("Scan"), 3);
    let params: HashMap<String, f64> = HashMap::new();
    let pv = oracle(&compiled, &params).params().to_vec();
    let m = compiled.state_variable_names().len();
    let u: Vec<f64> = (0..m)
        .map(|k| ((k * 37) % 101) as f64 * 0.013 - 0.61)
        .collect();
    let want = oracle(&compiled, &params).eval(&u, 0.0);
    let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
    for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
        assert_eq!(
            g.to_bits(),
            w.to_bits(),
            "tendency {i}: compiled {g:e} vs interpreter {w:e}"
        );
    }
}

/// A prefix scan whose output axis runs over a different interval from the
/// contracted one (a cumulative integral onto the `N + 1` interfaces, and
/// windows that start below or end inside the `N` terms) lowers as one
/// running fold plus a gather of its entries, never the filtered triangular
/// box. The native tape agrees with the interpreter bit for bit, and the
/// program with the native tape within the `reduction` tolerance class: XLA
/// does not pin how each term's product and the running sum round (with the
/// program stored column-major they come out a few ulps apart). The four
/// windows cover both directions, both inclusivities, both operand orders
/// (`m < k` and `k >= m`), and output rows whose window is empty, which read
/// the gather's `+0.0`.
#[test]
fn offset_prefix_scans_lower_and_match_native() {
    if !runtime_available() {
        return;
    }
    let n = 7;
    // (variable, window, output interval of `k`)
    let scans = [
        ("ff", ["m", "<", "k"], (1, n + 1)),
        ("fm", ["k", ">=", "m"], (-1, n + 2)),
        ("rr", ["m", ">=", "k"], (-1, n + 2)),
        ("rm", ["k", "<", "m"], (2, n - 2)),
    ];
    let mut sets = format!(
        r#""col": {{"kind": "interval", "size": 3}}, "lev": {{"kind": "interval", "size": {n}}}"#
    );
    let mut vars = String::from(
        r#""u": {"type": "unknown", "units": "1", "shape": ["col", "lev"], "default": 1.0}"#,
    );
    let mut eqs = String::new();
    for (name, [a, cmp, b], (lo, hi)) in scans {
        let size = hi - lo + 1;
        sets += &format!(r#", "{name}_k": {{"kind": "interval", "size": {size}}}"#);
        vars += &format!(
            r#", "{name}": {{"type": "unknown", "units": "1", "shape": ["col", "{name}_k"]}}"#
        );
        eqs += &format!(
            r#"{{"lhs": "{name}", "rhs": {{"op": "faq", "args": [], "output_idx": ["i", "k"],
                "ranges": {{"i": [1, 3], "k": [{lo}, {hi}], "m": [1, {n}]}},
                "filter": {{"op": "{cmp}", "args": ["{a}", "{b}"]}},
                "expr": {{"op": "*", "args": [
                    {{"op": "+", "args": [0.3, {{"op": "*", "args": [0.01, "m"]}}]}},
                    {{"op": "index", "args": ["u", "i", "m"]}}]}}}}}},
"#
        );
    }
    // Every output row of each scan reaches the tendency, the empty ones
    // included: `fm`'s first two rows, `rr`'s last two, `ff`'s first.
    let read = |v: &str, at: String| format!(r#"{{"op": "index", "args": ["{v}", "i", {at}]}}"#);
    let terms = [
        read("ff", r#""m""#.into()),
        read("ff", r#"{"op": "+", "args": ["m", 1]}"#.into()),
        read("fm", r#""m""#.into()),
        read("fm", r#"{"op": "+", "args": ["m", 2]}"#.into()),
        read("rr", r#""m""#.into()),
        read("rr", r#"{"op": "+", "args": ["m", 4]}"#.into()),
        read(
            "rm",
            format!(r#"{{"op": "min", "args": [{}, "m"]}}"#, n - 3),
        ),
    ]
    .join(", ");
    let doc = format!(
        r#"{{
  "esm": "2.0.0",
  "metadata": {{"name": "XlaOffsetScanProbe"}},
  "index_sets": {{{sets}}},
  "models": {{"M": {{
    "variables": {{{vars}}},
    "equations": [
      {eqs}
      {{"lhs": {{"op": "faq", "args": [], "output_idx": ["i", "m"],
               "expr": {{"op": "D", "args": [{{"op": "index", "args": ["u", "i", "m"]}}], "wrt": "t"}},
               "ranges": {{"i": [1, 3], "m": [1, {n}]}}}},
       "rhs": {{"op": "faq", "args": [], "output_idx": ["i", "m"],
          "ranges": {{"i": [1, 3], "m": [1, {n}]}},
          "expr": {{"op": "*", "args": [-0.1, {{"op": "+", "args": [{terms}]}}]}}}}}}
    ]
  }}}}
}}"#
    );
    let file = load_string(&doc).expect("the probe document loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("it compiles"));
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => {
            panic!("the emitter refused rule {}: {}", e.rule, e.reason)
        }
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    assert_eq!(
        program.opcode_count("Scan"),
        scans.len(),
        "one running fold per scan"
    );
    assert_eq!(
        program.opcode_count("Reduce"),
        0,
        "no filtered triangular box"
    );
    let params: HashMap<String, f64> = HashMap::new();
    let mut native = SolveRhs::new(Rc::clone(&compiled), &params).expect("the native tape builds");
    let pv = native.params().to_vec();
    let m = compiled.state_variable_names().len();
    for seed in 0..3 {
        let u: Vec<f64> = (0..m)
            .map(|k| ((k * 13 + seed * 5) % 17) as f64 * 0.29 - 2.1)
            .collect();
        let want = native.eval(&u, 0.0);
        let oracle = oracle(&compiled, &params).eval(&u, 0.0);
        let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
        let scale = want.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        for (i, ((g, w), o)) in got.iter().zip(&want).zip(&oracle).enumerate() {
            assert_eq!(
                w.to_bits(),
                o.to_bits(),
                "seed {seed} tendency {i}: native {w:e}, interpreter {o:e}"
            );
            assert!(
                (g - w).abs() <= 1e-14 * scale + 1e-11 * w.abs(),
                "seed {seed} tendency {i}: compiled {g:e}, native {w:e}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Forcing reads (`Instr::LoadForcing`)
// ---------------------------------------------------------------------------

/// `D(c[i]) = g[i]*k - r*c[i] + bc[i-1]` with `g = 2*bc + k`, where `bc`
/// (shaped) and `k` (0-d) are data-fed parameters the forcing buffer serves.
fn forced_doc(n: i64) -> String {
    let fed = |var: &str| serde_json::json!({"kind": "data", "source": "met", "from": {"file_variable": var}});
    serde_json::json!({
        "esm": "2.0.0",
        "metadata": {"name": "Forced"},
        "index_sets": {"cells": {"kind": "interval", "size": n}},
        "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
        "models": {"M": {
            "variables": {
                "c": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 0.5},
                "bc": {"type": "parameter", "units": "1", "shape": ["cells"], "update": fed("bc")},
                "k": {"type": "parameter", "units": "1", "shape": [], "update": fed("k")},
                "g": {"type": "unknown", "units": "1", "shape": ["cells"]},
                "r": {"type": "parameter", "units": "1", "default": 0.3}
            },
            "equations": [
                {"lhs": "g", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, n]},
                    "expr": {"op": "+", "args": [
                        {"op": "*", "args": [2.0, {"op": "index", "args": ["bc", "i"]}]},
                        "k"]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["c", "i"]}], "wrt": "t"},
                    "ranges": {"i": [1, n]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, n]},
                    "expr": {"op": "+", "args": [
                        {"op": "-", "args": [
                            {"op": "*", "args": [{"op": "index", "args": ["g", "i"]}, "k"]},
                            {"op": "*", "args": ["r", {"op": "index", "args": ["c", "i"]}]}]},
                        {"op": "index", "args": ["bc", {"op": "-", "args": ["i", 1]}]}]}}}
            ]
        }}
    })
    .to_string()
}

/// The forcing buffer is keyed by the build's qualified names (`M.bc`).
fn feed_forced(compiled: &ArrayCompiled, n: usize, scale: f64, k: f64) {
    let buf = compiled.forcing_handle();
    let mut buf = buf.borrow_mut();
    buf.insert(
        "M.bc".into(),
        ndarray::ArrayD::from_shape_vec(
            ndarray::IxDyn(&[n]),
            (0..n).map(|i| scale * (0.1 + i as f64 * 0.37)).collect(),
        )
        .expect("1-D"),
    );
    buf.insert(
        "M.k".into(),
        ndarray::ArrayD::from_elem(ndarray::IxDyn(&[]), k),
    );
}

/// A forcing read lowers to a slice of the program's fourth parameter, which
/// the runtime packs from the model's live buffer on every call: the numbers
/// agree with the interpreter (to the FMA contraction XLA may make of
/// `g*k - r*c`), a refreshed buffer is read on the next call, and a missing
/// entry is an error that carries the interpreter's own fault, returned before
/// anything runs or is uploaded.
#[test]
fn forcing_reads_lower_and_follow_the_buffer() {
    if !runtime_available() {
        return;
    }
    let n = 6usize;
    let file = load_string(&forced_doc(n as i64)).expect("loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
    feed_forced(&compiled, n, 1.0, 0.7);
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => panic!("refused rule {}: {}", e.rule, e.reason),
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    let params: HashMap<String, f64> = HashMap::new();
    let param_vec = oracle(&compiled, &params).params().to_vec();
    let u: Vec<f64> = (0..n).map(|i| 0.2 + i as f64 * 0.11).collect();
    let close = |got: &[f64], want: &[f64], label: &str| {
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            assert!(
                (g - w).abs() <= 4e-16 * w.abs().max(1.0),
                "{label}: du[{i}] compiled {g:e} vs interpreter {w:e}"
            );
        }
    };
    for scale in [1.0, 3.0] {
        feed_forced(&compiled, n, scale, 0.7);
        let want = oracle(&compiled, &params).eval(&u, 0.0);
        let got = program.eval(&u, &param_vec, 0.0).expect("compiled eval");
        close(&got, &want, &format!("scale {scale}"));
        let mut dev = program.on_device(&u, &param_vec).expect("upload");
        dev.eval_at(0.0).expect("device eval");
        close(
            &dev.du_to_host().expect("download"),
            &want,
            "device-resident",
        );
    }

    compiled.forcing_handle().borrow_mut().remove("M.bc");
    earthsci_ast::simulate_array::take_const_array_oob();
    oracle(&compiled, &params).eval(&u, 0.0);
    let want = earthsci_ast::simulate_array::take_const_array_oob().expect("the oracle faults");
    // Checked packing rejects missing forcing before execution or upload.
    let err = program.eval(&u, &param_vec, 0.0).unwrap_err();
    let CompileRhsError::Runtime(fault) = err else {
        panic!("expected a missing forcing runtime error, got {err:?}");
    };
    assert_eq!(fault, want);
    assert!(earthsci_ast::simulate_array::take_const_array_oob().is_none());
    let Err(CompileRhsError::Runtime(fault)) = program.on_device(&u, &param_vec) else {
        panic!("expected a forcing fault during upload");
    };
    assert_eq!(fault, want);
    assert!(earthsci_ast::simulate_array::take_const_array_oob().is_none());

    // A fault already pending in the caller survives each pack.
    let latch_missing = || {
        compiled.forcing_handle().borrow_mut().remove("M.bc");
        oracle(&compiled, &params).eval(&u, 0.0);
        feed_forced(&compiled, n, 1.0, 0.7);
    };
    latch_missing();
    program.eval(&u, &param_vec, 0.0).expect("compiled eval");
    assert_eq!(
        earthsci_ast::simulate_array::take_const_array_oob(),
        Some(want.clone())
    );
    latch_missing();
    program.on_device(&u, &param_vec).expect("upload");
    assert_eq!(
        earthsci_ast::simulate_array::take_const_array_oob(),
        Some(want)
    );
}

/// `D(c[i,j]) = bc[i,j]*k - r*c[i,j] + c[i-1,j] + 2*c[i,j-1]` over the first
/// three columns and one scalar rule per cell of the last, with `bc` a 2-D
/// forcing and `k` a 0-d one.
fn forced_2d_doc() -> String {
    let fed = |var: &str| serde_json::json!({"kind": "data", "source": "met", "from": {"file_variable": var}});
    let ix = |v: &str, a: serde_json::Value, b: serde_json::Value| serde_json::json!({"op": "index", "args": [v, a, b]});
    let mut eqs = vec![serde_json::json!(
        {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
            "expr": {"op": "D", "args": [ix("c", "i".into(), "j".into())], "wrt": "t"},
            "ranges": {"i": [1, 3], "j": [1, 3]}},
         "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
            "ranges": {"i": [1, 3], "j": [1, 3]},
            "expr": {"op": "+", "args": [
                {"op": "-", "args": [
                    {"op": "*", "args": [ix("bc", "i".into(), "j".into()), "k"]},
                    {"op": "*", "args": ["r", ix("c", "i".into(), "j".into())]}]},
                {"op": "+", "args": [
                    ix("c", serde_json::json!({"op": "-", "args": ["i", 1]}), "j".into()),
                    {"op": "*", "args": [2.0, ix("c", "i".into(), serde_json::json!({"op": "-", "args": ["j", 1]}))]}]}]}}})];
    for i in 1..=3 {
        eqs.push(serde_json::json!(
            {"lhs": {"op": "D", "args": [ix("c", i.into(), 4.into())], "wrt": "t"},
             "rhs": {"op": "-", "args": [
                {"op": "*", "args": [f64::from(i), ix("bc", i.into(), 4.into())]},
                ix("c", i.into(), 3.into())]}}));
    }
    serde_json::json!({
        "esm": "2.0.0",
        "metadata": {"name": "Forced2d"},
        "index_sets": {"xs": {"kind": "interval", "size": 3}, "ys": {"kind": "interval", "size": 4}},
        "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
        "models": {"M": {
            "variables": {
                "c": {"type": "unknown", "units": "1", "shape": ["xs", "ys"], "default": 0.5},
                "bc": {"type": "parameter", "units": "1", "shape": ["xs", "ys"], "update": fed("bc")},
                "k": {"type": "parameter", "units": "1", "shape": [], "update": fed("k")},
                "r": {"type": "parameter", "units": "1", "default": 0.3}
            },
            "equations": eqs
        }}
    })
    .to_string()
}

/// A multi-axis state and forcing lower in the state vector's own
/// column-major order: the program is stored axis-reversed (the tape's
/// state-layout alignment), so no state view, `du` block or forcing load
/// transposes, and a scalar rule's flat slot lands in the right cell. The
/// numbers are the interpreter's, element for element, with distinct values
/// in every cell so a transposed block would show.
#[test]
fn a_multi_axis_state_and_forcing_lower_without_a_transpose() {
    if !runtime_available() {
        return;
    }
    use earthsci_ast::simulate_array::tape::xla_emit::emit_rhs;
    let file = load_string(&forced_2d_doc()).expect("loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
    let feed = |scale: f64| {
        let buf = compiled.forcing_handle();
        let mut buf = buf.borrow_mut();
        buf.insert(
            "M.bc".into(),
            ndarray::ArrayD::from_shape_vec(
                ndarray::IxDyn(&[3, 4]),
                (0..12).map(|i| scale * (0.1 + i as f64 * 0.37)).collect(),
            )
            .expect("2-D"),
        );
        buf.insert(
            "M.k".into(),
            ndarray::ArrayD::from_elem(ndarray::IxDyn(&[]), 0.7),
        );
    };
    feed(1.0);
    let hlo = emit_rhs(&compiled)
        .expect("lowers")
        .hlo_text()
        .expect("HLO text");
    assert!(
        !hlo.contains("transpose"),
        "the program relabels a block it should read in place:\n{hlo}"
    );
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => panic!("refused rule {}: {}", e.rule, e.reason),
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    let params: HashMap<String, f64> = HashMap::new();
    let pv = oracle(&compiled, &params).params().to_vec();
    let u: Vec<f64> = (0..12).map(|i| 0.2 + i as f64 * 0.11).collect();
    for scale in [1.0, 3.0] {
        feed(scale);
        let want = oracle(&compiled, &params).eval(&u, 0.0);
        let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
        assert_eq!(got.len(), 12);
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            assert!(
                (g - w).abs() <= 4e-16 * w.abs().max(1.0),
                "scale {scale}: du[{i}] compiled {g:e} vs interpreter {w:e}"
            );
        }
    }
}

/// A contraction whose summed index is logically LAST (`Σ_m u[i,m]·cos(j·m)`,
/// box `[i, j, m]`) folds over the first, major axis of the axis-reversed
/// program (`[m, j, i]`). The emitter folds that axis as short chunks, one
/// `reduce` each (`MAJOR_REDUCE_CHUNK` = 6 terms, so 20 terms take 4), and
/// the numbers are the interpreter's.
#[test]
fn a_contraction_over_a_major_axis_reduces_in_short_chunks() {
    if !runtime_available() {
        return;
    }
    use earthsci_ast::simulate_array::tape::xla_emit::emit_rhs;
    let ix = |v: &str, a: &str, b: &str| serde_json::json!({"op": "index", "args": [v, a, b]});
    let doc = serde_json::json!({
        "esm": "2.0.0",
        "metadata": {"name": "MajorFold"},
        "index_sets": {"xs": {"kind": "interval", "size": 5}, "ys": {"kind": "interval", "size": 20}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["xs", "ys"], "default": 0.5}
            },
            "equations": [
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "expr": {"op": "D", "args": [ix("u", "i", "j")], "wrt": "t"},
                    "ranges": {"i": {"from": "xs"}, "j": {"from": "ys"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": {"from": "xs"}, "j": {"from": "ys"}, "m": {"from": "ys"}},
                    "expr": {"op": "*", "args": [
                        ix("u", "i", "m"),
                        {"op": "cos", "args": [{"op": "*", "args": ["j", "m"]}]}]}}}
            ]
        }}
    })
    .to_string();
    let file = load_string(&doc).expect("loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
    let hlo = emit_rhs(&compiled)
        .expect("lowers")
        .hlo_text()
        .expect("HLO text");
    assert!(
        !hlo.contains("transpose"),
        "the program is not stored axis-reversed:\n{hlo}"
    );
    assert_eq!(
        hlo.matches(" reduce(").count(),
        4,
        "the 20-term major-axis contraction should fold as four chunks:\n{hlo}"
    );
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => panic!("refused rule {}: {}", e.rule, e.reason),
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    assert_eq!(program.opcode_count("Reduce"), 1);
    let params: HashMap<String, f64> = HashMap::new();
    let pv = oracle(&compiled, &params).params().to_vec();
    for seed in 0..3 {
        let u: Vec<f64> = (0..100)
            .map(|k| ((k * 7 + seed * 5) % 13) as f64 * 0.31 - 1.7)
            .collect();
        let want = oracle(&compiled, &params).eval(&u, 0.0);
        let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
        let scale = want.iter().fold(0.0f64, |a, v| a.max(v.abs()));
        for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
            assert!(
                within("reduction", *g, *w, scale),
                "seed {seed} du[{i}]: compiled {g:e} vs interpreter {w:e}"
            );
        }
    }
}

/// The array forms phase 3 put on the tape — a column-major `reshape` (an
/// `Instr::Reshape` between two reversal gathers), `transpose`, `concat`, the
/// positional broadcast of anonymous operands, a makearray whose face regions
/// hold lower-rank values, an empty region, a filtered rank-0 reduction and a
/// shaped `ifelse` with a scalar arm — lower through the emitter and agree
/// with the interpreter. Each document's tape is checked to carry the
/// instruction it is here for, so the test notices if the form stopped being
/// taped.
#[test]
fn phase3_array_forms_lower() {
    if !runtime_available() {
        return;
    }
    let cases: &[(&str, &str, &str)] = &[
        (
            "tests/fixtures/faq/11_reshape_roundtrip.esm",
            "Reshape",
            "algebraic",
        ),
        // A gather may be folded into a fused group, so these two name none.
        ("tests/fixtures/faq/12_transpose_2d.esm", "", "algebraic"),
        (
            "tests/fixtures/faq/13_concat_1d.esm",
            "Assemble",
            "algebraic",
        ),
        (
            "tests/fixtures/faq/14_broadcast_elementwise.esm",
            "Reshape",
            "algebraic",
        ),
        ("tests/bench/transport_3axis_7cubed.esm", "", "algebraic"),
        (
            "tests/valid/makearray_empty_region_min_extent.esm",
            "Assemble",
            "algebraic",
        ),
        (
            "tests/conformance/shaped_observed_scalar_broadcast/fixtures/scalar_rhs_broadcast.esm",
            "JmpIfZero",
            "algebraic",
        ),
    ];
    let params: HashMap<String, f64> = HashMap::new();
    for (rel, opcode, class) in cases {
        let path = common::repo_root().join(rel);
        let compiled = build(&path);
        let listing = oracle(&compiled, &HashMap::new()).tape_listing();
        assert!(
            opcode.is_empty() || listing.contains(&format!(" {opcode} {{")),
            "{rel}: the tape carries no {opcode}:\n{listing}"
        );
        let program = match CompiledRhs::compile(&compiled) {
            Ok(p) => p,
            Err(CompileRhsError::Refused(e)) => {
                panic!("{rel}: the emitter refused rule {}: {}", e.rule, e.reason)
            }
            Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
        };
        let pv = oracle(&compiled, &params).params().to_vec();
        let m = compiled.state_variable_names().len();
        for seed in 0..3 {
            let u: Vec<f64> = (0..m)
                .map(|k| ((k * 7 + seed * 3) % 11) as f64 * 0.37 - 1.5)
                .collect();
            let want = oracle(&compiled, &params).eval(&u, 0.0);
            let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
            let scale = want.iter().fold(0.0f64, |a, v| a.max(v.abs()));
            for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
                assert!(
                    within(class, *g, *w, scale),
                    "{rel} seed {seed} tendency {i}: compiled {g:e} vs interpreter {w:e}"
                );
            }
        }
    }
}

/// A program that raises a fail-closed fault — here the const-array gather
/// past the end, which the interpreter reports as `E_TREEWALK_CONSTARRAY_OOB`
/// on evaluation — is refused by the emitter with that fault, not compiled
/// into one that returns the `NaN` without the error.
#[test]
fn a_program_that_faults_is_refused_with_the_fault() {
    if !runtime_available() {
        return;
    }
    let path = common::repo_root()
        .join("tests/conformance/const_array_gather_bounds/fixtures/named_1d_past_end.esm");
    let compiled = build(&path);
    assert!(
        oracle(&compiled, &HashMap::new())
            .tape_listing()
            .contains(" Fault {")
    );
    match CompiledRhs::compile(&compiled) {
        Ok(_) => panic!("a faulting program compiled"),
        Err(CompileRhsError::Refused(e)) => assert!(
            e.reason.contains("E_TREEWALK_CONSTARRAY_OOB"),
            "the refusal does not carry the fault: {}",
            e.reason
        ),
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    }
}

/// The scaling tier's regrid (the `overlap_area_planar` template over literal
/// rings) and unstructured-gather (a data subscript, lowered to one `take`)
/// fixtures compile and agree with the interpreter. The opcode count pins that
/// the gather reaches the emitter through the instruction it is meant to
/// exercise.
#[test]
fn geometry_and_data_subscript_gathers_lower() {
    if !runtime_available() {
        return;
    }
    let root = common::repo_root().join("tests/conformance/scaling/fixtures");
    for (path, opcode) in [
        ("regrid/regrid_N100.esm", None),
        (
            "unstructured_gather/unstructured_gather_N100.esm",
            Some("IndexGather"),
        ),
    ] {
        let compiled = build(&root.join(path));
        let report = oracle(&compiled, &HashMap::new()).tape_report();
        let has = |op: &str| report.opcode_counts.iter().any(|(o, n)| o == op && *n > 0);
        // The fused program folds a rank-1 IndexGather into its consumer; the
        // emitter runs the unfused one, where the instruction stands alone.
        if let Some(opcode) = opcode {
            assert!(
                has(opcode) || (opcode == "IndexGather" && report.fuse.n_gathers_folded > 0),
                "{path}: no {opcode} in the tape ({:?})",
                report.opcode_counts
            );
        }
        let program = match CompiledRhs::compile(&compiled) {
            Ok(p) => p,
            Err(CompileRhsError::Refused(e)) => {
                panic!("{path}: the emitter refused rule {}: {}", e.rule, e.reason)
            }
            Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
        };
        let params: HashMap<String, f64> = HashMap::new();
        let pv = oracle(&compiled, &params).params().to_vec();
        let m = compiled.state_variable_names().len();
        for seed in 0..3 {
            let u: Vec<f64> = (0..m)
                .map(|k| 1.0 + 0.1 * ((k * 7 + seed * 3) as f64 * 0.37).sin())
                .collect();
            let want = oracle(&compiled, &params).eval(&u, 0.0);
            let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
            let scale = want.iter().fold(0.0f64, |a, v| a.max(v.abs()));
            for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
                assert!(
                    within("reduction", *g, *w, scale),
                    "{path} seed {seed} tendency {i}: compiled {g:e} vs interpreter {w:e}"
                );
            }
        }
    }
}

/// A one-state document whose tendency is `-op(x) * c`, with `x` a parameter.
fn special_function_doc(op: &str, x: f64) -> String {
    format!(
        r#"{{
        "esm": "2.6.0",
        "metadata": {{"name": "XlaSpecial"}},
        "models": {{"M": {{
            "variables": {{
                "x": {{"type": "parameter", "units": "1", "default": {x}}},
                "c": {{"type": "unknown", "units": "1", "default": 1.0}}
            }},
            "equations": [
                {{"lhs": {{"op": "D", "args": ["c"], "wrt": "t"}},
                  "rhs": {{"op": "-", "args": [{{"op": "*", "args": [
                      {{"op": "{op}", "args": ["x"]}}, "c"]}}]}}}}
            ]
        }}}}
    }}"#
    )
}

/// `erf` lowers to XLA's `Erf` opcode and agrees with the interpreter (libm)
/// at the transcendental band; `erfc`, `gamma` and `loggamma`, which have no
/// primitive the `xla` crate binds, are refused naming the op.
#[test]
fn special_functions_lower_or_refuse_by_name() {
    if !runtime_available() {
        return;
    }
    for x in [-2.0, -0.5, 1.0e-3, 0.5, 1.0, 3.0] {
        let file = load_string(&special_function_doc("erf", x)).expect("loads");
        let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
        let program = CompiledRhs::compile(&compiled).expect("erf lowers");
        let params: HashMap<String, f64> = HashMap::new();
        let mut oracle = oracle(&compiled, &params);
        let want = oracle.eval(&[1.0], 0.0);
        let got = program
            .eval(&[1.0], oracle.params(), 0.0)
            .expect("compiled eval");
        assert!(
            within("transcendental", got[0], want[0], want[0].abs()),
            "erf({x}): compiled {:e} vs interpreter {:e}",
            got[0],
            want[0]
        );
    }
    for op in ["erfc", "gamma", "loggamma"] {
        let file = load_string(&special_function_doc(op, 0.5)).expect("loads");
        let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
        match CompiledRhs::compile(&compiled) {
            Ok(_) => panic!("{op} lowered, but the xla crate binds no primitive for it"),
            Err(CompileRhsError::Refused(e)) => assert!(
                e.reason.contains(&format!("op `{op}`")),
                "{op}: refusal does not name the op: {}",
                e.reason
            ),
            Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
        }
    }
}

// ---------------------------------------------------------------------------
// `RhsProgram` under `xla` (`rhs_program_compiled`) against `native`.
// ---------------------------------------------------------------------------

/// `D(u[i]) = w[i] * u[i] + index(w, i + k) + index(w, k + 1)` over `n` cells
/// (and, with `two_d`, `D(v[i, j]) = u[i] * index(w, j + k)` over `n × n`): `w`
/// a const array, `k` a parameter, so every gather of `w` has a computed
/// subscript that is a fail-closed `E_TREEWALK_CONSTARRAY_OOB` once `k`
/// pushes it past the end.
fn shifted_gather_doc(n: i64, two_d: bool) -> Value {
    let idx = |v: &str, args: Vec<Value>| {
        let mut a = vec![Value::from(v)];
        a.extend(args);
        serde_json::json!({"op": "index", "args": a})
    };
    let add = |a: Value, b: Value| serde_json::json!({"op": "+", "args": [a, b]});
    let w: Vec<f64> = (1..=n).map(|i| 0.5 + 0.125 * i as f64).collect();
    let mut variables = serde_json::json!({
        "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
        "w": {"type": "parameter", "units": "1", "shape": ["x"], "default": w},
        "k": {"type": "parameter", "units": "1", "default": 0.0}
    });
    let i = || Value::from("i");
    let mut equations = vec![serde_json::json!({
        "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                "expr": {"op": "D", "args": [idx("u", vec![i()])], "wrt": "t"}},
        "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                "expr": add(
                    add(
                        serde_json::json!({"op": "*", "args": [idx("w", vec![i()]), idx("u", vec![i()])]}),
                        idx("w", vec![add(i(), "k".into())])
                    ),
                    idx("w", vec![add("k".into(), 1.0.into())])
                )}
    })];
    if two_d {
        variables["v"] = serde_json::json!({"type": "unknown", "units": "1", "shape": ["x", "x"], "default": 0.0});
        let ranges = serde_json::json!({"i": {"from": "x"}, "j": {"from": "x"}});
        equations.push(serde_json::json!({
            "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges,
                    "expr": {"op": "D", "args": [idx("v", vec![i(), "j".into()])], "wrt": "t"}},
            "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges,
                    "expr": {"op": "*", "args": [idx("u", vec![i()]), idx("w", vec![add("j".into(), "k".into())])]}}
        }));
    }
    serde_json::json!({
        "esm": "2.0.0",
        "metadata": {"name": "shifted_gather", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": n}},
        "models": {"M": {"variables": variables, "equations": equations}}
    })
}

/// The `native` and `xla` programs of one `native` problem of `doc`.
fn native_and_xla(doc: &Value) -> (earthsci_ast::RhsProgram, earthsci_ast::RhsProgram) {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem, rhs_program, rhs_program_compiled};
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("builds: {e}"));
    let native = rhs_program(&prob).expect("native program");
    let xla = rhs_program_compiled(&prob, Compiler::Xla).expect("xla program");
    (native, xla)
}

/// One `eval_into` of `prog` at `k`, from a fresh workspace.
fn eval_at_k(
    prog: &earthsci_ast::RhsProgram,
    k: f64,
) -> (Result<(), earthsci_ast::RhsError>, Vec<f64>) {
    let k_at = prog
        .parameters()
        .iter()
        .position(|s| s.name == "k" || s.name.ends_with(".k"))
        .expect("k");
    let mut p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    p[k_at] = k;
    let u: Vec<f64> = (0..prog.n_states())
        .map(|i| 1.0 + 0.25 * i as f64)
        .collect();
    let fs = prog.default_forcing();
    let mut ws = prog.new_workspace();
    let mut du = vec![f64::NAN; prog.n_states()];
    let r = prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws);
    (r, du)
}

/// In range, the `xla` program's `eval_into` agrees with the `native`
/// program's, element for element.
#[test]
fn xla_program_agrees_with_native_on_a_gather_in_range() {
    if !runtime_available() {
        return;
    }
    for two_d in [false, true] {
        let (native, xla) = native_and_xla(&shifted_gather_doc(5, two_d));
        assert_eq!(native.state_layout(), xla.state_layout());
        let (rn, want) = eval_at_k(&native, 0.0);
        let (rx, got) = eval_at_k(&xla, 0.0);
        rn.expect("native: in range");
        rx.expect("xla: in range");
        for (e, (g, w)) in got.iter().zip(&want).enumerate() {
            assert!(
                within("algebraic", *g, *w, w.abs()),
                "two_d={two_d} element {e}: xla {g:e} vs native {w:e}"
            );
        }
    }
}

/// Out of range, the `xla` program returns the fault the `native` program
/// returns: the same code and the same message, naming the same element
/// (the one the evaluation order reaches first, not the first in memory).
#[test]
fn xla_program_returns_the_native_fault() {
    if !runtime_available() {
        return;
    }
    for (two_d, k) in [(false, 2.0), (false, 7.0), (true, 2.0), (true, -3.0)] {
        let (native, xla) = native_and_xla(&shifted_gather_doc(4, two_d));
        let (rn, _) = eval_at_k(&native, k);
        let (rx, _) = eval_at_k(&xla, k);
        let Err(earthsci_ast::RhsError::Fault { code, message }) = rn else {
            panic!("two_d={two_d} k={k}: native must fault, got {rn:?}");
        };
        assert_eq!(code, "E_TREEWALK_CONSTARRAY_OOB");
        assert_eq!(
            rx,
            Err(earthsci_ast::RhsError::Fault { code, message }),
            "two_d={two_d} k={k}"
        );
        // A faulted workspace's program recovers on an in-range call.
        eval_at_k(&xla, 0.0).0.expect("xla: in range after a fault");
    }
}

/// The checked fragment emits NaNs where a faulting gather feeds a tendency.
/// In-range entries retain their exact values.
#[test]
fn a_faulting_fragment_gather_emits_nan() {
    use earthsci_ast::{FragmentArgs, StateBinding, xla_runtime::client};
    use xla::{ElementType, Literal, XlaBuilder};

    if !runtime_available() {
        return;
    }
    for two_d in [false, true] {
        let (_, prog) = native_and_xla(&shifted_gather_doc(4, two_d));
        assert!(matches!(
            eval_at_k(&prog, 2.0).0,
            Err(earthsci_ast::RhsError::Fault {
                code: "E_TREEWALK_CONSTARRAY_OOB",
                ..
            })
        ));

        let fragment = prog.xla_fragment().unwrap();
        let b = XlaBuilder::new("faulting_gather_values");
        let slots = [
            b.parameter(0, ElementType::F64, &[prog.n_states() as i64], "u")
                .unwrap(),
            b.c1::<f64>(&[]).unwrap(),
        ];
        let p = b.parameter(1, ElementType::F64, &[1], "p").unwrap();
        assert_eq!(prog.parameters().len(), 1);
        let out = fragment
            .emit(
                &b,
                &StateBinding::program(prog.layout(), 0, 1),
                FragmentArgs {
                    slots: &slots,
                    p,
                    t: b.c0(0.0f64).unwrap(),
                    forcing: None,
                },
            )
            .unwrap();
        assert!(!out.checks.is_empty());
        assert_eq!(out.blocks.len(), if two_d { 2 } else { 1 });
        let mut values = Vec::new();
        let mut want = Vec::new();
        let nan = f64::NAN;
        for block in out.blocks {
            values.push(block.value);
            if block.name.ends_with(".u") {
                // w[i] + w[i + 2] + w[3], with u[i] = 1.
                want.extend([2.375, 2.625, nan, nan]);
            } else {
                assert!(block.name.ends_with(".v"), "{}", block.name);
                // u[i] * w[j + 2], with u[i] = 1.
                let row = [0.875, 1.0, nan, nan];
                for i in 0..16 {
                    want.push(row[if fragment.col_major() { i / 4 } else { i % 4 }]);
                }
            }
        }
        let root = values[0].concat_in_dim(&values[1..], 0).unwrap();
        let exe = client().unwrap().compile(&b.build(&root).unwrap()).unwrap();
        let result = exe
            .execute(&[
                Literal::vec1(&vec![1.0f64; prog.n_states()]),
                Literal::vec1(&[2.0f64]),
            ])
            .unwrap();
        let mut got = vec![0.0f64; want.len()];
        result[0][0].copy_raw_to_host_sync(&mut got, 0).unwrap();
        for (i, (g, w)) in got.into_iter().zip(want).enumerate() {
            if w.is_nan() {
                assert!(
                    g.is_nan(),
                    "two_d={two_d} element {i}: expected NaN, got {g}"
                );
            } else {
                assert_eq!(g.to_bits(), w.to_bits(), "two_d={two_d} element {i}");
            }
        }
    }
}

/// One `eval_into` of `prog` with the scalar parameters `set` (by their
/// unqualified names) over its defaults, from a fresh workspace.
fn eval_with(
    prog: &earthsci_ast::RhsProgram,
    set: &[(&str, f64)],
) -> (Result<(), earthsci_ast::RhsError>, Vec<f64>) {
    let mut p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    for (name, v) in set {
        let at = prog
            .parameters()
            .iter()
            .position(|s| s.name == *name || s.name.ends_with(&format!(".{name}")))
            .unwrap_or_else(|| panic!("parameter {name}"));
        p[at] = *v;
    }
    let u = vec![0.0; prog.n_states()];
    let fs = prog.default_forcing();
    let mut ws = prog.new_workspace();
    let mut du = vec![f64::NAN; prog.n_states()];
    let r = prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws);
    (r, du)
}

/// The `xla` program of `doc` (model `M`) against the interpreter's, at the
/// document's parameters and over a grid of the scalar parameters `c`, `d`,
/// `m` and `k` (those it declares): the same value, or the same fault with
/// the same code and message. Returns how many points faulted and how many
/// did not; `want_ok` is the interpreter's outcome at the document's own
/// parameters, when known.
fn branch_case_agrees(id: &str, doc: &Value, want_ok: Option<bool>) -> (usize, usize) {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem, rhs_program, rhs_program_compiled};
    let problem = |compiler| {
        esm_problem(
            doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{id}: builds: {e}"))
    };
    let interp = rhs_program(&problem(Compiler::Interpreter)).expect("interpreter");
    let prob = problem(Compiler::Native);
    assert_eq!(
        interp.state_layout(),
        rhs_program(&prob).expect("native").state_layout()
    );
    let xla = rhs_program_compiled(&prob, Compiler::Xla)
        .unwrap_or_else(|e| panic!("{id}: the xla program is refused: {e}"));
    let vars = &doc["models"]["M"]["variables"];
    let mut grid: Vec<Vec<(&str, f64)>> = vec![Vec::new()];
    for (name, vals) in [
        ("c", vec![1.0, -1.0]),
        ("d", vec![1.0, -1.0]),
        ("m", vec![0.0, 2.0, 3.0, 5.0]),
        ("k", vec![-12.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 13.0]),
    ] {
        if vars.get(name).is_none() {
            continue;
        }
        grid = grid
            .iter()
            .flat_map(|g| {
                vals.iter().map(move |&v| {
                    let mut g = g.clone();
                    g.push((name, v));
                    g
                })
            })
            .collect();
    }
    // The document's own parameters first.
    grid.insert(0, Vec::new());
    let (mut faults, mut values) = (0usize, 0usize);
    for (n, set) in grid.iter().enumerate() {
        let (ri, want) = eval_with(&interp, set);
        let (rx, got) = eval_with(&xla, set);
        if n == 0
            && let Some(ok) = want_ok
        {
            assert_eq!(ri.is_ok(), ok, "{id}: the interpreter's outcome: {ri:?}");
        }
        match ri {
            Ok(()) => {
                values += 1;
                rx.unwrap_or_else(|e| panic!("{id} {set:?}: xla faults: {e:?}"));
                assert_eq!(got, want, "{id} {set:?}");
            }
            Err(earthsci_ast::RhsError::Fault { code, message }) => {
                faults += 1;
                assert_eq!(code, "E_TREEWALK_CONSTARRAY_OOB", "{id} {set:?}");
                assert_eq!(
                    rx,
                    Err(earthsci_ast::RhsError::Fault { code, message }),
                    "{id} {set:?}"
                );
            }
            Err(e) => panic!("{id} {set:?}: interpreter: {e:?}"),
        }
    }
    (faults, values)
}

/// The opcodes of `doc`'s tape, for a test to pin what it exercises.
fn tape_of(doc: &Value) -> String {
    let file = load_string(&doc.to_string()).expect("loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
    oracle(&compiled, &HashMap::new()).tape_listing()
}

/// A computed-subscript const-array gather inside a branch (the shared
/// `branch_gather_*` cases of `const_array_gather_bounds`): both arms of a
/// `JmpIfZero` are evaluated and selected, and the `xla` program reports a
/// fault only where the arm holding the gather is taken, as the interpreter
/// does. Each case runs at its own parameters (whose outcome the manifest
/// states) and over a grid of the branch conditions and subscripts, so the
/// arm taken is in range, out of range, or each in some cells: the `xla`
/// program returns the interpreter's value, or its fault with the same code
/// and message.
#[test]
fn a_gather_inside_a_branch_faults_only_where_its_arm_is_taken() {
    if !runtime_available() {
        return;
    }
    let dir = common::repo_root().join("tests/conformance/const_array_gather_bounds");
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("manifest.json")).expect("manifest"),
    )
    .expect("manifest parses");
    let cases: Vec<&Value> = manifest["fixtures"]
        .as_array()
        .expect("fixtures")
        .iter()
        .filter(|f| {
            f["id"]
                .as_str()
                .is_some_and(|i| i.starts_with("branch_gather_"))
        })
        .collect();
    assert_eq!(cases.len(), 6, "the branch cases");
    let (mut faults, mut values) = (0usize, 0usize);
    for fx in cases {
        let id = fx["id"].as_str().expect("id");
        let path = dir.join(fx["path"].as_str().expect("path"));
        let doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture")).expect("json");
        // The branch is a `JmpIfZero` where its condition is one scalar.
        if !id.contains("per_cell") {
            let tape = tape_of(&doc);
            assert!(tape.contains("JmpIfZero"), "{id}: no branch on the tape");
            assert!(tape.contains("DataGather"), "{id}: no gather on the tape");
        }
        let (f, v) = branch_case_agrees(id, &doc, Some(fx["outcome"] == "pass"));
        faults += f;
        values += v;
    }
    // The grid reaches both outcomes.
    assert!(faults > 0 && values > 0, "{faults} faults, {values} values");
}

/// The other fail-closed faults inside a branch, under the same guard: a
/// read out of range at a literal subscript (a fault scan after the branch
/// on the tape), a per-cell guarded read (a fault scan) inside a scalar
/// branch, and calls of an operator definition inside a branch, whose
/// program's checks (a gather, or a fault the program raises outright) are
/// emitted inline under the arm's guard.
#[test]
fn other_faults_inside_a_branch_fault_only_where_their_arm_is_taken() {
    if !runtime_available() {
        return;
    }
    let idx = |a: Value, b: Value| serde_json::json!({"op": "index", "args": [a, b]});
    let op = |o: &str, a: Value, b: Value| serde_json::json!({"op": o, "args": [a, b]});
    let ife = |c: Value, a: Value, b: Value| serde_json::json!({"op": "ifelse", "args": [c, a, b]});
    let doc = |y: Value, per_cell: bool, params: &[&str]| -> Value {
        let mut vars = serde_json::json!({
            "tbl": {"type": "parameter", "shape": ["rows"], "default": [10.0, 20.0, 30.0, 40.0]},
            "y": {"type": "unknown"},
            "s": {"type": "unknown", "default": 0.0}
        });
        for p in params {
            vars[*p] = serde_json::json!({"type": "parameter", "default": 1.0});
        }
        let faq = |e: Value| {
            serde_json::json!({"op": "faq", "args": [], "output_idx": ["i"],
                               "ranges": {"i": {"from": "nodes"}}, "expr": e})
        };
        let eqs = if per_cell {
            vars["y"]["shape"] = serde_json::json!(["nodes"]);
            vars["s"]["shape"] = serde_json::json!(["nodes"]);
            serde_json::json!([
                {"lhs": "y", "rhs": faq(y)},
                {"lhs": faq(serde_json::json!({"op": "D", "args": [idx("s".into(), "i".into())], "wrt": "t"})),
                 "rhs": faq(idx("y".into(), "i".into()))}
            ])
        } else {
            serde_json::json!([
                {"lhs": "y", "rhs": y},
                {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": "y"}
            ])
        };
        serde_json::json!({
            "esm": "2.4.0",
            "metadata": {"name": "branch_faults", "authors": ["test"]},
            "index_sets": {"rows": {"kind": "interval", "size": 4},
                           "nodes": {"kind": "interval", "size": 5}},
            "models": {"M": {"variables": vars, "equations": eqs}}
        })
    };
    let gt0 = |v: &str| op(">", v.into(), 0.0.into());
    // y = ifelse(c > 0, tbl[k], tbl[12]): tbl[12] is out of range at build.
    let literal = doc(
        ife(
            gt0("c"),
            idx("tbl".into(), "k".into()),
            idx("tbl".into(), 12.0.into()),
        ),
        false,
        &["c", "k"],
    );
    // y[i] = ifelse(c > 0, ifelse(i <= m, tbl[i + k], tbl[i - k]), 0).
    let scan = doc(
        ife(
            gt0("c"),
            ife(
                op("<=", "i".into(), "m".into()),
                idx("tbl".into(), op("+", "i".into(), "k".into())),
                idx("tbl".into(), op("-", "i".into(), "k".into())),
            ),
            0.0.into(),
        ),
        true,
        &["c", "m", "k"],
    );
    // y = ifelse(c > 0, tbl[k], look(k + 10)), `look(j) = tbl[j]` an operator
    // definition.
    let mut call = doc(
        ife(
            gt0("c"),
            idx("tbl".into(), "k".into()),
            serde_json::json!({"op": "apply_operator", "args": [], "name": "look",
                               "bindings": {"j": op("+", "k".into(), 10.0.into())}}),
        ),
        false,
        &["c", "k"],
    );
    call["models"]["M"]["operators"] =
        serde_json::json!({"look": {"params": ["j"], "body": idx("tbl".into(), "j".into())}});
    // The same with `look(j) = tbl[12]`: out of range at build, whenever the
    // arm is taken.
    let mut raise = call.clone();
    raise["models"]["M"]["operators"]["look"]["body"] = idx("tbl".into(), 12.0.into());

    let lookup = serde_json::json!({"op": "apply_operator", "args": [], "name": "look",
                                   "bindings": {"j": "k"}});
    // A faulting condition gather must not make the nested arm call look(k).
    let mut nested = doc(
        ife(
            gt0("c"),
            ife(
                op(
                    ">",
                    op(
                        "+",
                        idx("tbl".into(), "j".into()),
                        idx("tbl".into(), "k".into()),
                    ),
                    0.0.into(),
                ),
                lookup.clone(),
                0.0.into(),
            ),
            0.0.into(),
        ),
        false,
        &["c", "j", "k"],
    );
    nested["models"]["M"]["operators"] = raise["models"]["M"]["operators"].clone();
    nested["models"]["M"]["variables"]["k"]["default"] = 5.0.into();

    // The callee's constant gather faults when taken, but must not refuse the
    // whole program during hoisting.
    let mut hoisted = doc(ife(gt0("c"), lookup, 0.0.into()), false, &["c", "k"]);
    hoisted["models"]["M"]["variables"]["indices"] =
        serde_json::json!({"type": "parameter", "shape": ["rows"], "default": [12, 1, 1, 1]});
    hoisted["models"]["M"]["operators"] = serde_json::json!({
        "look": {"params": ["j"], "body": op("+", "j".into(),
            idx("tbl".into(), idx("indices".into(), 1.into())))}
    });
    for (id, d, opcode) in [
        // The operator's program raises the fault outright (`Fault`).
        ("raise", &raise, " Fault {"),
        ("literal", &literal, "FaultScan"),
        ("scan", &scan, "FaultScan"),
        ("call", &call, "Call"),
        ("nested", &nested, "DataGather"),
        ("hoisted", &hoisted, "DataGather"),
    ] {
        let tape = tape_of(d);
        assert!(tape.contains("JmpIfZero"), "{id}: no branch on the tape");
        assert!(tape.contains(opcode), "{id}: no {opcode} on the tape");
        let (faults, values) = branch_case_agrees(id, d, None);
        assert!(
            faults > 0 && values > 0,
            "{id}: {faults} faults, {values} values"
        );
    }
}

/// Both arms of a `JmpIfZero` are emitted and joined with a `select` over
/// the slots the arms define, and over those alone: a slot neither arm
/// touches keeps its value. Forty rules, each a branch whose arm is too
/// large to become a `select` on the tape, give forty joins, not one per
/// slot defined so far at each branch (which grew the program with the
/// square of the rule count: 15 million instructions for one MOSAIC
/// Jacobian document).
#[test]
fn a_branch_joins_only_the_slots_its_arms_define() {
    if !runtime_available() {
        return;
    }
    use earthsci_ast::simulate_array::tape::xla_emit::emit_rhs;
    const N: usize = 40;
    let mut vars = serde_json::Map::new();
    let mut eqs = Vec::new();
    for k in 1..=N {
        let x = format!("x{k}");
        vars.insert(
            x.clone(),
            serde_json::json!({"type": "unknown", "units": "1", "default": 0.1 * k as f64}),
        );
        eqs.push(serde_json::json!({
            "lhs": {"op": "D", "args": [x.clone()], "wrt": "t"},
            "rhs": {"op": "ifelse", "args": [
                {"op": ">", "args": [x.clone(), 2.0]},
                {"op": "sin", "args": [{"op": "cos", "args": [{"op": "exp", "args": [
                    {"op": "*", "args": [x.clone(), "u"]}]}]}]},
                1.0
            ]}
        }));
    }
    vars.insert(
        "u".into(),
        serde_json::json!({"type": "parameter", "units": "1", "default": 0.3}),
    );
    let doc = serde_json::json!({
        "esm": "2.0.0",
        "metadata": {"name": "XlaBranchJoins"},
        "models": {"M": {"variables": vars, "equations": eqs}}
    });
    let file = load_string(&doc.to_string()).expect("loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
    let hlo = emit_rhs(&compiled)
        .expect("lowers")
        .hlo_text()
        .expect("HLO text");
    let selects = hlo.matches(" select(").count();
    assert!(
        (N..=3 * N).contains(&selects),
        "{selects} selects for {N} branches"
    );
    let program = match CompiledRhs::compile(&compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => panic!("refused rule {}: {}", e.rule, e.reason),
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    let params: HashMap<String, f64> = HashMap::new();
    let pv = oracle(&compiled, &params).params().to_vec();
    let u: Vec<f64> = (1..=N).map(|k| 0.1 * k as f64).collect();
    let want = oracle(&compiled, &params).eval(&u, 0.0);
    let got = program.eval(&u, &pv, 0.0).expect("compiled eval");
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        assert!(
            (g - w).abs() <= 1e-12 * w.abs().max(1.0),
            "du[{i}]: compiled {g:e} vs interpreter {w:e}"
        );
    }
}

/// With the power-lowering pass applied (esm-libraries-spec §2.5.14, "Power
/// lowering"), the XLA program and the per-cell interpreter evaluate the same
/// tree of multiplications, divisions, square roots and absolute values: no
/// rewritten power reaches the XLA emitter's own `pow` spelling (`xla_pow`),
/// whose repeated squaring rounds differently. They agree bit for bit except
/// at a negative half-integer exponent, whose division by a square root XLA's
/// algebraic simplifier turns into a multiplication by its reciprocal square
/// root (`a / sqrt(b)` to `a * rsqrt(b)`), which is not correctly rounded:
/// there they agree within two units in the last place.
#[test]
fn lowered_powers_agree_with_the_interpreter() {
    if !runtime_available() {
        return;
    }
    let exponents: [f64; 16] = [
        -4.0, -3.5, -3.0, -2.5, -2.0, -1.5, -1.0, -0.5, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0,
    ];
    let mut variables = serde_json::Map::new();
    let mut equations = Vec::new();
    for (i, c) in exponents.iter().enumerate() {
        let u = format!("u{i}");
        variables.insert(
            u.clone(),
            serde_json::json!({"type": "unknown", "units": "1", "default": 1.0}),
        );
        // A computed base without a transcendental: XLA's `exp` is not the
        // interpreter's, and the comparison is of the power's spelling.
        let base = serde_json::json!({"op": "+", "args": [u.clone(), 0.25]});
        equations.push(serde_json::json!({
            "lhs": {"op": "D", "args": [u.clone()], "wrt": "t"},
            "rhs": {"op": "^", "args": [base, c]}
        }));
    }
    let doc = serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "LoweredPowers"},
        "models": {"M": {"variables": variables, "equations": equations}}
    });
    let (lowered, fired) = earthsci_ast::lower_powers(&doc);
    assert_eq!(fired, exponents.len());
    let file = load_string(&lowered.to_string()).expect("loads");
    let compiled = Rc::new(ArrayCompiled::from_file(&file).expect("compiles"));
    let program = CompiledRhs::compile(&compiled).expect("xla compiles");
    let params: HashMap<String, f64> = HashMap::new();
    let param_vec = oracle(&compiled, &params).params().to_vec();
    let n = compiled.state_variable_names().len();
    let names = compiled.state_variable_names().to_vec();
    let mut differ = vec![(0usize, 0u64); n];
    for k in 0..400 {
        let u: Vec<f64> = (0..n)
            .map(|i| 0.013 + 0.0371 * ((k * 7 + i * 13) % 500) as f64)
            .collect();
        let want = oracle(&compiled, &params).eval(&u, 0.0);
        let got = program.eval(&u, &param_vec, 0.0).expect("compiled eval");
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            if g.to_bits() != w.to_bits() {
                differ[i].0 += 1;
                differ[i].1 = differ[i].1.max(g.to_bits().abs_diff(w.to_bits()));
            }
        }
    }
    for (i, (count, ulps)) in differ.iter().enumerate() {
        let c: f64 = exponents[names[i]
            .trim_start_matches(|ch: char| !ch.is_ascii_digit())
            .parse::<usize>()
            .unwrap()];
        eprintln!("x^{c}: {count} of 400 differ, by at most {ulps} units in the last place");
        let negative_half = c < 0.0 && c.fract() != 0.0;
        let allowed = if negative_half { 2 } else { 0 };
        assert!(
            *ulps <= allowed,
            "x^{c}: XLA and the interpreter differ by {ulps} units in the last place"
        );
    }
}
