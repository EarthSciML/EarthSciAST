//! WebAssembly test suite — exercises the wasm-supported surface of the toolkit
//! in a real wasm runtime (Node.js). Run with:
//!
//! ```bash
//! cargo test --target wasm32-unknown-unknown --test wasm_suite
//! ```
//!
//! (requires `wasm-bindgen-test-runner`; see `.cargo/config.toml`). This lives in
//! its own integration-test target on purpose: `cargo test --test wasm_suite`
//! builds only the library plus this file, NOT the native-only unit tests and
//! the other 40-odd integration tests — those read fixtures off disk and use
//! tempfiles, neither of which works on `wasm32-unknown-unknown`. Fixtures are
//! embedded with `include_str!` since wasm has no filesystem.
#![cfg(target_arch = "wasm32")]

use std::collections::HashMap;
use wasm_bindgen_test::*;

use earthsci_ast::{
    Alg, SolveOptions, component_graph, free_variables, load_string, stoichiometric_matrix,
    to_json, validate,
};

/// Scalar exponential-decay ODE: `dx/dt = k·x`, `k = -1`, `x(0) = 1` ⇒
/// `x(t) = e^{-t}`. Exercises the pure-ODE (diffsol/Faer) path in wasm.
const SCALAR_ODE: &str = r#"
    {
      "esm": "2.0.0",
      "metadata": {
        "name": "decay",
        "description": "scalar exponential decay"
      },
      "models": {
        "Decay": {
          "variables": {
            "x": {
              "type": "unknown",
              "default": 1.0
            },
            "k": {
              "type": "parameter",
              "default": -1.0
            }
          },
          "equations": [
            {
              "lhs": {
                "op": "D",
                "args": [
                  "x"
                ],
                "wrt": "t"
              },
              "rhs": {
                "op": "*",
                "args": [
                  "k",
                  "x"
                ]
              }
            }
          ]
        }
      }
    }
    "#;

/// Discretized 1D heat equation (method-of-lines, 4 cells, Dirichlet BCs) — a
/// geometry-free array PDE. Shared cross-language conformance fixture.
const HEAT_1D: &str = include_str!("../../../tests/fixtures/faq/15_discretized_1d_heat.esm");

/// Minimal reaction system `A → B` for the stoichiometry subsystem.
const REACTIONS: &str = r#"{
  "esm": "2.0.0",
  "metadata": { "name": "chem", "description": "minimal A -> B reaction" },
  "reaction_systems": {
    "Chem": {
      "species": { "A": { "default": 1.0 }, "B": { "default": 0.0 } },
      "parameters": {},
      "reactions": [
        {
          "id": "R1",
          "substrates": [{ "species": "A", "stoichiometry": 1 }],
          "products": [{ "species": "B", "stoichiometry": 1 }],
          "rate": { "op": "*", "args": [0.5, "A"] }
        }
      ]
    }
  }
}"#;

// --- parse / validate / serialize -------------------------------------------

#[wasm_bindgen_test]
fn loads_validates_and_roundtrips() {
    let file = load_string(SCALAR_ODE).expect("load scalar ODE");
    let result = validate(&file);
    assert!(
        result.is_valid,
        "model should validate: schema={:?} structural={:?}",
        result.schema_errors, result.structural_errors
    );

    // save → load round-trips to an equivalent, still-valid document.
    let json = to_json(&file).expect("save");
    let reloaded = load_string(&json).expect("reload saved JSON");
    assert!(
        validate(&reloaded).is_valid,
        "round-tripped model must validate"
    );
}

#[wasm_bindgen_test]
fn expression_analysis() {
    let file = load_string(SCALAR_ODE).expect("load");
    let rhs = &file.models.as_ref().unwrap()["Decay"].equations[0].rhs; // k * x
    let fv = free_variables(rhs);
    assert!(
        fv.contains("k") && fv.contains("x"),
        "free vars of k*x = {fv:?}"
    );
    assert_eq!(fv.len(), 2, "exactly {{k, x}}: {fv:?}");
}

// --- simulation --------------------------------------------------------------

fn find_state<'a>(sol: &'a earthsci_ast::Solution, name: &str) -> &'a [f64] {
    let row = sol
        .state_variable_names
        .iter()
        .position(|n| n == name || n.ends_with(&format!(".{name}")))
        .unwrap_or_else(|| panic!("{name} not in {:?}", sol.state_variable_names));
    &sol.state[row]
}

#[wasm_bindgen_test]
fn scalar_ode_matches_analytic() {
    let file = load_string(SCALAR_ODE).expect("load");
    let opts = SolveOptions {
        saveat: Some(vec![1.0]),
        ..SolveOptions::default()
    };
    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: HashMap::new().clone(),
            u0: HashMap::new().clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("scalar ODE simulate in wasm");
    let x = find_state(&sol, "x");
    let last = *x.last().unwrap();
    let want = (-1.0f64).exp(); // e^{-1}
    assert!((last - want).abs() < 1e-4, "x(1) = {last}, want {want}");
}

#[wasm_bindgen_test]
fn array_pde_heat_matches_analytic() {
    let file = load_string(HEAT_1D).expect("load 1D heat");
    let ic: HashMap<String, f64> = [
        ("u[1]", 0.5877852522924731),
        ("u[2]", 0.9510565162951535),
        ("u[3]", 0.9510565162951536),
        ("u[4]", 0.5877852522924732),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(100_000),
        saveat: Some(vec![0.1]),
        ..Default::default()
    };
    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 0.1),
        earthsci_ast::ProblemOptions {
            p: HashMap::new().clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("array PDE simulate in wasm");

    // Exact discrete-eigenvalue decay at t=0.1 (fixture assertions).
    for (name, want) in [
        ("u[1]", 0.22620612381309183),
        ("u[2]", 0.36600919679294946),
        ("u[3]", 0.36600919679294946),
        ("u[4]", 0.22620612381309183),
    ] {
        let got = *find_state(&sol, name).last().unwrap();
        assert!((got - want).abs() < 1e-3, "{name}: got {got}, want {want}");
    }
}

// --- reactions ---------------------------------------------------------------

#[wasm_bindgen_test]
fn reaction_stoichiometry() {
    let file = load_string(REACTIONS).expect("load reactions");
    let rs = &file.reaction_systems.as_ref().expect("reaction_systems")["Chem"];
    let m = stoichiometric_matrix(rs);
    assert_eq!(m.len(), 2, "2 species rows: {m:?}");
    assert_eq!(m[0].len(), 1, "1 reaction column: {m:?}");
    // A → B conserves mass, so the reaction's column sums to 0, with one species
    // consumed (−1) and one produced (+1).
    let mut col: Vec<f64> = m.iter().map(|row| row[0]).collect();
    assert!(
        col.iter().sum::<f64>().abs() < 1e-12,
        "column sums to 0: {col:?}"
    );
    col.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert!(
        (col[0] + 1.0).abs() < 1e-12 && (col[1] - 1.0).abs() < 1e-12,
        "coeffs should be {{-1, +1}}: {col:?}"
    );
}

// --- graph / metadata --------------------------------------------------------

#[wasm_bindgen_test]
fn component_graph_and_version() {
    let file = load_string(SCALAR_ODE).expect("load");
    let graph = component_graph(&file);
    assert_eq!(graph.nodes.len(), 1, "one model node");
    assert_eq!(graph.nodes[0].id, "Decay");

    assert!(!earthsci_ast::LIBRARY_VERSION.is_empty());
    assert!(!earthsci_ast::SCHEMA_VERSION.is_empty());
}

// --- native against the interpreter, on wasm32 -------------------------------
//
// Rust native must stay portable: every tape change has to compile AND agree
// with the interpreter here, serially, as it does on the host. The checks and
// the embedded documents live in `tests/portable/mod.rs`, which
// `tests/portable_native_interpreter.rs` also runs on the host; the two runs
// compare native with their OWN interpreter, because bit-identity is a
// per-target rule.

mod portable;

#[wasm_bindgen_test]
fn whole_columns_as_lanes() {
    portable::lanes::check_whole_columns();
    portable::lanes::check_lanes_of_many_columns();
    portable::lanes::check_lanes_with_own_scalars();
}

#[wasm_bindgen_test]
fn referenced_array_projections() {
    portable::lanes::check_referenced_array_projections();
}

#[wasm_bindgen_test]
fn cases_by_row() {
    portable::rows::check_cases_by_row();
}

#[wasm_bindgen_test]
fn rows_nothing_reads() {
    portable::rows::check_rows_nothing_reads();
}

#[wasm_bindgen_test]
fn sums_over_a_table() {
    portable::rows::check_a_sum_over_a_table();
}

#[wasm_bindgen_test]
fn lane_forms_beyond_a_column() {
    portable::lanes::check_forms_beyond_a_column();
}

#[wasm_bindgen_test]
fn guarded_table_reads() {
    portable::check_guarded_table_reads();
}

/// One wasm test per scaling family, over its committed small fixtures.
macro_rules! scaling_family {
    ($test:ident, $family:literal) => {
        #[wasm_bindgen_test]
        fn $test() {
            let mut seen = 0;
            for (f, n, text) in portable::SCALING_FIXTURES {
                if *f == $family {
                    portable::check_scaling_fixture(f, *n, text);
                    seen += 1;
                }
            }
            assert!(seen > 0, "no committed fixture for {}", $family);
        }
    };
}

scaling_family!(scaling_stencil_1d, "stencil_1d");
scaling_family!(scaling_stencil_2d, "stencil_2d");
scaling_family!(scaling_stencil_3d, "stencil_3d");
scaling_family!(scaling_stencil_4d, "stencil_4d");
scaling_family!(scaling_transport_3d, "transport_3d");
scaling_family!(scaling_chemistry_grid, "chemistry_grid");
scaling_family!(scaling_prefix_scan, "prefix_scan");
scaling_family!(scaling_source_receptor, "source_receptor");
scaling_family!(scaling_regrid, "regrid");
scaling_family!(scaling_unstructured_gather, "unstructured_gather");
scaling_family!(scaling_scalar_chemistry, "scalar_chemistry");
scaling_family!(scaling_gather_index, "gather_index");
scaling_family!(scaling_column_search, "column_search");
scaling_family!(scaling_column_sum, "column_sum");
scaling_family!(scaling_join_keyed, "join_keyed");
scaling_family!(scaling_makearray_scan, "makearray_scan");
scaling_family!(scaling_suffix_scan, "suffix_scan");
scaling_family!(scaling_ragged_contraction, "ragged_contraction");
scaling_family!(scaling_makearray_nested_sum, "makearray_nested_sum");
scaling_family!(scaling_band_transpose, "band_transpose");

/// The corpus geometry documents (the `lib/geometry.esm` overlap-area
/// templates), native against the interpreter.
#[wasm_bindgen_test]
fn geometry_documents() {
    for (id, text) in portable::GEOMETRY_DOCS {
        portable::check_geometry_doc(id, text);
    }
}

/// Join-gated and ragged contractions, and per-variable element types.
#[wasm_bindgen_test]
fn tuple_list_contractions_and_element_types() {
    for (id, text) in portable::TUPLE_LIST_AND_PRECISION_DOCS {
        portable::check_native_rhs_doc(id, text);
    }
}

/// One wasm test per inline-test tier, over its documents.
macro_rules! inline_tier {
    ($test:ident, $tier:literal) => {
        #[wasm_bindgen_test]
        fn $test() {
            let prefix = concat!($tier, "/");
            let mut seen = 0;
            for (id, model, text) in portable::INLINE_TIER_DOCS {
                if id.starts_with(prefix) {
                    portable::check_inline_tier_doc(id, model, text);
                    seen += 1;
                }
            }
            assert!(seen > 0, "no document for {}", $tier);
        }
    };
}

inline_tier!(inline_broadcast_alignment, "broadcast_alignment");
inline_tier!(inline_declared_shape_cover, "declared_shape_cover");
inline_tier!(
    inline_scalar_operator_semantics,
    "scalar_operator_semantics"
);
inline_tier!(inline_pde_array_overrides, "pde_inline_array_overrides");
inline_tier!(inline_pde_dead_observed, "pde_inline_dead_observed");
inline_tier!(inline_pde_ic_param_override, "pde_inline_ic_param_override");
inline_tier!(
    inline_pde_observed_indexed_lhs,
    "pde_inline_observed_indexed_lhs"
);
inline_tier!(
    inline_pde_observed_param_rank2,
    "pde_inline_observed_param_rank2"
);
inline_tier!(inline_pde_observed_rank2, "pde_inline_observed_rank2");
inline_tier!(
    inline_pde_observed_state_dependent,
    "pde_inline_observed_state_dependent"
);
inline_tier!(
    inline_pde_reference_dimension_names,
    "pde_inline_reference_dimension_names"
);

// --- in-memory references (the browser host's load path) ---------------------

/// A document importing a template library the host fetched itself: no
/// filesystem, so the only way the ref resolves is through the sources.
#[wasm_bindgen_test]
fn refs_resolve_from_in_memory_sources() {
    use earthsci_ast::{Sources, missing_refs, resolve_refs};
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": { "name": "importer", "description": "imports a library" },
      "models": { "M": {
        "operator_imports": [ { "ref": "${LIB}/template_import_lib.esm" } ],
        "variables": { "x": { "type": "unknown", "units": "1", "default": 1.0 },
                       "y": { "type": "unknown", "units": "1" } },
        "equations": [
          { "lhs": { "op": "D", "args": ["x"], "wrt": "t" }, "rhs": { "op": "-", "args": ["x"] } },
          { "lhs": "y", "rhs": { "op": "scale_by_n", "args": ["x"] } }
        ] } }
    }"#;
    let mut sources = Sources::new();
    sources.insert_var("LIB", "https://example.org/lib");
    assert_eq!(
        missing_refs(doc, "/m.esm", &sources),
        vec!["https://example.org/lib/template_import_lib.esm"]
    );
    sources.insert_file(
        "https://example.org/lib/template_import_lib.esm",
        include_str!("../../../tests/valid/template_import_lib.esm"),
    );
    assert!(missing_refs(doc, "/m.esm", &sources).is_empty());
    let file = resolve_refs(doc, "/m.esm", &sources, &Default::default()).expect("resolves");
    let text = to_json(&file).unwrap();
    assert!(!text.contains("operator_imports"));
    load_string(&text).expect("self-contained");
}

#[wasm_bindgen_test]
fn an_array_state_reads_as_a_field() {
    let file = load_string(HEAT_1D).expect("load 1D heat");
    let u0 = [
        0.5877852522924731,
        0.9510565162951535,
        0.9510565162951536,
        0.5877852522924732,
    ]
    .iter()
    .enumerate()
    .map(|(i, v)| (format!("u[{}]", i + 1), *v))
    .collect();
    let prob = earthsci_ast::esm_problem(
        &file,
        (0.0, 0.1),
        earthsci_ast::ProblemOptions {
            u0,
            ..Default::default()
        },
    )
    .unwrap();
    let mut opts = SolveOptions::default();
    opts.sample_evenly(0.0, 0.1, 3);
    let sol = earthsci_ast::solve(&prob, &opts).unwrap();
    let field = sol.field("u").expect("u is an array state");
    assert_eq!(field.shape, vec![4]);
    assert_eq!(field.data.len(), 3 * 4);
    assert_eq!(
        field.data[4 * 2 + 1],
        *find_state(&sol, "u[2]").last().unwrap()
    );
}

#[wasm_bindgen_test]
fn a_requested_array_observed_reads_as_a_field() {
    let file = load_string(include_str!("fixtures/output/array_observed_grid.esm")).unwrap();
    let prob = earthsci_ast::esm_problem(
        &file,
        (0.0, 10.0),
        earthsci_ast::ProblemOptions {
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .unwrap();
    let opts = SolveOptions {
        output_observed: vec!["flux".to_string()],
        saveat: Some(vec![0.0, 10.0]),
        ..Default::default()
    };
    let sol = earthsci_ast::solve(&prob, &opts).unwrap();
    let flux = sol.field("flux").expect("a requested observed is a field");
    let c = sol.field("c").unwrap();
    assert_eq!(flux.shape, vec![3, 2]);
    // Cell (i, j) = (3, 2), last frame: weight 3 + 10*2.
    let at = 6 + 2 * 2 + 1;
    assert!((flux.data[at] - 0.001 * c.data[at] * 23.0).abs() < 1e-12);
}

/// The JS `Solution.field` reads a recorded array observed and an array
/// state by bare or qualified name: `Grid.flux` as well as `flux`.
#[cfg(feature = "wasm")]
#[wasm_bindgen_test]
fn the_js_solution_reads_fields_by_bare_or_qualified_name() {
    let json = include_str!("fixtures/output/array_observed_grid.esm");
    let prob = earthsci_ast::wasm::Problem::build(json, 0.0, 10.0, "{}", "{}")
        .unwrap_or_else(|_| panic!("builds"));
    let sol = prob
        .solve(r#"{"outputPoints": 3, "outputObserved": ["flux"]}"#, None)
        .unwrap_or_else(|_| panic!("solves"));
    let shape = |v: wasm_bindgen::JsValue| {
        let s = js_sys::Reflect::get(&v, &"shape".into()).unwrap();
        js_sys::Array::from(&s)
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect::<Vec<_>>()
    };
    for name in ["flux", "Grid.flux", "c", "Grid.c"] {
        let f = sol
            .field(name)
            .unwrap_or_else(|e| panic!("field({name}): {e:?}"));
        assert_eq!(shape(f), vec![3.0, 2.0], "{name}");
    }
}
