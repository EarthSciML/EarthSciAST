# ESM Format Test Coverage Matrix

This document maps ESM format specifications to test fixtures to ensure complete validation coverage.

## ESM Format Specification Coverage

| Section | Specification | Test Fixture Status | Location |
|---------|---------------|-------------------|----------|
| 1. Overview | Format version, MIME type | ✅ Created | `valid/minimal_chemistry.esm` |
| 2. Top-Level Structure | All 8 required fields | ✅ Created | `valid/minimal_chemistry.esm` |
| 2.2 Solver Hints | `stiffness`, `abstol`, `reltol`, `splitting`, `external` (§2.2.6, esm 1.3.0), `time_span` (§2.2.7, esm 1.3.0); all three version gates; `${` refusal; `external` resolution, mount rule, advisory gate and flatten invariance; `time_span` conversion, time origin, interval check and mount rule | ✅ Created | `valid/solver_block.esm`, `valid/solver_external.esm`, `valid/solver_external_only.esm`, `valid/solver_time_span.esm`, `valid/solver_time_span_only.esm`, `invalid/solver_*.esm` (12), `conformance/solver_external/` (CONFORMANCE_SPEC §5.47), `conformance/solver_time_span/` (§5.49), `simulation/solver_external_advisory.esm` |
| 3. Metadata | Authors, license, created, etc. | ❌ Missing | **GAP**: Need `metadata_complete.esm` |
| 4. Expression AST | All operators, numbers, strings | ✅ Created | `conformance/document_format/operators.json` (every operator, printed and read back in Markdown and Typst) |
| 4.2 Built-in Operators | All 30+ operators | ✅ Created | `conformance/document_format/operators.json` |
| 4.3 Scoped References | Hierarchical dot notation | ✅ Created | `scoping/hierarchical_scoped_references.esm` |
| 5. Events | Continuous and discrete | ✅ Created | `events/continuous_events.esm`, `events/discrete_events.esm` |
| 5.2 Continuous Events | Root-finding, affect_neg | ✅ Created | `events/continuous_events.esm` (bouncing_ball) |
| 5.3 Discrete Events | All trigger types | ✅ Created | `events/discrete_events.esm` (periodic/preset) |
| 5.6 Cross-System Events | Multi-system events | ✅ Created | `events/cross_system_events.esm` |
| 6. Models (ODE Systems) | Variables, equations, events | ✅ Created | `valid/minimal_chemistry.esm` |
| 7. Reaction Systems | Species, reactions, mass action | ✅ Created | `valid/minimal_chemistry.esm` |
| 8. Data Loaders | By reference, provides vars | ✅ Created | `valid/minimal_chemistry.esm` |
| 9. Operators | By reference, needed_vars | ❌ Missing | **GAP**: Need operator fixtures |
| 10. Coupling | All 6 coupling types | ✅ Created | `coupling/` (couple, operator_apply, callback) |
| 11. Domain | Temporal, spatial, BCs, ICs | ❌ Partial | Basic spatial in minimal_chemistry.esm |
| 11.3.2 Integration precision | Binary32 state, RHS and clock semantics, solver metadata, and precision refusals | ✅ Created | `conformance/precision_integration/` (CONFORMANCE_SPEC §5.18.5) |
| 12. Solver | All 3 solver strategies | ❌ Partial | Only strang_threads in minimal_chemistry.esm |
| 13. Complete Example | MinimalChemAdvection | ✅ Created | `valid/minimal_chemistry.esm` |

**Coverage: 11/15 Complete, 4/15 Partial, 0/15 Missing**

## Libraries Specification Coverage

### Capability Tiers

| Tier | Capability | TypeScript | Python | Rust | Julia | Go | Test Coverage |
|------|------------|------------|--------|------|-------|----|----- ---|
| **Core** | Parse/serialize | Required | Required | Required | Required | Required | ✅ Round-trip tests |
| **Core** | Schema validation | Required | Required | Required | Required | Required | ✅ Invalid file tests |
| **Core** | Markdown / Typst print and parse | Required | Required | Required | Required | Required | ✅ `conformance/document_format/` |
| **Core** | Substitute | Required | Required | Required | Required | Required | ✅ Substitution tests |
| **Analysis** | Unit checking | Required | Required | Required | Required | Optional | ❌ Missing unit test fixtures |
| **Analysis** | Derive ODEs | Required | Required | Required | Required | Optional | ✅ Created `expected_trajectories/ode_derivation_examples.json` |
| **Analysis** | Stoich matrix | Required | Required | Required | Required | Optional | ✅ Created (included in ODE examples) |
| **Analysis** | System graphs | Required | Required | Required | Required | Required | ✅ Partial (1 case) |
| **Analysis** | Expression graphs | Required | Required | Required | Required | Required | ✅ `conformance/graph/cases.json` (generated; driven by all five bindings) |
| **Simulation** | ODE solving | — | Required | — | Required | — | ❌ Missing simulation fixtures |
| **Simulation** | Event handling | — | Required | — | Required | — | ❌ Missing |
| **Simulation** | Range-restricted rhs: operator selection, tiles, lanes (API_SPEC §5.8, CONFORMANCE_SPEC §5.50) | — | Required (`jax`) | Required (native) | Required (native) | — | ✅ `conformance/range_restricted_rhs/` (manifest-driven; against each binding's whole-domain `select`, bitwise under `native`) |
| **Simulation** | Public thread-safe rhs: program, workspace, epoch-stamped forcing set, parameter vector, run-time array parameters (API_SPEC §5.8, CONFORMANCE_SPEC §5.51) | — | Required (`jax`) | Required (native) | Required (native) | — | ✅ `conformance/public_rhs_program/` (manifest-driven; against each binding's existing evaluation, bitwise under `native`, and bitwise against its own serial results) |
| **Full** | MTK conversion | — | — | — | Required | — | ❌ Missing |
| **Full** | Coupled systems | — | — | — | Required | — | ❌ Missing |

### Validation Error Code Coverage

Based on libraries spec Section 3.4:

| Error Code | Test Fixture | Status |
|------------|-------------|--------|
| `equation_count_mismatch` | `invalid/equation_count_mismatch.esm` | ✅ Created |
| `undefined_variable` | `invalid/unknown_variable_ref.esm` | ✅ Created |
| `undefined_species` | `invalid/undefined_species.esm` | ✅ Created |
| `undefined_parameter` | `invalid/undefined_parameter.esm` | ✅ Created |
| `undefined_system` | `invalid/unresolved_scoped_ref.esm` | ✅ Created |
| `undefined_operator` | N/A | ❌ Missing |
| `unresolved_scoped_ref` | `invalid/unresolved_scoped_ref.esm` | ✅ Created |
| `invalid_discrete_param` | N/A | ❌ Missing |
| `null_reaction` | `invalid/null_reaction.esm` | ✅ Created |
| `equation_count_mismatch` (unknown with no defining equation) | `invalid/unknown_without_equation.esm` | ✅ Created |
| `event_var_undeclared` | `invalid/event_var_undeclared.esm` | ✅ Created |

**Error Code Coverage: 7/11 Created, 4/11 Missing**

## Critical Gaps Analysis

### High Priority Missing (Blocks Phase 1)

1. **Operator Coverage** (Section 4.2): Missing test fixtures for:
   - `div`, `laplacian` (spatial operators)
   - `and`, `or`, `not` (logical operators)
   - `atan2`, `min`, `max`, `floor`, `ceil` (functions)

2. **Coupling Types** (Section 10): Only 2/6 coupling types tested:
   - ❌ `couple` with connector equations
   - ❌ `operator_apply`
   - ❌ `callback`
   - ❌ `event` (cross-system)

3. **Event System** (Section 5): No event test fixtures created
   - ❌ Continuous events with affect_neg
   - ❌ Discrete events (periodic, preset_times)
   - ❌ Event ordering and synchronization

4. **Scoped References** (Section 4.3): No hierarchical resolution tests
   - ❌ Multi-level nesting (A.B.C.variable)
   - ❌ Subsystem variable resolution
   - ❌ Scoped reference error cases

### Medium Priority Missing (Blocks Phase 2)

1. **Graph Generation**: Only 1 system graph test case
   - ❌ Expression graphs (variable-level dependencies)
   - ❌ Complex coupling scenarios
   - ❌ DOT/Mermaid export format validation

2. **Mathematical Correctness**: No verification fixtures
   - ❌ Mass conservation in reactions
   - ❌ ODE derivation correctness
   - ❌ Stoichiometric matrix rank analysis

3. **Unit & Dimensional Analysis**: No unit test fixtures
   - ❌ Unit propagation through expressions
   - ❌ Conversion factor validation
   - ❌ Dimensional inconsistency detection

### Low Priority Missing (Phase 3+)

1. **Performance & Scalability**: No stress test fixtures
   - ❌ Large reaction networks (100+ species)
   - ❌ Deep coupling chains
   - ❌ Memory and parse time benchmarks

2. **Security & Robustness**: No malicious input fixtures
   - ❌ JSON bombing attacks
   - ❌ Circular reference detection
   - ❌ Malformed input handling

## Recommendations

### Immediate Actions (Fix Phase 1 Blockers)

1. **Create Coupling Test Suite**
   ```
   tests/coupling/couple_examples.esm        # Connector equations
   tests/coupling/operator_apply_examples.esm  # Runtime operators
   tests/coupling/callback_examples.esm        # Simulation callbacks
   ```

2. **Create Event Test Suite**
   ```
   tests/events/continuous_events.esm  # Root-finding, affect_neg
   tests/events/discrete_events.esm    # All trigger types
   tests/events/cross_system_events.esm # Multi-system events
   ```

3. **Create Scoped Reference Test Suite**
   ```
   tests/scoping/nested_subsystems.esm     # A.B.C.variable resolution
   tests/scoping/scoped_coupling.esm       # Cross-system references
   tests/invalid/scoped_ref_errors.esm     # Invalid reference patterns
   ```

### Declared and unspecified precision

| Fixture | Coverage |
| --- | --- |
| `conformance/mount_element_type/root_unspecified.esm`, `root_legacy.esm` | All bindings preserve a mounted binary64 declaration and inherited omission through load and emit, and read an undeclared root as unspecified from esm 2.4.0 and as `"Float64"` below it. |
| `conformance/mount_element_type/reaction_f64_unspecified.esm`, `reaction_f64_legacy.esm` | All bindings refuse a `"Float64"` reaction-system leaf under an unspecified root with a message naming the fix, and load it under an esm 2.3.0 root. |
| `conformance/precision_source/key_comparison.esm` | All bindings report `key_precision_unspecified` on the validation result's non-unit `warnings`. |
| `conformance/operator_param_unread/unread_param.esm` | All bindings report `operator_param_unread` on the validation result's non-unit `warnings` for each definition parameter the body never names, and only those. |
| `conformance/precision_source/rounding.esm` | Rust checks exact per-operation rounding, flat precision slots, typed state buffers, and declared, legacy, mixed and key variants on the official RHS paths. Python asserts the derivative per working precision under `jax`, and the refusal of a binary32 key that is not exact. |

### Progress Tracking

**Current Status**: 13/39 test fixture categories completed (33%)

**Phase 1 Requirements**: Core + Analysis tiers = 22 fixture categories needed
**Currently Available**: 13 categories
**Still Needed**: 9 categories for Phase 1 completion

**Critical Path**:
1. Complete operator test suite (1 week)
2. Complete coupling test suite (1 week)
3. Complete event test suite (1 week)
4. Complete scoped reference test suite (3 days)

**Estimated Time to Phase 1 Test Coverage**: 3.5 weeks