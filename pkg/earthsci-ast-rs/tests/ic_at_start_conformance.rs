//! The `ic_at_start` conformance suite (`tests/conformance/ic_at_start/`;
//! esm-spec §11.4.2, CONFORMANCE_SPEC §5.56): an `ic` right-hand side is
//! evaluated once, at `tspan[0]`, and may read `t`, data-fed parameters at
//! their value there, shaped parameters and observeds over them, but no state.
//!
//! Each case builds its fixture with the case's `tspan`, `p`, providers and
//! `sample_time`, and checks the initial state against `expected` through the
//! public accessor and through a solve's first saved point, bit for bit
//! between the two; a refusal case checks the construction error's code.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;

use earthsci_ast::provider::{DataProvider, ProviderError};
use earthsci_ast::{
    Compiler, ProblemOptions, SolveOptions, esm_problem, initial_state,
    initial_state_with_snapshot, remake, solve,
};
use ndarray::ArrayD;
use serde_json::Value;

use crate::common;
use crate::common::LinearProvider;

fn numbers(v: &Value) -> HashMap<String, f64> {
    v.as_object()
        .map(|o| {
            o.iter()
                .map(|(k, x)| (k.clone(), x.as_f64().expect("a number")))
                .collect()
        })
        .unwrap_or_default()
}

fn build(
    c: &Value,
    tspan: (f64, f64),
) -> Result<earthsci_ast::EsmProblem, earthsci_ast::SimulateError> {
    let providers: HashMap<String, Box<dyn DataProvider>> = c["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let p = LinearProvider::from_manifest(p);
            (p.key.clone(), Box::new(p) as Box<dyn DataProvider>)
        })
        .collect();
    let path = common::category_dir("ic_at_start").join(c["fixture"].as_str().unwrap());
    esm_problem(
        path.as_path(),
        tspan,
        ProblemOptions {
            compiler: Some(Compiler::Native),
            providers,
            p: numbers(&c["p"]),
            sample_time: c["sample_time"].as_f64(),
            ..Default::default()
        },
    )
}

#[test]
fn ic_at_start_conformance() {
    let m = common::tier_manifest("ic_at_start");
    assert_eq!(m["category"].as_str(), Some("ic_at_start"));
    let rtol = m["tolerances"]["rtol"].as_f64().unwrap();
    let atol = m["tolerances"]["atol"].as_f64().unwrap();
    let cases = m["cases"].as_array().unwrap();
    assert!(cases.len() >= 10, "the manifest must not go vacuous");
    for c in cases {
        let id = c["id"].as_str().unwrap();
        let tspan = common::floats(&c["tspan"]);
        let tspan = (tspan[0], tspan[1]);
        if let Some(code) = c["error_code"].as_str() {
            let err = match build(c, tspan).and_then(|p| initial_state(&p).map(|_| ())) {
                Ok(()) => panic!("{id}: expected the refusal {code}, but the Problem built"),
                Err(e) => e.to_string(),
            };
            assert!(err.contains(code), "{id}: expected {code}, got: {err}");
            continue;
        }
        let prob = build(c, tspan).unwrap_or_else(|e| panic!("{id}: builds: {e}"));
        let u0 = initial_state(&prob).unwrap_or_else(|e| panic!("{id}: initial state: {e}"));
        let names = prob.state_variable_names();
        let expected = numbers(&c["expected"]);
        let got: HashMap<&str, f64> = names
            .iter()
            .map(String::as_str)
            .zip(u0.iter().copied())
            .collect();
        let mut want_names: Vec<&String> = expected.keys().collect();
        let mut got_names: Vec<&&str> = got.keys().collect();
        want_names.sort();
        got_names.sort();
        assert_eq!(
            got_names.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            want_names.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            "{id}: the state elements"
        );
        for (n, want) in &expected {
            let v = got[n.as_str()];
            assert!(
                (v - want).abs() <= atol + rtol * want.abs(),
                "{id}: {n} = {v}, expected {want}"
            );
        }
        // The state a solve starts from, after the accessor ran.
        let sol = solve(
            &prob,
            &SolveOptions {
                saveat: Some(vec![tspan.0]),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{id}: solve: {e}"));
        for (k, n) in names.iter().enumerate() {
            assert_eq!(
                sol.state[k][0].to_bits(),
                u0[k].to_bits(),
                "{id}: {n}: the accessor and the solve's initial state differ"
            );
        }
        // After a solve the forcing buffer holds a later record; the initial
        // state still reads the record at tspan[0].
        let again = initial_state(&prob).unwrap_or_else(|e| panic!("{id}: again: {e}"));
        assert_eq!(again, u0, "{id}: the initial state after a solve");
    }
}

/// `remake` with a new `tspan` evaluates the `ic` right-hand sides at the
/// new start (esm-libraries-spec §2.5.5).
#[test]
fn remake_to_a_new_start_reevaluates_the_ic() {
    let m = common::tier_manifest("ic_at_start");
    let c = m["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "t_at_nonzero_start")
        .expect("the case");
    let prob = build(c, (10.0, 11.0)).unwrap();
    let moved = remake(
        &prob,
        &earthsci_ast::Remake {
            tspan: Some((0.0, 1.0)),
            ..Default::default()
        },
    )
    .unwrap();
    let names = moved.state_variable_names();
    let u0 = initial_state(&moved).unwrap();
    let a = names.iter().position(|n| n == "T.a").unwrap();
    assert_eq!(u0[a], 1.0, "a = 2*0 + 1 at the new start");
}

/// [`LinearProvider`] as a stateful, record-based provider: the record in effect at
/// `t` is the one at its latest refresh time at or before `t`, and it answers
/// `None` ("record unchanged") when that is the record it last delivered, as
/// an EarthSciIO provider does when its record anchor did not move. Counts
/// every ask.
struct Stateful {
    inner: LinearProvider,
    anchor: Option<f64>,
    asks: std::rc::Rc<std::cell::Cell<usize>>,
}

impl DataProvider for Stateful {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        self.inner.sample()
    }
    fn refresh(&mut self, t: f64) -> Result<Option<ArrayD<f64>>, ProviderError> {
        self.asks.set(self.asks.get() + 1);
        let Some(a) = self
            .inner
            .times
            .iter()
            .copied()
            .filter(|&a| a <= t)
            .reduce(f64::max)
        else {
            return Ok(None);
        };
        if self.anchor == Some(a) {
            return Ok(None);
        }
        self.anchor = Some(a);
        Ok(Some(self.inner.at(a)))
    }
    fn refresh_times(&self) -> Vec<f64> {
        self.inner.times.clone()
    }
}

/// The case `id` of the manifest.
fn case(id: &str) -> Value {
    common::tier_manifest("ic_at_start")["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no case {id}"))
}

/// `c`'s fixture (edited by `edit`) built over `tspan` with stateful
/// providers; also returns each provider's ask counter, by key.
#[allow(clippy::type_complexity)]
fn build_stateful(
    c: &Value,
    tspan: (f64, f64),
    edit: impl FnOnce(&mut Value),
) -> (
    earthsci_ast::EsmProblem,
    HashMap<String, std::rc::Rc<std::cell::Cell<usize>>>,
) {
    let mut asks = HashMap::new();
    let providers: HashMap<String, Box<dyn DataProvider>> = c["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let mut inner = LinearProvider::from_manifest(p);
            // A record at the start of the run, so the record in effect there
            // is the manifest's value at `t0 = 5`.
            inner.times = vec![5.0, 8.0];
            let count = std::rc::Rc::new(std::cell::Cell::new(0));
            asks.insert(inner.key.clone(), count.clone());
            let key = inner.key.clone();
            let p = Stateful {
                inner,
                anchor: None,
                asks: count,
            };
            (key, Box::new(p) as Box<dyn DataProvider>)
        })
        .collect();
    let path = common::category_dir("ic_at_start").join(c["fixture"].as_str().unwrap());
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    edit(&mut doc);
    let prob = esm_problem(
        &doc,
        tspan,
        ProblemOptions {
            compiler: Some(Compiler::Native),
            providers,
            p: numbers(&c["p"]),
            sample_time: c["sample_time"].as_f64(),
            ..Default::default()
        },
    )
    .expect("builds");
    (prob, asks)
}

fn expect_start(id: &str, prob: &earthsci_ast::EsmProblem, u0: &[f64], c: &Value) {
    let names = prob.state_variable_names();
    for (n, want) in numbers(&c["expected"]) {
        let k = names.iter().position(|x| *x == n).expect("a state");
        assert_eq!(u0[k], want, "{id}: {n}");
    }
}

/// A provider whose record did not change since construction sampled it
/// answers `None`; the initial state still reads that record.
#[test]
fn initial_state_reads_an_unchanged_record() {
    let c = case("data_fed_discrete_at_start");
    let (prob, _) = build_stateful(&c, (5.0, 9.0), |_| {});
    let u0 = initial_state(&prob).expect("an initial state");
    expect_start("unchanged record", &prob, &u0, &c);
}

#[test]
fn a_partial_ic_reads_the_provider_record_at_the_start() {
    use serde_json::json;
    let mut c = case("data_fed_discrete_sample_time_differs");
    c["sample_time"] = json!(8.0);
    c["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["key"] == "H.F");
    let (prob, _) = build_stateful(&c, (5.0, 9.0), |doc| {
        doc["esm"] = json!("2.6.0");
        doc["index_sets"]["cells"] = json!({"kind": "interval", "size": 4});
        doc["index_sets"]["rows"] = json!({"kind": "interval", "size": 2});
        doc["index_sets"]["members"] = json!({"kind": "derived", "from_faq": "member_set"});
        let model = &mut doc["models"]["H"];
        let field = model["variables"]["F"].take();
        model["variables"] = json!({
            "F": field,
            "present": {"type": "unknown", "shape": ["members"]},
            "u": {"type": "unknown", "shape": ["cells"], "default": 0}
        });
        model["equations"] = json!([
            {"lhs": {"op": "index", "args": ["present", "e"]}, "rhs": {
                "op": "faq", "id": "member_set", "args": [], "distinct": true,
                "semiring": "bool_and_or", "output_idx": ["e"], "ranges": {"j": {"from": "rows"}},
                "key": "j", "expr": {"op": "true", "args": []}
            }},
            {"lhs": {"op": "ic", "args": ["u"]}, "rhs": {
                "op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "members"}},
                "expr": {"op": "index", "args": ["F", 1, "i"]}
            }},
            {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0}
        ]);
    });
    let u0 = initial_state(&prob).unwrap();
    let sol = solve(
        &prob,
        &SolveOptions {
            saveat: Some(vec![5.0]),
            ..Default::default()
        },
    )
    .unwrap();
    let at_start: Vec<_> = sol.state[..u0.len()].iter().map(|row| row[0]).collect();
    assert_eq!(at_start, [120.0, 220.0, 0.0, 0.0]);
    assert_eq!(u0, at_start);
    assert_eq!(initial_state(&prob).unwrap(), at_start);
}

/// A provider whose only readable record is the one at `t = 8`: asking it for
/// the record in effect earlier fails.
struct LateOnly;

impl DataProvider for LateOnly {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        Ok(ArrayD::from_elem(ndarray::IxDyn(&[]), 4.0))
    }
    fn refresh(&mut self, t: f64) -> Result<Option<ArrayD<f64>>, ProviderError> {
        if t < 8.0 {
            return Err(ProviderError::new("unreadable record"));
        }
        self.sample().map(Some)
    }
    fn refresh_times(&self) -> Vec<f64> {
        vec![8.0]
    }
}

/// `q` with a provider that cannot read the start of the run, and `x`, `y`
/// seeded by `equations` (with `ic(z) = 5` alongside), under `strip`.
fn late_provider_problem(
    equations: Value,
    strip: &[&str],
) -> Result<earthsci_ast::EsmProblem, earthsci_ast::SimulateError> {
    use serde_json::json;
    let mut eqs = vec![
        json!({"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 0}),
        json!({"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 0}),
        json!({"lhs": {"op": "D", "args": ["z"], "wrt": "t"}, "rhs": 0}),
        json!({"lhs": {"op": "ic", "args": ["z"]}, "rhs": 5}),
    ];
    eqs.extend(equations.as_array().unwrap().iter().cloned());
    let doc = json!({
        "esm": "2.6.0", "metadata": {"name": "late_provider"},
        "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
        "models": {"H": {
            "variables": {
                "q": {"type": "parameter", "default": 3.0,
                      "update": {"kind": "data", "source": "met", "from": {"file_variable": "q"}}},
                "x": {"type": "unknown", "default": 1.0},
                "y": {"type": "unknown", "default": 2.0},
                "z": {"type": "unknown", "default": 0.0}
            },
            "equations": eqs
        }}
    });
    let providers: HashMap<String, Box<dyn DataProvider>> = HashMap::from([(
        "H.q".to_string(),
        Box::new(LateOnly) as Box<dyn DataProvider>,
    )]);
    esm_problem(
        &doc,
        (5.0, 9.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            providers,
            sample_time: Some(8.0),
            strip: earthsci_ast::StripSet::from_names(strip.iter().copied())
                .expect("strip classes"),
            ..Default::default()
        },
    )
}

/// The implicit part of the initialization system, handed to the caller
/// (`strip = ["initialization"]`), is not evaluated, so the start of the run
/// needs no record of `q` it reads: the unknowns start from their defaults.
#[test]
fn a_stripped_initialization_reads_no_provider_for_the_callers_equations() {
    use serde_json::json;
    let equations = json!([
        {"lhs": {"op": "ic", "args": ["x"]},
         "rhs": {"op": "+", "args": [{"op": "ic", "args": ["y"]}, "q"]}},
        {"lhs": {"op": "ic", "args": ["y"]},
         "rhs": {"op": "-", "args": [10, {"op": "ic", "args": ["x"]}]}}
    ]);
    let prob = late_provider_problem(equations, &["initialization"]).expect("builds");
    let names = prob.state_variable_names();
    let u0 = initial_state(&prob).expect("the caller's equations need no record of q");
    let got: HashMap<&str, f64> = names.iter().map(String::as_str).zip(u0).collect();
    assert_eq!(got["H.x"], 1.0);
    assert_eq!(got["H.y"], 2.0);
    assert_eq!(got["H.z"], 5.0);
}

/// An initialization step the build evaluates still reads `q` at the start of
/// the run, so the unreadable record there is reported.
#[test]
fn an_evaluated_initialization_step_reads_its_provider_at_the_start() {
    use serde_json::json;
    let equations = json!([
        {"lhs": {"op": "ic", "args": ["x"]},
         "rhs": {"op": "+", "args": [{"op": "ic", "args": ["y"]}, "q"]}}
    ]);
    let prob = late_provider_problem(equations, &[]).expect("builds");
    let err = initial_state(&prob).expect_err("the step reads q at t0 = 5");
    assert!(err.to_string().contains("unreadable record"), "{err}");
}

#[test]
fn a_snapshot_skips_provider_reads_for_supplied_blocks() {
    use serde_json::json;
    for x_rhs in [
        json!("q"),
        json!({"op": "+", "args": [{"op": "ic", "args": ["z"]}, "q"]}),
    ] {
        let equations = json!([
            {"lhs": {"op": "ic", "args": ["x"]}, "rhs": x_rhs},
            {"lhs": {"op": "ic", "args": ["y"]},
             "rhs": {"op": "+", "args": [{"op": "ic", "args": ["x"]}, 1]}}
        ]);
        let prob = late_provider_problem(equations, &[]).expect("builds");
        let err = initial_state(&prob).expect_err("initializing x reads q at t0 = 5");
        assert!(err.to_string().contains("unreadable record"), "{err}");

        let snapshot = HashMap::from([("H.x", &[12.0][..])]);
        let u0 = initial_state_with_snapshot(&prob, &snapshot).expect("x is supplied");
        let got: HashMap<_, _> = prob.state_variable_names().into_iter().zip(u0).collect();
        assert_eq!(got["H.x"], 12.0);
        assert_eq!(got["H.y"], 13.0);
        assert_eq!(got["H.z"], 5.0);
    }
}

/// `initial_state` between two solves leaves the providers able to give the
/// second solve the record in effect at its start, not the first solve's last.
#[test]
fn a_solve_after_initial_state_starts_from_the_record_at_its_start() {
    let c = case("data_fed_discrete_at_start");
    let (prob, _) = build_stateful(&c, (5.0, 9.0), |_| {});
    // The state rows; the observed rows a solution carries after them are not
    // part of the initial state.
    let n = prob.state_variable_names().len();
    let at_start = |sol: &earthsci_ast::Solution| -> Vec<f64> {
        sol.state[..n].iter().map(|row| row[0]).collect()
    };
    let opts = SolveOptions {
        saveat: Some(vec![5.0]),
        ..Default::default()
    };
    let first = solve(&prob, &opts).expect("the first solve");
    let u0 = initial_state(&prob).expect("an initial state");
    expect_start("between solves", &prob, &u0, &c);
    let second = solve(&prob, &opts).expect("the second solve");
    assert_eq!(at_start(&first), u0);
    assert_eq!(at_start(&second), u0);
}

/// `initial_state` asks only the providers whose fields an `ic` reads.
#[test]
fn initial_state_samples_only_the_providers_an_ic_reads() {
    let c = case("data_fed_discrete_sample_time_differs");
    // `s` starts at a constant: no `ic` reads `q` any more.
    let (prob, asks) = build_stateful(&c, (5.0, 9.0), |doc| {
        for eq in doc["models"]["H"]["equations"].as_array_mut().unwrap() {
            if eq["lhs"] == serde_json::json!({"op": "ic", "args": ["s"]}) {
                eq["rhs"] = serde_json::json!(27.5);
            }
        }
    });
    let (f, q) = (asks["H.F"].get(), asks["H.q"].get());
    let u0 = initial_state(&prob).expect("an initial state");
    expect_start("read cone", &prob, &u0, &c);
    assert!(asks["H.F"].get() > f, "F is read by ic(m)");
    assert_eq!(asks["H.q"].get(), q, "no ic reads q");
}

#[test]
fn stripped_initialization_leaves_provider_reads_to_the_caller() {
    use earthsci_ast::{StripSet, stripped};
    use serde_json::json;

    struct LaterRecord;
    impl DataProvider for LaterRecord {
        fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
            Ok(ndarray::arr0(8.0).into_dyn())
        }
        fn refresh(&mut self, t: f64) -> Result<Option<ArrayD<f64>>, ProviderError> {
            if t < 8.0 {
                return Err(ProviderError::new("the earlier record is unreadable"));
            }
            self.sample().map(Some)
        }
        fn refresh_times(&self) -> Vec<f64> {
            vec![5.0, 8.0]
        }
    }

    let mut doc = json!({
        "esm": "2.6.0", "metadata": {"name": "StrippedInitialization"},
        "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "default": 2},
                "y": {"type": "unknown", "default": 3},
                "rate": {"type": "unknown"},
                "q": {"type": "parameter", "default": 0, "update": {
                    "kind": "data", "source": "met", "from": {"file_variable": "q"}
                }}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "q"},
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 0},
                {"lhs": "rate", "rhs": "q"},
                {"lhs": {"op": "ic", "args": ["x"]},
                 "rhs": {"op": "+", "args": [{"op": "ic", "args": ["y"]}, "rate"]}},
                {"lhs": {"op": "ic", "args": ["y"]},
                 "rhs": {"op": "-", "args": [10, {"op": "ic", "args": ["x"]}]}}
            ]
        }}
    });
    let build = |doc: &Value| {
        esm_problem(
            doc,
            (5.0, 9.0),
            ProblemOptions {
                strip: StripSet::INITIALIZATION,
                providers: [("M.q".into(), Box::new(LaterRecord) as Box<dyn DataProvider>)].into(),
                sample_time: Some(8.0),
                ..Default::default()
            },
        )
    };
    let prob = build(&doc).expect("the caller owns the equations that need q at startup");
    let init = stripped(&prob).initialization();
    assert_eq!(init.x0, [Some(2.0), Some(3.0)]);
    assert_eq!(init.residuals.len(), 2);

    doc["models"]["M"]["equations"][4]["rhs"] = json!(3);
    let err = build(&doc).expect_err("the selected step reads q through rate");
    assert!(
        err.to_string().contains("the earlier record is unreadable"),
        "{err}"
    );
}

/// An unknown an algebraic `faq` equation defines (no `D`) is an observed
/// (esm-spec §6.3.1): an `ic` reading it is evaluated, not refused.
#[test]
fn an_ic_reads_an_algebraically_defined_unknown() {
    let path = common::category_dir("ic_at_start").join("fixtures/ic_reads_t.esm");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for eq in doc["models"]["T"]["equations"].as_array_mut().unwrap() {
        if eq["lhs"] == "rate" {
            eq["lhs"] = serde_json::json!({
                "op": "faq", "args": [], "output_idx": ["i"],
                "ranges": {"i": {"from": "x"}},
                "expr": {"op": "index", "args": ["rate", "i"]}
            });
        }
    }
    let prob = esm_problem(
        &doc,
        (10.0, 11.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("builds");
    let u0 = initial_state(&prob).expect("an initial state");
    let names = prob.state_variable_names();
    let u: Vec<f64> = (1..=3)
        .map(|i| {
            let cell = format!("T.u[{i}]");
            u0[names.iter().position(|n| *n == cell).expect("a cell")]
        })
        .collect();
    assert_eq!(u, [6.0, 7.0, 8.0], "u = i + 0.5*10");
}
