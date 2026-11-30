//! Loading a document whose references are held in memory
//! ([`earthsci_ast::missing_refs`], [`earthsci_ast::resolve_refs`]): the
//! browser host's path, where the host fetches every file itself.

use earthsci_ast::{Sources, load_string, missing_refs, print_markdown, resolve_refs, to_json};
use serde_json::{Value, json};

const LIB: &str = include_str!("../../../tests/valid/template_import_lib.esm");
const CHAIN: &str = include_str!("../../../tests/valid/mount_chain_via_subsystem.esm");
const CHAIN_INNER: &str = include_str!("../../../tests/valid/mount_chain_inner.esm");
const CHAIN_SOIL: &str = include_str!("../../../tests/valid/mount_rename_soil_column.esm");

/// A model importing the template library through `import_ref`.
fn importer(import_ref: &str) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": { "name": "in_memory_importer", "description": "Imports a template library." },
        "models": { "M": {
            "operator_imports": [ { "ref": import_ref } ],
            "variables": { "x": { "type": "unknown", "units": "1", "default": 1.0 },
                           "y": { "type": "unknown", "units": "1" } },
            "equations": [
                { "lhs": { "op": "D", "args": ["x"], "wrt": "t" }, "rhs": { "op": "-", "args": ["x"] } },
                { "lhs": "y", "rhs": { "op": "scale_by_n", "args": ["x"] } }
            ]
        } }
    })
}

/// The importer's resolved document: it reloads with no sources, the import is
/// gone, and the library's rules it uses are carried in its own `operators`
/// block (with the library's default `N = 8` folded in).
fn assert_resolved(file: &earthsci_ast::EsmFile) {
    let text = to_json(file).unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    let m = &doc["models"]["M"];
    assert!(m.get("operator_imports").is_none(), "{text}");
    assert_eq!(m["operators"]["n_cells"]["body"], json!(8), "{text}");
    assert_eq!(
        m["equations"][1]["rhs"]["name"],
        json!("scale_by_n"),
        "{text}"
    );
    load_string(&text).expect("a resolved document loads with no file access");
}

#[test]
fn a_variable_ref_is_reported_missing_then_resolves() {
    let doc = importer("${LIB}/template_import_lib.esm").to_string();
    let mut sources = Sources::new();
    sources.insert_var("LIB", "/libs/esd");
    assert_eq!(
        missing_refs(&doc, "/models/m.esm", &sources),
        vec!["/libs/esd/template_import_lib.esm"]
    );
    assert!(resolve_refs(&doc, "/models/m.esm", &sources, &Default::default()).is_err());

    sources.insert_file("/libs/esd/template_import_lib.esm", LIB);
    assert!(missing_refs(&doc, "/models/m.esm", &sources).is_empty());
    assert_resolved(&resolve_refs(&doc, "/models/m.esm", &sources, &Default::default()).unwrap());
}

#[test]
fn a_relative_ref_resolves_against_the_documents_directory() {
    let doc = importer("../lib/./template_import_lib.esm").to_string();
    let mut sources = Sources::new();
    // A relative document path is rooted at `/`.
    assert_eq!(
        missing_refs(&doc, "models/m.esm", &sources),
        vec!["/lib/template_import_lib.esm"]
    );
    sources.insert_file("lib/template_import_lib.esm", LIB);
    assert!(missing_refs(&doc, "/models/m.esm", &sources).is_empty());
    assert_resolved(&resolve_refs(&doc, "/models/m.esm", &sources, &Default::default()).unwrap());
}

#[test]
fn urls_are_paths_too() {
    let doc = importer("../lib/template_import_lib.esm").to_string();
    let mut sources = Sources::new();
    let at = "https://example.org/repo/models/m.esm";
    assert_eq!(
        missing_refs(&doc, at, &sources),
        vec!["https://example.org/repo/lib/template_import_lib.esm"]
    );
    sources.insert_file("https://example.org/repo/lib/template_import_lib.esm", LIB);
    assert_resolved(&resolve_refs(&doc, at, &sources, &Default::default()).unwrap());
}

/// The document and the file it imports may each be Markdown (or Typst): the
/// extension picks the reader, as for a load from disk.
#[test]
fn source_documents_are_read_by_extension() {
    let lib: Value = serde_json::from_str(LIB).unwrap();
    let lib_md = print_markdown(lib.as_object().unwrap());
    let doc = importer("lib.md");
    let doc_md = print_markdown(doc.as_object().unwrap());
    let mut sources = Sources::new();
    assert_eq!(
        missing_refs(&doc_md, "/m/doc.md", &sources),
        vec!["/m/lib.md"]
    );
    sources.insert_file("/m/lib.md", lib_md);
    assert!(missing_refs(&doc_md, "/m/doc.md", &sources).is_empty());
    assert_resolved(&resolve_refs(&doc_md, "/m/doc.md", &sources, &Default::default()).unwrap());
}

/// A mount chain three files deep: each round names the next file, and the
/// host's loop ends with a document that loads alone.
#[test]
fn the_host_loop_follows_refs_transitively() {
    let fetchable = [
        ("/valid/mount_chain_inner.esm", CHAIN_INNER),
        ("/valid/mount_rename_soil_column.esm", CHAIN_SOIL),
    ];
    let mut sources = Sources::new();
    let mut rounds = Vec::new();
    loop {
        let missing = missing_refs(CHAIN, "/valid/mount_chain_via_subsystem.esm", &sources);
        if missing.is_empty() {
            break;
        }
        for path in &missing {
            let (_, text) = fetchable
                .iter()
                .find(|(p, _)| p == path)
                .expect("a known file");
            sources.insert_file(path, *text);
        }
        rounds.push(missing);
        assert!(rounds.len() < 5, "the loop converges: {rounds:?}");
    }
    assert_eq!(
        rounds,
        vec![
            vec!["/valid/mount_chain_inner.esm".to_string()],
            vec!["/valid/mount_rename_soil_column.esm".to_string()],
        ]
    );
    let file = resolve_refs(
        CHAIN,
        "/valid/mount_chain_via_subsystem.esm",
        &sources,
        &Default::default(),
    )
    .unwrap();
    let native = earthsci_ast::load_path(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/valid/mount_chain_via_subsystem.esm"),
    )
    .unwrap();
    assert_eq!(
        to_json(&file).unwrap(),
        to_json(&native).unwrap(),
        "the in-memory load is the load from disk"
    );
}

#[test]
fn a_document_that_does_not_read_names_nothing_missing() {
    assert!(missing_refs("{ not json", "/a.esm", &Sources::new()).is_empty());
    assert!(resolve_refs("{ not json", "/a.esm", &Sources::new(), &Default::default()).is_err());
}

/// An array state's trajectory gathered into one row-major block.
#[test]
fn an_array_state_reads_as_a_field() {
    let text = include_str!("../../../tests/fixtures/faq/15_discretized_1d_heat.esm");
    let file = load_string(text).unwrap();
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
    let mut opts = earthsci_ast::SolveOptions::default();
    opts.sample_evenly(0.0, 0.1, 5);
    let sol = earthsci_ast::solve(&prob, &opts).unwrap();
    let field = sol.field("u").expect("u is an array state");
    let n: usize = field.shape.iter().product();
    assert_eq!(field.lower, vec![1; field.shape.len()]);
    assert_eq!(field.data.len(), sol.time.len() * n);
    for i in 0..n {
        let row = sol.get(&format!("u[{}]", i + 1)).unwrap();
        for (k, v) in row.iter().enumerate() {
            assert_eq!(field.data[k * n + i], *v);
        }
    }
    assert!(sol.field("nope").is_none());
}

/// A 2-D field is row-major over its declared axes, the last fastest.
#[test]
fn a_two_dimensional_field_is_row_major() {
    let sol = earthsci_ast::Solution {
        time: vec![0.0, 1.0],
        state: vec![
            vec![11.0, 110.0],
            vec![12.0, 120.0],
            vec![21.0, 210.0],
            vec![22.0, 220.0],
            vec![5.0, 6.0],
        ],
        state_variable_names: ["M.u[1,1]", "M.u[1,2]", "M.u[2,1]", "M.u[2,2]", "M.k"]
            .map(String::from)
            .to_vec(),
        retcode: earthsci_ast::ReturnCode::Success,
        metadata: Default::default(),
    };
    // Rows in a scrambled order gather to the same block.
    let mut scrambled = sol.clone();
    scrambled.state.swap(0, 3);
    scrambled.state_variable_names.swap(0, 3);
    for s in [&sol, &scrambled] {
        let f = s.field("u").unwrap();
        assert_eq!(f.name, "M.u");
        assert_eq!(f.shape, vec![2, 2]);
        assert_eq!(
            f.data,
            vec![11.0, 12.0, 21.0, 22.0, 110.0, 120.0, 210.0, 220.0]
        );
    }
    assert!(sol.field("k").is_none(), "a scalar is not a field");
}

/// An array OBSERVED the solve was asked to record reads as a field too, in
/// the same layout as a state. The fixture's `flux[i,j] = k * c[i,j] * (i +
/// 10*j)` weights every cell differently and asymmetrically, so a transposed
/// or column-major block fails.
#[test]
fn a_requested_array_observed_reads_as_a_field() {
    let prob = earthsci_ast::esm_problem(
        earthsci_ast::ProblemInput::Path(std::path::Path::new(
            "tests/fixtures/output/array_observed_grid.esm",
        )),
        (0.0, 10.0),
        earthsci_ast::ProblemOptions {
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .unwrap();
    let mut opts = earthsci_ast::SolveOptions {
        output_observed: vec!["flux".to_string()],
        ..Default::default()
    };
    opts.sample_evenly(0.0, 10.0, 4);
    let sol = earthsci_ast::solve(&prob, &opts).unwrap();
    let flux = sol.field("flux").expect("a requested observed is a field");
    let c = sol.field("c").expect("c is an array state");
    assert_eq!(flux.shape, vec![3, 2]);
    assert_eq!(flux.shape, c.shape);
    for k in 0..sol.time.len() {
        for i in 0..3 {
            for j in 0..2 {
                let at = k * 6 + i * 2 + j;
                let want = 0.001 * c.data[at] * ((i + 1) + 10 * (j + 1)) as f64;
                assert!((flux.data[at] - want).abs() <= 1e-12 * want.abs().max(1.0));
            }
        }
    }

    let unrequested = earthsci_ast::solve(&prob, &earthsci_ast::SolveOptions::default()).unwrap();
    assert!(unrequested.field("flux").is_none());
}

/// A ref whose `${VAR}` is unset names no file the host could fetch, so it is
/// never reported missing (the host would fetch it, fail and loop); the load
/// reports it.
#[test]
fn an_unset_variable_ref_is_never_reported_missing() {
    let doc = importer("${ROOT}/grids/a.esm").to_string();
    let sources = Sources::new();
    let missing = missing_refs(&doc, "/esd/problems/p.esm", &sources);
    assert!(
        missing.iter().all(|p| !p.contains("${")),
        "an unexpanded path is not fetchable: {missing:?}"
    );
    assert!(missing.is_empty(), "{missing:?}");
    let err = resolve_refs(&doc, "/esd/problems/p.esm", &sources, &Default::default())
        .expect_err("the unset variable is the load's error");
    assert!(err.to_string().contains("ROOT"), "{err}");
}

/// `resolve_refs` after the `missing_refs` round that found nothing missing
/// reuses that round's load only for the very same inputs: a different
/// document, a changed file or a metaparameter binding is loaded afresh.
#[test]
fn resolve_refs_reuses_the_last_round_only_for_the_same_inputs() {
    let doc = importer("/lib/template_import_lib.esm").to_string();
    let mut sources = Sources::new();
    sources.insert_file("/lib/template_import_lib.esm", LIB);
    assert!(missing_refs(&doc, "/m/m.esm", &sources).is_empty());
    let reused = resolve_refs(&doc, "/m/m.esm", &sources, &Default::default()).unwrap();
    let fresh = resolve_refs(&doc, "/m/m.esm", &sources, &Default::default()).unwrap();
    assert_eq!(to_json(&reused).unwrap(), to_json(&fresh).unwrap());

    // Another document at the same path after the round: not the kept load.
    assert!(missing_refs(&doc, "/m/m.esm", &sources).is_empty());
    let mut other = importer("/lib/template_import_lib.esm");
    other["metadata"]["name"] = json!("edited");
    let edited = resolve_refs(
        &other.to_string(),
        "/m/m.esm",
        &sources,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(edited.metadata.name.as_deref(), Some("edited"));

    // A file changed after the round: the change is read.
    assert!(missing_refs(&doc, "/m/m.esm", &sources).is_empty());
    let mut changed = Sources::new();
    changed.insert_file("/lib/template_import_lib.esm", "{ not json");
    assert!(resolve_refs(&doc, "/m/m.esm", &changed, &Default::default()).is_err());
}

/// A name an `operator_compose` match folded into a survivor reads the
/// survivor's field, as `Solution::get` reads its row.
#[test]
fn a_renamed_array_state_reads_as_its_survivors_field() {
    let mut metadata = earthsci_ast::SolutionMetadata::default();
    metadata
        .merged_variable_renames
        .insert("B.u".to_string(), "A.u".to_string());
    let sol = earthsci_ast::Solution {
        time: vec![0.0],
        state: vec![vec![1.0], vec![2.0]],
        state_variable_names: ["A.u[1]", "A.u[2]"].map(String::from).to_vec(),
        retcode: earthsci_ast::ReturnCode::Success,
        metadata,
    };
    let f = sol.field("B.u").expect("B.u moved into A.u");
    assert_eq!(f.name, "A.u");
    assert_eq!(f.data, vec![1.0, 2.0]);
    assert!(sol.field("C.u").is_none());
}
