# Static array semantics

These state-free fixtures cover the shaped-parameter and elementwise-observed
gather rules from the legacy trajectory tiers. The gather, prefix-scan, nested
reduction, and ragged cases reuse the authored `native_model_shapes` documents
and their reference outputs. The const-subscript mapping case spells clamping
and wrapping with ordinary ESM expressions. The evaluator's optional
`const_array_boundaries` input has no document spelling.

The shared runner grades against each document's assertions and the committed
reference output. The manifest requires Julia, Python, and Rust to run every
document under both the `interpreter` and `native` compilers, so each binding
is graded in both inline-test conformance stages. The reference is the Lean
model, and the formal workflow checks that it still gives every golden.

The seven entries that point at `native_model_shapes` documents are graded for
Julia and Rust in that tier as well. They are listed here because
`native_model_shapes` requires neither Python nor Lean, and this tier is how
those two participants reach them.

`static_empty_output_axis` has output axes over the empty range `[5, 1]`: an
array of no elements, whose sum is 0 (esm-spec §4.3.1).

`captured_argument` applies operators to arguments that read a symbol the
operator's body binds. The application is the body with the argument written in
(esm-spec §9.6.3 constraint 5), so the symbol is the body's there and not the
caller's. `captured_argument_legal_arguments`, a document of
`expression_templates/captured_argument/`, applies them to arguments that share a
name with a loop and stay legal. Lean resolves the inline subsystem parameter
`S.k` separately from the loop index `k` and the parent parameter `k`.
