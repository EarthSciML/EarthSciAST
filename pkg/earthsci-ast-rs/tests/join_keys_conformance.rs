//! Cross-language conformance: `join.on` key columns
//! (`tests/conformance/join_keys/`, CONFORMANCE_SPEC §5.5.8).
//!
//! The Julia and Python runners gate the same manifest. A declared data key
//! column holding a value that is not a finite integer is refused at build with
//! `float_join_key`; a computed key column is compared by exact binary64
//! equality whatever its values.

#![cfg(not(target_arch = "wasm32"))]

use crate::common::tier;

#[test]
fn manifest_requires_rust_and_both_halves() {
    tier::assert_outcome_manifest("join_keys");
}

#[test]
fn join_keys_outcomes_match_the_manifest() {
    tier::check_outcome_manifest("join_keys");
}
