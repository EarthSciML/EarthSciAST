//! Cross-language conformance: build-time value invention over a derived index
//! set (`tests/conformance/value_invention_materialize/`, issue #266).
//!
//! The Julia and Python runners gate the same manifest. A `value` case pins the
//! member count a contraction over the derived axis reads; a `refused` case pins
//! the code a producer that cannot run is refused under, with no actual — in
//! particular not the 0 an empty range contracts to.

#![cfg(not(target_arch = "wasm32"))]

use crate::common::tier;

#[test]
fn manifest_requires_rust_and_both_halves() {
    tier::assert_outcome_manifest("value_invention_materialize");
}

#[test]
fn value_invention_materialize_outcomes_match_the_manifest() {
    tier::check_outcome_manifest("value_invention_materialize");
}
