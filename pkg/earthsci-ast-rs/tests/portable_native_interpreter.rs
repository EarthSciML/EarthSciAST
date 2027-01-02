//! The host run of the wasm suite's native-against-interpreter checks
//! (`tests/portable/mod.rs`): the same documents, the same comparisons, on the
//! machine `cargo test` runs on. Bit-identity is per target, so this and the
//! wasm32 run each compare native with their own interpreter.

#![cfg(all(not(target_arch = "wasm32"), feature = "solve"))]

use crate::portable;

#[test]
fn whole_columns_as_lanes() {
    portable::lanes::check_whole_columns();
    portable::lanes::check_lanes_of_many_columns();
    portable::lanes::check_lanes_with_own_scalars();
}

#[test]
fn referenced_array_projections() {
    portable::lanes::check_referenced_array_projections();
}

#[test]
fn cases_by_row() {
    portable::rows::check_cases_by_row();
}

#[test]
fn rows_nothing_reads() {
    portable::rows::check_rows_nothing_reads();
}

#[test]
fn sums_over_a_table() {
    portable::rows::check_a_sum_over_a_table();
}

#[test]
fn lane_forms_beyond_a_column() {
    portable::lanes::check_forms_beyond_a_column();
}

macro_rules! scaling_family {
    ($(#[$m:meta])* $name:ident) => {
        #[test]
        $(#[$m])*
        fn $name() {
            let family = stringify!($name);
            let mut seen = 0;
            for (f, n, text) in portable::SCALING_FIXTURES {
                if *f == family {
                    portable::check_scaling_fixture(f, *n, text);
                    seen += 1;
                }
            }
            assert!(seen > 0, "no committed fixture for {family}");
        }
    };
}

scaling_family!(stencil_1d);
scaling_family!(stencil_2d);
scaling_family!(stencil_3d);
scaling_family!(stencil_4d);
scaling_family!(transport_3d);
scaling_family!(chemistry_grid);
scaling_family!(prefix_scan);
scaling_family!(source_receptor);
scaling_family!(regrid);
scaling_family!(unstructured_gather);
scaling_family!(scalar_chemistry);
scaling_family!(gather_index);
scaling_family!(column_search);
scaling_family!(column_sum);
scaling_family!(join_keyed);
scaling_family!(makearray_scan);
scaling_family!(suffix_scan);
scaling_family!(ragged_contraction);
scaling_family!(makearray_nested_sum);
scaling_family!(band_transpose);

#[test]
fn geometry_documents() {
    for (id, text) in portable::GEOMETRY_DOCS {
        portable::check_geometry_doc(id, text);
    }
}

#[test]
fn inline_test_tier_documents() {
    for (id, model, text) in portable::INLINE_TIER_DOCS {
        portable::check_inline_tier_doc(id, model, text);
    }
}

#[test]
fn tuple_list_contractions_and_element_types() {
    for (id, text) in portable::TUPLE_LIST_AND_PRECISION_DOCS {
        portable::check_native_rhs_doc(id, text);
    }
}

#[test]
fn guarded_table_reads() {
    portable::check_guarded_table_reads();
}
