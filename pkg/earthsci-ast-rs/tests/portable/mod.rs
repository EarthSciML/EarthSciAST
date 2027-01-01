//! Native-against-interpreter checks that need no filesystem, shared by the
//! wasm suite (`tests/wasm_suite.rs`, run under Node on wasm32) and its host
//! mirror (`tests/portable_native_interpreter.rs`).
//!
//! Every document is embedded with `include_str!`. Each check builds the same
//! document under `compiler = native` and `compiler = interpreter` IN THE SAME
//! PROCESS and requires the two to agree bit for bit: bit-identity is a
//! per-target rule (a platform's math library rounds transcendentals its own
//! way, so results on wasm and on the host are compared to their own
//! interpreter, never to each other).
//!
//! Two sets of documents:
//! - the scaling tier's committed small fixtures
//!   (`tests/conformance/scaling/fixtures/`): the right-hand side at one
//!   state, where any `native` refusal fails (native is required for every
//!   document);
//! - the documents of the inline-test tiers that need no filesystem
//!   (`broadcast_alignment`, `scalar_operator_semantics`, every
//!   `pde_inline_*`): the build-time fields and the whole trajectory at the
//!   times the document's own tests assert at, with default parameters and
//!   initial conditions. The assertions themselves are the native-only
//!   inline-test runner's business (its module is not compiled for wasm32),
//!   and `mounted_component_tests` is left out because a mount is a file
//!   reference.

#![allow(dead_code)]

pub mod lanes;
pub mod rhs;
pub mod rows;

use earthsci_ast::{
    Alg, Compiler, ProblemOptions, Rhs, SolveOptions, esm_problem, load_document, rhs_program,
    solve,
};
use serde_json::Value;

macro_rules! scaling_fixture {
    ($fam:literal, $n:literal) => {
        (
            $fam,
            $n,
            include_str!(concat!(
                "../../../../tests/conformance/scaling/fixtures/",
                $fam,
                "/",
                $fam,
                "_N",
                $n,
                ".esm"
            )),
        )
    };
}

/// `(family, nominal N, document)` for the portable parity tests.
pub const SCALING_FIXTURES: &[(&str, u64, &str)] = &[
    scaling_fixture!("stencil_1d", 100),
    scaling_fixture!("stencil_1d", 1000),
    scaling_fixture!("stencil_2d", 100),
    scaling_fixture!("stencil_2d", 1000),
    scaling_fixture!("stencil_3d", 100),
    scaling_fixture!("stencil_3d", 1000),
    scaling_fixture!("stencil_4d", 100),
    scaling_fixture!("stencil_4d", 1000),
    scaling_fixture!("transport_3d", 100),
    scaling_fixture!("transport_3d", 1000),
    scaling_fixture!("chemistry_grid", 100),
    scaling_fixture!("chemistry_grid", 1000),
    scaling_fixture!("prefix_scan", 100),
    scaling_fixture!("prefix_scan", 1000),
    scaling_fixture!("source_receptor", 100),
    scaling_fixture!("source_receptor", 1000),
    // Native/interpreter parity at two sizes of the same strip grid.
    ("regrid", 32, include_str!("regrid_N32.esm")),
    scaling_fixture!("regrid", 100),
    scaling_fixture!("unstructured_gather", 100),
    scaling_fixture!("unstructured_gather", 1000),
    scaling_fixture!("scalar_chemistry", 100),
    scaling_fixture!("scalar_chemistry", 1000),
    scaling_fixture!("gather_index", 100),
    scaling_fixture!("gather_index", 1000),
    scaling_fixture!("column_search", 100),
    scaling_fixture!("column_search", 1000),
    scaling_fixture!("column_sum", 100),
    scaling_fixture!("column_sum", 1000),
    scaling_fixture!("join_keyed", 100),
    scaling_fixture!("join_keyed", 1000),
    scaling_fixture!("makearray_scan", 100),
    scaling_fixture!("makearray_scan", 1000),
    scaling_fixture!("suffix_scan", 100),
    scaling_fixture!("suffix_scan", 1000),
    scaling_fixture!("ragged_contraction", 100),
    // The per-cell oracle revisits the mesh for each output. Keep two
    // permuted periodic meshes with 5–7 neighbours per cell.
    (
        "ragged_contraction",
        225,
        include_str!("ragged_contraction_N225.esm"),
    ),
    scaling_fixture!("makearray_nested_sum", 100),
    scaling_fixture!("makearray_nested_sum", 1000),
    scaling_fixture!("band_transpose", 100),
    scaling_fixture!("band_transpose", 1000),
];

macro_rules! tier_doc {
    ($tier:literal, $id:literal, $path:literal, $model:literal) => {
        (
            concat!($tier, "/", $id),
            $model,
            include_str!(concat!("../../../../tests/", $path)),
        )
    };
}

macro_rules! corpus_doc {
    ($path:literal) => {
        ($path, include_str!(concat!("../../../../tests/", $path)))
    };
}

/// Documents whose contractions run over a tuple list (a join gate, a ragged
/// bound) and one that mixes per-variable element types.
pub const TUPLE_LIST_AND_PRECISION_DOCS: &[(&str, &str)] = &[
    corpus_doc!("valid/faq/join_disaggregation_m2m.esm"),
    corpus_doc!("valid/faq/join_disaggregation_m2m_permuted.esm"),
    corpus_doc!("valid/faq/join_on_data_columns.esm"),
    corpus_doc!("valid/faq/join_on_self_join.esm"),
    corpus_doc!("valid/faq/join_on_self_join_syms.esm"),
    corpus_doc!("valid/faq/ragged_member_gather.esm"),
    corpus_doc!("conformance/expression_templates/import_rebind_keyed_factors/expanded.esm"),
    corpus_doc!("fixtures/element_type/float32_state_float64_neighbour.esm"),
];

/// `(tier/fixture id, model, document)` for the inline-test tiers' documents.
pub const INLINE_TIER_DOCS: &[(&str, &str, &str)] = &[
    tier_doc!(
        "broadcast_alignment",
        "bare_rank_lift",
        "valid/array_broadcast/bare_rank_lift.esm",
        "bare_rank_lift"
    ),
    tier_doc!(
        "broadcast_alignment",
        "bare_mixed_rank_product",
        "valid/array_broadcast/bare_mixed_rank_product.esm",
        "bare_mixed_rank_product"
    ),
    tier_doc!(
        "broadcast_alignment",
        "bare_axis_permuted_operand",
        "valid/array_broadcast/bare_axis_permuted_operand.esm",
        "bare_axis_permuted_operand"
    ),
    tier_doc!(
        "broadcast_alignment",
        "broadcast_node_mixed_rank",
        "valid/array_broadcast/broadcast_node_mixed_rank.esm",
        "broadcast_node_mixed_rank"
    ),
    tier_doc!(
        "broadcast_alignment",
        "anonymous_shape_positional",
        "conformance/broadcast_alignment/fixtures/anonymous_shape_positional.esm",
        "anonymous_shape_positional"
    ),
    tier_doc!(
        "broadcast_alignment",
        "unary_broadcast_fn",
        "conformance/broadcast_alignment/fixtures/unary_broadcast_fn.esm",
        "unary_broadcast_fn"
    ),
    tier_doc!(
        "broadcast_alignment",
        "observed_expression_aligned",
        "conformance/broadcast_alignment/fixtures/observed_expression_aligned.esm",
        "observed_expression_aligned"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_covers",
        "conformance/declared_shape_cover/fixtures/definition_covers.esm",
        "DefinitionCovers"
    ),
    tier_doc!(
        "declared_shape_cover",
        "tendency_covers",
        "conformance/declared_shape_cover/fixtures/tendency_covers.esm",
        "TendencyCovers"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_covers",
        "conformance/declared_shape_cover/fixtures/initial_condition_covers.esm",
        "InitialConditionCovers"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_some_cells",
        "conformance/declared_shape_cover/fixtures/initial_condition_some_cells.esm",
        "InitialConditionSomeCells"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_solved",
        "conformance/declared_shape_cover/fixtures/initial_condition_solved.esm",
        "InitialConditionSolved"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_repeats",
        "conformance/declared_shape_cover/fixtures/definition_operand_repeats.esm",
        "DefinitionOperandRepeats"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_fewer_axes",
        "conformance/declared_shape_cover/fixtures/definition_operand_fewer_axes.esm",
        "DefinitionOperandFewerAxes"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_of_definition",
        "conformance/declared_shape_cover/fixtures/definition_operand_of_definition.esm",
        "DefinitionOperandOfDefinition"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_of_computed_definition",
        "conformance/declared_shape_cover/fixtures/definition_operand_of_computed_definition.esm",
        "DefinitionOperandOfComputedDefinition"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_chosen",
        "conformance/declared_shape_cover/fixtures/definition_operand_chosen.esm",
        "DefinitionOperandChosen"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_chosen_in_definition",
        "conformance/declared_shape_cover/fixtures/definition_operand_chosen_in_definition.esm",
        "DefinitionOperandChosenInDefinition"
    ),
    tier_doc!(
        "declared_shape_cover",
        "definition_operand_beside_application",
        "conformance/declared_shape_cover/fixtures/definition_operand_beside_application.esm",
        "DefinitionOperandBesideApplication"
    ),
    tier_doc!(
        "declared_shape_cover",
        "tendency_operand_repeats",
        "conformance/declared_shape_cover/fixtures/tendency_operand_repeats.esm",
        "TendencyOperandRepeats"
    ),
    tier_doc!(
        "declared_shape_cover",
        "tendency_operand_fewer_axes",
        "conformance/declared_shape_cover/fixtures/tendency_operand_fewer_axes.esm",
        "TendencyOperandFewerAxes"
    ),
    tier_doc!(
        "declared_shape_cover",
        "tendency_operand_of_definition",
        "conformance/declared_shape_cover/fixtures/tendency_operand_of_definition.esm",
        "TendencyOperandOfDefinition"
    ),
    tier_doc!(
        "declared_shape_cover",
        "tendency_operand_chosen",
        "conformance/declared_shape_cover/fixtures/tendency_operand_chosen.esm",
        "TendencyOperandChosen"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_operand_repeats",
        "conformance/declared_shape_cover/fixtures/initial_condition_operand_repeats.esm",
        "InitialConditionOperandRepeats"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_operand_fewer_axes",
        "conformance/declared_shape_cover/fixtures/initial_condition_operand_fewer_axes.esm",
        "InitialConditionOperandFewerAxes"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_operand_of_definition",
        "conformance/declared_shape_cover/fixtures/initial_condition_operand_of_definition.esm",
        "InitialConditionOperandOfDefinition"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_operand_chosen",
        "conformance/declared_shape_cover/fixtures/initial_condition_operand_chosen.esm",
        "InitialConditionOperandChosen"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_operand_beside_application",
        "conformance/declared_shape_cover/fixtures/initial_condition_operand_beside_application.esm",
        "InitialConditionOperandBesideApplication"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_solved_operand_repeats",
        "conformance/declared_shape_cover/fixtures/initial_condition_solved_operand_repeats.esm",
        "InitialConditionSolvedOperandRepeats"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_solved_operand_fewer_axes",
        "conformance/declared_shape_cover/fixtures/initial_condition_solved_operand_fewer_axes.esm",
        "InitialConditionSolvedOperandFewerAxes"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_solved_operand_of_definition",
        "conformance/declared_shape_cover/fixtures/initial_condition_solved_operand_of_definition.esm",
        "InitialConditionSolvedOperandOfDefinition"
    ),
    tier_doc!(
        "declared_shape_cover",
        "initial_condition_solved_operand_chosen",
        "conformance/declared_shape_cover/fixtures/initial_condition_solved_operand_chosen.esm",
        "InitialConditionSolvedOperandChosen"
    ),
    tier_doc!(
        "scalar_operator_semantics",
        "scalar_operator_semantics",
        "conformance/scalar_operator_semantics/fixtures/scalar_operator_semantics.esm",
        "Ops"
    ),
    tier_doc!(
        "scalar_operator_semantics",
        "boolean_literal_false",
        "conformance/scalar_operator_semantics/fixtures/boolean_literal_false.esm",
        "FalseOp"
    ),
    tier_doc!(
        "scalar_operator_semantics",
        "pow_alias",
        "conformance/scalar_operator_semantics/fixtures/pow_alias.esm",
        "PowAlias"
    ),
    tier_doc!(
        "scalar_operator_semantics",
        "boolean_literal_true",
        "conformance/scalar_operator_semantics/fixtures/boolean_literal_true.esm",
        "TrueOp"
    ),
    tier_doc!(
        "scalar_operator_semantics",
        "pre_passthrough",
        "conformance/scalar_operator_semantics/fixtures/pre_passthrough.esm",
        "PrePassthrough"
    ),
    tier_doc!(
        "pde_inline_array_overrides",
        "column_array_overrides",
        "conformance/pde_inline_array_overrides/fixtures/column_array_overrides.esm",
        "Column"
    ),
    tier_doc!(
        "pde_inline_array_overrides",
        "slab_array_overrides_rank2",
        "conformance/pde_inline_array_overrides/fixtures/slab_array_overrides_rank2.esm",
        "Slab"
    ),
    tier_doc!(
        "pde_inline_dead_observed",
        "dead_observed",
        "conformance/pde_inline_dead_observed/fixtures/dead_observed.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_ic_param_override",
        "ic_param_override",
        "conformance/pde_inline_ic_param_override/fixtures/ic_param_override.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_ic_param_override",
        "ic_param_override_rank3",
        "conformance/pde_inline_ic_param_override/fixtures/ic_param_override_rank3.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_ic_param_override",
        "ic_param_default_rank3",
        "conformance/pde_inline_ic_param_override/fixtures/ic_param_default_rank3.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_observed_indexed_lhs",
        "observed_indexed_lhs",
        "conformance/pde_inline_observed_indexed_lhs/fixtures/observed_indexed_lhs.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_observed_indexed_lhs",
        "observed_bare_index_lhs",
        "conformance/pde_inline_observed_indexed_lhs/fixtures/observed_bare_index_lhs.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_observed_indexed_lhs",
        "observed_called_index_lhs",
        "conformance/pde_inline_observed_indexed_lhs/fixtures/observed_called_index_lhs.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_observed_param_rank2",
        "observed_param_rank2",
        "conformance/pde_inline_observed_param_rank2/fixtures/observed_param_rank2.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_observed_rank2",
        "observed_rank2",
        "conformance/pde_inline_observed_rank2/fixtures/observed_rank2.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_observed_state_dependent",
        "observed_state_dependent",
        "conformance/pde_inline_observed_state_dependent/fixtures/observed_state_dependent.esm",
        "M"
    ),
    tier_doc!(
        "pde_inline_reference_dimension_names",
        "reference_dimension_names",
        "conformance/pde_inline_reference_dimension_names/fixtures/reference_dimension_names.esm",
        "M"
    ),
    tier_doc!(
        "value_invention_geometry",
        "edge_enumeration_ode",
        "conformance/value_invention_geometry/fixtures/edge_enumeration_ode.esm",
        "EdgeEnumerationODE"
    ),
    tier_doc!(
        "value_invention_geometry",
        "nearest_generator_ode",
        "conformance/value_invention_geometry/fixtures/nearest_generator_ode.esm",
        "NearestGeneratorODE"
    ),
    tier_doc!(
        "value_invention_geometry",
        "bin_skolem_count_ode",
        "conformance/value_invention_geometry/fixtures/bin_skolem_count_ode.esm",
        "BinSkolemCountODE"
    ),
];

macro_rules! corpus_doc {
    ($path:literal) => {
        ($path, include_str!(concat!("../../../../tests/", $path)))
    };
}

/// `(path under tests/, document)` for the corpus documents whose geometry
/// (the `lib/geometry.esm` overlap areas) the tape lowers: native must build
/// each one, and agree with the interpreter on the build-time fields and the
/// right-hand side.
pub const GEOMETRY_DOCS: &[(&str, &str)] = &[
    corpus_doc!("conformance/build_once_spatial_field/fixtures/build_once_spatial_ode.esm"),
    corpus_doc!("conformance/pushdown/fixtures/pushdown_polygon_area.esm"),
    corpus_doc!("coupling/cross_domain_coupling.esm"),
    corpus_doc!("coupling/interfaces.esm"),
    corpus_doc!("valid/geometry/conservative_regrid_assembly.esm"),
    corpus_doc!("valid/geometry/polygon_intersection_area_padded_ring.esm"),
    corpus_doc!("valid/geometry/polygon_intersection_area_planar.esm"),
    corpus_doc!("valid/wildfire_atmosphere_ocean.esm"),
];

fn options(compiler: Compiler, model: Option<&str>) -> ProblemOptions {
    ProblemOptions {
        compiler: Some(compiler),
        rhs: Rhs::Always,
        model_name: model.map(str::to_string),
        ..Default::default()
    }
}

/// The first position where two vectors differ in their bits, if any.
fn first_bit_difference(a: &[f64], b: &[f64]) -> Option<(usize, f64, f64)> {
    if a.len() != b.len() {
        return Some((a.len().min(b.len()), f64::NAN, f64::NAN));
    }
    a.iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits())
        .map(|i| (i, a[i], b[i]))
}

/// A `variable_map` whose `lifting` is `mean` or `integral` is reserved by
/// esm-spec §10.5, so both compilers refuse a document carrying one with
/// `unsupported_construct`, naming the kind. Check that, then drop those edges
/// so the rest of the document (its geometry) is still compared.
fn refuses_then_drops_reserved_lifting(id: &str, doc: &mut Value) {
    let reserved = |c: &Value| matches!(c["lifting"].as_str(), Some("mean" | "integral"));
    let Some(kind) = doc["coupling"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| reserved(c)))
        .map(|c| c["lifting"].as_str().unwrap_or_default().to_string())
    else {
        return;
    };
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        match esm_problem(&*doc, (0.0, 1.0), options(compiler, None)) {
            Ok(_) => panic!("{id}: {compiler:?} builds a reserved '{kind}' lifting"),
            Err(e) => {
                let message = e.to_string();
                assert!(
                    message.contains("unsupported_construct") && message.contains(&kind),
                    "{id}: {compiler:?} refuses with the wrong diagnostic: {message}"
                );
            }
        }
    }
    if let Some(cs) = doc["coupling"].as_array_mut() {
        cs.retain(|c| !reserved(c));
    }
}

/// Native and the interpreter give the same right-hand side, bit for bit, on
/// one scaling fixture. Native is required for every document, so a refusal
/// fails. The document is parsed once: native builds from the raw JSON (the
/// route that rewrites the document before typing it) and the interpreter
/// from the typed document, so both `esm_problem` input routes run.
pub fn check_scaling_fixture(family: &str, n: u64, text: &str) {
    let raw: Value = serde_json::from_str(text).expect("the fixture parses");
    let doc = load_document(&raw).expect("the fixture loads");
    let interp = esm_problem(&doc, (0.0, 1.0), options(Compiler::Interpreter, None))
        .unwrap_or_else(|e| panic!("{family} N={n}: the interpreter does not build it: {e}"));
    let native = esm_problem(&raw, (0.0, 1.0), options(Compiler::Native, None))
        .unwrap_or_else(|e| panic!("{family} N={n}: native does not build it: {e}"));
    assert_rhs_agrees(&format!("{family} N={n}"), &native, &interp);
}

/// Native builds `text` with every rule on the tape, and its right-hand side
/// at one state is the interpreter's, bit for bit.
pub fn check_native_rhs_doc(id: &str, text: &str) {
    let mut doc: Value = serde_json::from_str(text).expect("the document parses");
    supply_state_defaults(&mut doc);
    let interp = esm_problem(&doc, (0.0, 1.0), options(Compiler::Interpreter, None))
        .unwrap_or_else(|e| panic!("{id}: the interpreter does not build it: {e}"));
    let native = esm_problem(&doc, (0.0, 1.0), options(Compiler::Native, None))
        .unwrap_or_else(|e| panic!("{id}: native does not build it: {e}"));
    assert_rhs_agrees(id, &native, &interp);
}

/// The two problems' right-hand sides at one state, compared bit for bit,
/// each through its public program: native's is the strict tape (a rule off
/// the tape refuses the program), the interpreter's the per-cell oracle.
fn assert_rhs_agrees(
    label: &str,
    native: &earthsci_ast::EsmProblem,
    interp: &earthsci_ast::EsmProblem,
) {
    let names = native.state_variable_names();
    assert_eq!(names, interp.state_variable_names(), "{label}: state order");
    let state: Vec<f64> = (0..names.len())
        .map(|p| 1.0 + 0.1 * (0.37 * p as f64).sin())
        .collect();
    let dy = rhs::ProblemRhs::new(native).eval(&state, 0.0);
    let idy = rhs::ProblemRhs::new(interp).eval(&state, 0.0);
    if let Some((i, a, b)) = first_bit_difference(&dy, &idy) {
        panic!(
            "{label}: native dy differs from the interpreter's at {} ({a} vs {b})",
            names[i]
        );
    }
}

/// The span and save times the document's own tests use for `model`.
fn test_times(doc: &Value, model: &str) -> (f64, f64, Vec<f64>) {
    let tests = doc["models"][model]["tests"]
        .as_array()
        .or_else(|| doc["reaction_systems"][model]["tests"].as_array());
    let (mut t0, mut t1) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut times = Vec::new();
    for t in tests.into_iter().flatten() {
        if let (Some(a), Some(b)) = (
            t["time_span"]["start"].as_f64(),
            t["time_span"]["end"].as_f64(),
        ) {
            t0 = t0.min(a);
            t1 = t1.max(b);
        }
        for a in t["assertions"].as_array().into_iter().flatten() {
            if let Some(x) = a["time"].as_f64() {
                times.push(x);
            }
        }
    }
    if !t0.is_finite() || !t1.is_finite() {
        (t0, t1) = (0.0, 1.0);
    }
    times.push(t1);
    times.retain(|x| *x >= t0 && *x <= t1);
    times.sort_by(|a, b| a.total_cmp(b));
    times.dedup_by(|a, b| a.to_bits() == b.to_bits());
    (t0, t1, times)
}

/// Native and the interpreter agree bit for bit on one inline-test tier
/// document: its build-time fields, and, when it has a right-hand side, the
/// whole saved trajectory (states and the observeds saved beside them).
pub fn check_inline_tier_doc(id: &str, model: &str, text: &str) {
    let doc: Value = serde_json::from_str(text).expect("the document parses");
    let (t0, t1, saveat) = test_times(&doc, model);
    let mut probs = Vec::new();
    for c in [Compiler::Interpreter, Compiler::Native] {
        let rhs = Rhs::Auto;
        let opts = ProblemOptions {
            rhs,
            ..options(c, Some(model))
        };
        let p = esm_problem(&doc, (t0, t1), opts)
            .unwrap_or_else(|e| panic!("{id}: {} does not build it: {e}", c.as_str()));
        probs.push(p);
    }
    let (ip, np) = (&probs[0], &probs[1]);
    let mut names: Vec<&String> = ip.observed_fields().keys().collect();
    names.sort();
    let mut native_names: Vec<&String> = np.observed_fields().keys().collect();
    native_names.sort();
    assert_eq!(names, native_names, "{id}: build-time field names");
    for name in names {
        let a = ip.observed_fields()[name]
            .as_slice_memory_order()
            .map(<[f64]>::to_vec);
        let b = np.observed_fields()[name]
            .as_slice_memory_order()
            .map(<[f64]>::to_vec);
        let (a, b) = (
            a.unwrap_or_else(|| ip.observed_fields()[name].iter().copied().collect()),
            b.unwrap_or_else(|| np.observed_fields()[name].iter().copied().collect()),
        );
        if let Some((i, x, y)) = first_bit_difference(&a, &b) {
            panic!("{id}: build-time field {name}[{i}]: interpreter {x}, native {y}");
        }
    }
    assert_eq!(
        ip.is_dynamic(),
        np.is_dynamic(),
        "{id}: dynamic under one compiler only"
    );
    if !ip.is_dynamic() {
        return;
    }
    let opts = SolveOptions {
        alg: Alg::Erk,
        reltol: Some(1e-10),
        abstol: Some(1e-12),
        saveat: Some(saveat),
        ..Default::default()
    };
    let is = solve(ip, &opts).unwrap_or_else(|e| panic!("{id}: interpreter solve: {e}"));
    let ns = solve(np, &opts).unwrap_or_else(|e| panic!("{id}: native solve: {e}"));
    assert_eq!(
        is.state_variable_names, ns.state_variable_names,
        "{id}: saved rows"
    );
    assert_eq!(is.time, ns.time, "{id}: save times");
    for (row, name) in is.state_variable_names.iter().enumerate() {
        if let Some((i, x, y)) = first_bit_difference(&is.state[row], &ns.state[row]) {
            panic!(
                "{id}: {name} at t = {}: interpreter {x}, native {y}",
                is.time[i]
            );
        }
    }
}

/// Give every `[vertices, 2]` parameter the document leaves with no value a
/// square vertex ring, the k-th one (in name order) shifted by k along both
/// coordinates so consecutive rings overlap. Several geometry documents
/// declare their polygon operands as data the caller supplies; built without
/// it they are refused (`E_TREEWALK_MISSING_DATA`, esm-spec §10.10).
fn supply_polygon_rings(doc: &mut Value) {
    let Some(models) = doc.get_mut("models").and_then(Value::as_object_mut) else {
        return;
    };
    for model in models.values_mut() {
        let Some(vars) = model.get_mut("variables").and_then(Value::as_object_mut) else {
            continue;
        };
        let mut names: Vec<String> = vars
            .iter()
            .filter(|(_, v)| {
                v["type"] == "parameter"
                    && v.get("default").is_none()
                    && v.get("update").is_none()
                    && v["shape"].as_array().is_some_and(|s| s.len() == 2)
            })
            .map(|(k, _)| k.clone())
            .collect();
        names.sort();
        for (k, name) in names.iter().enumerate() {
            let o = k as f64;
            vars[name]["default"] =
                serde_json::json!([[o, o], [o + 2.0, o], [o + 2.0, o + 2.0], [o, o + 2.0]]);
        }
    }
}

/// Native builds one geometry document with no rule off the tape, and agrees
/// with the interpreter bit for bit on every build-time field and on the
/// right-hand side at one state, with the right-hand side forced on.
pub fn check_geometry_doc(id: &str, text: &str) {
    let mut doc: Value = serde_json::from_str(text).expect("the document parses");
    supply_polygon_rings(&mut doc);
    supply_state_defaults(&mut doc);
    refuses_then_drops_reserved_lifting(id, &mut doc);
    let interp = esm_problem(&doc, (0.0, 1.0), options(Compiler::Interpreter, None))
        .unwrap_or_else(|e| panic!("{id}: the interpreter does not build it: {e}"));
    let native = esm_problem(&doc, (0.0, 1.0), options(Compiler::Native, None))
        .unwrap_or_else(|e| panic!("{id}: native does not build it: {e}"));
    let mut names: Vec<&String> = interp.observed_fields().keys().collect();
    names.sort();
    let mut native_names: Vec<&String> = native.observed_fields().keys().collect();
    native_names.sort();
    assert_eq!(names, native_names, "{id}: build-time field names");
    for name in names {
        let a: Vec<f64> = interp.observed_fields()[name].iter().copied().collect();
        let b: Vec<f64> = native.observed_fields()[name].iter().copied().collect();
        if let Some((i, x, y)) = first_bit_difference(&a, &b) {
            panic!("{id}: build-time field {name}[{i}]: interpreter {x}, native {y}");
        }
    }
    if !native.is_dynamic() || !interp.is_dynamic() {
        return;
    }
    assert_rhs_agrees(id, &native, &interp);
}

/// Give every ODE state (a `D` target on some equation's left-hand side) that
/// declares no `default` a starting value of 0.0. Several corpus documents
/// leave their states' starting values to the harness; built without one they
/// are refused (`E_TREEWALK_MISSING_INITIAL_VALUE`, esm-spec §11.4).
pub fn supply_state_defaults(doc: &mut serde_json::Value) {
    fn d_target(lhs: &serde_json::Value) -> Option<String> {
        match lhs.get("op").and_then(|o| o.as_str()) {
            Some("D") => {
                let a = lhs.get("args")?.get(0)?;
                a.as_str()
                    .map(str::to_string)
                    .or_else(|| a.get("args")?.get(0)?.as_str().map(str::to_string))
            }
            Some("faq") => d_target(lhs.get("expr")?),
            _ => None,
        }
    }
    let Some(models) = doc.get_mut("models").and_then(|m| m.as_object_mut()) else {
        return;
    };
    for model in models.values_mut() {
        let targets: Vec<String> = model
            .get("equations")
            .and_then(|e| e.as_array())
            .map(|eqs| eqs.iter().filter_map(|e| d_target(e.get("lhs")?)).collect())
            .unwrap_or_default();
        let Some(vars) = model.get_mut("variables").and_then(|v| v.as_object_mut()) else {
            continue;
        };
        for t in targets {
            if let Some(v) = vars.get_mut(&t)
                && v.get("default").is_none()
            {
                v["default"] = serde_json::json!(0.0);
            }
        }
    }
}

/// Table reads behind a condition, with one to three subscripts computed from
/// the state. A subscript outside its table where the condition fails is no
/// fault, one where it holds is the interpreter's fault: the same code and
/// message, with the same values otherwise. Host and wasm32 both run it, so
/// every target marks a missed read the way its fault scan expects.
pub fn check_guarded_table_reads() {
    let u = || serde_json::json!({"op": "index", "args": ["u", "i"]});
    let sub = |k: i64| serde_json::json!({"op": "+", "args": [{"op": "floor", "args": [u()]}, k]});
    for m in 1..=3usize {
        let table = (0..m).fold(serde_json::json!(1.5), |v, _| serde_json::json!([v, v, v]));
        let mut read = vec![serde_json::json!("C")];
        read.extend((0..m).map(|d| sub(if d == 0 { 3 } else { 2 })));
        let c_axes = &["a", "b", "c"][..m];
        let doc = serde_json::json!({
            "esm": "2.0.0",
            "metadata": {"name": "guarded_table_reads"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["i"], "default": 0.0},
                    "C": {"type": "unknown", "shape": c_axes}
                },
                "equations": [
                    {"lhs": "C", "rhs": {"op": "const", "args": [], "value": table}},
                    {
                        "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                                "expr": {"op": "D", "args": [u()], "wrt": "t"},
                                "ranges": {"i": [1, 6]}},
                        "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                                "ranges": {"i": [1, 6]},
                                "expr": {"op": "ifelse", "args": [
                                    {"op": ">", "args": [u(), -1.0]},
                                    {"op": "index", "args": read}, 0.0]}}
                    }
                ]
            }}
        });
        // `floor(u) + 3` leaves the table below `u = -2`, which the condition
        // never reads, and from `u = 1` on, which it does.
        let run = |compiler, state: &[f64; 6]| {
            let doc = load_document(&doc).unwrap_or_else(|e| panic!("load: {e}"));
            let prob = esm_problem(&doc, (0.0, 1.0), options(compiler, None))
                .unwrap_or_else(|e| panic!("build: {e}"));
            let prog = rhs_program(&prob).unwrap_or_else(|e| panic!("rhs_program: {e}"));
            let p = prog
                .parameter_vector(&std::collections::HashMap::new())
                .unwrap();
            let (mut ws, mut du) = (prog.new_workspace(), [f64::NAN; 6]);
            prog.eval_into(
                state,
                &[],
                &p,
                0.0,
                &prog.default_forcing(),
                &mut du,
                &mut ws,
            )
            .map(|()| du.map(f64::to_bits))
            .map_err(|e| e.to_string())
        };
        for (state, faults) in [
            ([0.5, -0.5, -4.5, 0.25, -9.0, 0.0], false),
            ([0.5, -0.5, -4.5, 1.25, -9.0, 7.0], true),
        ] {
            let want = run(Compiler::Interpreter, &state);
            assert_eq!(want.is_err(), faults, "{m} subscripts: {want:?}");
            assert_eq!(run(Compiler::Native, &state), want, "{m} subscripts");
        }
    }
}
