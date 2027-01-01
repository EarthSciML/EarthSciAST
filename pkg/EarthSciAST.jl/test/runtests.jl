# The package's test suite (`Pkg.test()`), as named groups of files.
#
# Each file runs in a module of its own, so a helper one file defines cannot
# shadow another's, and a file that runs here also runs standalone
# (`julia --project -e 'include("test/<file>")'`, which `test_file_prelude_test.jl`
# checks). The ModelingToolkit and Reactant tests are separate suites
# with their own environments: test/mtk/runtests.jl and test/reactant/runtests.jl.
#
# Two environment variables choose what runs, and a file runs if both admit it:
#
#   * `ESM_TEST_GROUPS=build,simulate` names the groups; unset, every group.
#   * `ESM_TEST_SCOPE=fixtures` keeps the `:contract` group and the files
#     classified `:fixture`; unset or `all`, every file.
#
# Every file outside `:contract` is classified by where its expected results
# come from:
#
#   * `:fixture`: a shared fixture under the repository's tests/ directory (a
#     manifest, a golden, a cases or expected-errors file, or the inline tests
#     of a shared document);
#   * `:private`: values written in the Julia test, or another evaluation by this
#     binding. A shared document used only as an input does not change that.
#
# A file that does both is `:fixture` when it is where this suite holds a shared
# corpus to its recorded results, and `:private` when that corpus has a file of
# its own.
#
# `ESM_TEST_WORKERS=N` spreads the files over N worker processes; unset or 1, they
# all run in this one. N workers need N times the memory, and compile the code
# their files share N times.
#
# `test_times.jl` describes the timing report and the ceiling per file,
# `threaded_checks.jl` how checks that need several threads run, and
# `worker_pool.jl` the workers.
using Test

include("worker_pool.jl")   # and test_times.jl and threaded_checks.jl with it

const GROUPS = [
    # invalidations_test.jl is not here: it measures the package with its
    # precompile workload on, so CI's `julia-checks` job runs it in an environment
    # of its own, test/invalidations/Project.toml.
    :contract => [
        "api_surface_test.jl",
        "error_hierarchy_test.jl",
        "test_file_prelude_test.jl",
        "worker_pool_test.jl",
        "environments_test.jl",
        "compiler_census_test.jl",
    ],
    :document => [
        "types_test.jl" => :private,
        "solver_block_test.jl" => :private,
        "classification_test.jl" => :fixture,
        "parse_test.jl" => :private,
        "migration_test.jl" => :private,
        "version_constants_test.jl" => :private,
        "validate_test.jl" => :private,
        "operator_param_unread_conformance_test.jl" => :fixture,
        "schema_match_parity_test.jl" => :private,
        "structural_validation_test.jl" => :private,
        "recurrence_validation_test.jl" => :fixture,
        "recurrence_sweep_test.jl" => :fixture,
        "observed_cycle_validation_test.jl" => :private,
        "variable_bounds_test.jl" => :fixture,
        "expression_test.jl" => :fixture,
        "expression_sites_test.jl" => :private,
        "show_test.jl" => :private,
        "reactions_test.jl" => :private,
        "reaction_species_order_test.jl" => :fixture,
        "reaction_lowering_form_test.jl" => :fixture,
        "units_test.jl" => :private,
        "unit_exact_scale_test.jl" => :private,
        "transcendental_scale_test.jl" => :private,
        "const_units_test.jl" => :private,
        "dimensionless_literal_conformance_test.jl" => :fixture,
        "graph_test.jl" => :private,
        "graph_conformance_test.jl" => :fixture,
        "round_trip_regression_test.jl" => :private,
        "corpus_fidelity_test.jl" => :fixture,
        "conformance_round_trip_test.jl" => :fixture,
        "conformance_pushdown_test.jl" => :fixture,
        "conformance_power_lowering_test.jl" => :fixture,
        "conformance_simplification_test.jl" => :fixture,
        "run_esm_tests_test.jl" => :private,
        "wrt_default_omitted_test.jl" => :fixture,
        "units_fixture_consumption_test.jl" => :fixture,
        "array_ops_test.jl" => :private,
    ],
    :flatten => [
        "reference_resolution_test.jl" => :private,
        "codegen_test.jl" => :private,
        "flatten_test.jl" => :private,
        "flatten_conformance_test.jl" => :fixture,
        "flatten_wire_conformance_test.jl" => :fixture,
        "template_time_derivative_test.jl" => :private,
        "term_provenance_test.jl" => :private,
        "operator_compose_merge_conformance_test.jl" => :fixture,
        "placeholder_axes_conformance_test.jl" => :fixture,
        "placeholder_instances_conformance_test.jl" => :fixture,
        "merged_rename_reach_conformance_test.jl" => :fixture,
        "unsupported_construct_conformance_test.jl" => :fixture,
        "doubly_defined_state_conformance_test.jl" => :fixture,
        "data_source_unbound_conformance_test.jl" => :fixture,
        "records_per_sample_conformance_test.jl" => :fixture,
        "pointwise_lift_axis_names_test.jl" => :private,
        "pointwise_lift_through_references_test.jl" => :private,
        "coupling_imports_test.jl" => :fixture,
        "flattened_to_esm_test.jl" => :private,
        "shape_promotion_test.jl" => :private,
        "shape_promotion_consumer_refs_test.jl" => :private,
        "ifelse_mixed_arm_shape_test.jl" => :private,
        "subsystem_ref_test.jl" => :private,
        "mount_index_set_rename_test.jl" => :private,
        "mount_lift_over_test.jl" => :private,
        "mount_lift_over_references_test.jl" => :private,
        "toplevel_mount_edge_pipeline_test.jl" => :private,
        "native_subsystem_walk_test.jl" => :fixture,
        "resolve_subsystem_refs_wrapper_test.jl" => :private,
        "mount_remote_leaf_test.jl" => :private,
        "data_source_extent_scope_test.jl" => :private,
        "reaction_system_ref_test.jl" => :private,
        "editing_test.jl" => :private,
        "data_loader_fixtures_test.jl" => :private,
        "arrayed_vars_test.jl" => :private,
        "canonicalize_test.jl" => :fixture,
        "document_format_test.jl" => :fixture,
        "document_lean_refs_test.jl" => :private,
        "deprecated_ops_test.jl" => :private,
        "relational_test.jl" => :private,
    ],
    :simulate => [
        "simulate_run_test.jl" => :private,
        "esm_problem_test.jl" => :private,
        "loaded_ic_bc_simulation_test.jl" => :fixture,
        "subsystem_loader_conformance_test.jl" => :fixture,
        "build_once_spatial_field_conformance_test.jl" => :fixture,
        "wildfire_simulation_test.jl" => :private,
        "compiler_selection_test.jl" => :private,
        "optimization_passes_test.jl" => :private,
        "taken_branch_test.jl" => :private,
        "range_restricted_rhs_test.jl" => :private,
        "conformance_range_restricted_rhs_test.jl" => :fixture,
        "element_reads_test.jl" => :private,
        "cell_program_test.jl" => :private,
        "public_rhs_program_test.jl" => :private,
        "rhs_workspace_threads_test.jl" => :private,
        "program_build_test.jl" => :private,
        "conformance_public_rhs_program_test.jl" => :fixture,
        "strip_and_expose_conformance_test.jl" => :fixture,
        "conformance_provider_forcing_test.jl" => :fixture,
        "conformance_ic_at_start_test.jl" => :fixture,
        "conformance_ic_system_test.jl" => :fixture,
        "percell_route_refusal_test.jl" => :private,
        "percell_license_test.jl" => :private,
        "observed_program_test.jl" => :private,
    ],
    :build => [
        "tree_walk_test.jl" => :private,
        "state_layout_test.jl" => :private,
        "compiled_lane_eval_test.jl" => :private,
        "dag_walk_memo_test.jl" => :private,
        "flatten_template_chain_test.jl" => :private,
        "intern_oracle_test.jl" => :private,
        "xeq_variant_oracle_test.jl" => :private,
        "expand_memo_oracle_test.jl" => :private,
        "template_instantiation_cache_test.jl" => :private,
        "tree_walk_faq_test.jl" => :fixture,
        "faq_position_test.jl" => :private,
        "broadcast_alignment_test.jl" => :private,
        "elementwise_operand_axes_test.jl" => :private,
        "faq_body_producer_test.jl" => :private,
        "tree_walk_inline_const_index_test.jl" => :private,
        "reference_const_array_index_test.jl" => :private,
        "column_derived_forms_test.jl" => :private,
        "runtime_gather_rounding_test.jl" => :fixture,
        "tree_walk_elementwise_obs_gather_test.jl" => :private,
        "computed_array_gather_test.jl" => :private,
        "tree_walk_indexed_observed_lhs_test.jl" => :private,
        "tree_walk_vectorized_test.jl" => :private,
        "access_kernel_foundation_test.jl" => :private,
        "stencil_affine_lowering_test.jl" => :private,
        "stencil_affine_diff_test.jl" => :private,
        "stencil_affine_ad_test.jl" => :private,
        "dual_primal_decisions_test.jl" => :private,
        "stencil_affine_pgather_test.jl" => :private,
        "stencil_affine_pgather_tbl_test.jl" => :private,
        "stencil_affine_contract_test.jl" => :private,
        "stencil_affine_const_fold_test.jl" => :private,
        "stencil_subtree_tbl_test.jl" => :private,
        "scan_prefix_test.jl" => :private,
        "equality_scatter_test.jl" => :private,
        "conformance_faq_equality_scatter_test.jl" => :fixture,
        "makearray_scan_region_test.jl" => :private,
        "hoist_region_split_test.jl" => :private,
        "stencil_affine_cse_test.jl" => :private,
        "stencil_affine_invariant_test.jl" => :private,
        "stencil_affine_cross_shape_test.jl" => :private,
        "grid_invariance_test.jl" => :private,
        "array_obs_materialize_test.jl" => :private,
        "const_table_not_geometry_test.jl" => :private,
        "arrayed_observed_whole_range_test.jl" => :private,
        "interpreter_fill_once_test.jl" => :private,
        "cadence_refresh_test.jl" => :private,
        "codegen_kernel_test.jl" => :private,
        "cg_foreign_scratch_test.jl" => :private,
        "scalar_codegen_test.jl" => :private,
        "codegen_threaded_test.jl" => :private,
        "thread_dispatch_test.jl" => :private,
        "codegen_body_split_test.jl" => :private,
        "stencil_indexed_contraction_test.jl" => :private,
        "cross_eq_class_emission_test.jl" => :private,
        "scalar_ops_test.jl" => :private,
        "ieee_math_test.jl" => :private,
        "gamma_loggamma_test.jl" => :private,
        "erf_erfc_test.jl" => :private,
        "special_function_namespace_test.jl" => :private,
        "scalar_batch_test.jl" => :private,
        "oop_merge_test.jl" => :private,
        "live_loads_test.jl" => :private,
        "tree_walk_iip_generic_test.jl" => :private,
        "parameter_gradient_test.jl" => :private,
        "parameter_vector_abi_test.jl" => :private,
        "parameter_classes_test.jl" => :private,
        "concurrent_build_test.jl" => :private,
        "tree_walk_allocation_test.jl" => :private,
        "range_program_allocation_test.jl" => :private,
        "tree_walk_param_gather_test.jl" => :private,
        "data_refresh_test.jl" => :private,
        "data_refresh_e2e_test.jl" => :private,
        "refresh_conformance_test.jl" => :fixture,
        "data_output_test.jl" => :private,
        "provider_selection_test.jl" => :private,
        "esio_document_cadence_test.jl" => :private,
        "provider_sample_times_test.jl" => :private,
        "unit_conversion_test.jl" => :private,
        "loader_ingest_and_select_test.jl" => :private,
        "data_source_url_conformance_test.jl" => :fixture,
        "url_substitutions_conformance_test.jl" => :fixture,
        "solver_external_conformance_test.jl" => :fixture,
        "solver_time_span_conformance_test.jl" => :fixture,
        "loader_unit_conversion_conformance_test.jl" => :fixture,
        "data_source_reader_unresolved_conformance_test.jl" => :fixture,
        "forcing_from_sample_test.jl" => :private,
        "unit_registry_conformance_test.jl" => :fixture,
        "zarr_sink_e2e_test.jl" => :private,
        "streaming_coords_test.jl" => :private,
        "streaming_checkpoint_test.jl" => :private,
        "streaming_multigrid_test.jl" => :private,
        "streaming_flush_gap_test.jl" => :private,
        "output_derivation_conformance_test.jl" => :fixture,
        "discrete_materialize_test.jl" => :private,
        "discrete_materialize_conformance_test.jl" => :fixture,
        "tree_walk_cse_test.jl" => :private,
        "tree_walk_observed_slots_test.jl" => :private,
        "contraction_loop_test.jl" => :private,
        "contraction_tier_order_test.jl" => :private,
        "array_contraction_test.jl" => :private,
        "array_contraction_table_test.jl" => :private,
        "count_fold_test.jl" => :private,
        "closed_interp_native_test.jl" => :private,
        "template_nested_observed_test.jl" => :private,
        "relational_templates_test.jl" => :fixture,
        "closed_templates_native_test.jl" => :private,
        "template_scenarios_test.jl" => :fixture,
        "relational_rewrites_test.jl" => :fixture,
        "rank_count_setup_test.jl" => :private,
        "makearray_nested_reduction_test.jl" => :private,
        "makearray_output_idx_test.jl" => :private,
        "affine_reduce_test.jl" => :private,
        "native_probe_fixtures_test.jl" => :private,
        "native_lifted_makearray_test.jl" => :private,
        "tree_walk_tcadence_test.jl" => :private,
        "tree_walk_untiered_test.jl" => :private,
        "tree_walk_xcse_test.jl" => :private,
        "tree_walk_const_array_boundary_test.jl" => :private,
        "tree_walk_semiring_test.jl" => :private,
        "tree_walk_join_test.jl" => :private,
        "tree_walk_binning_alias_test.jl" => :private,
        "op_registry_test.jl" => :private,
        "tree_walk_op_table_test.jl" => :private,
        "unevaluable_operator_test.jl" => :fixture,
        "op_capability_audit_test.jl" => :private,
        "tree_walk_audit_fixes_test.jl" => :private,
        "independent_variable_build_test.jl" => :private,
        "build_entry_parity_test.jl" => :private,
    ],
    :analysis => [
        "reference_graph_test.jl" => :private,
        "cadence_test.jl" => :fixture,
        "value_invention_frontdoor_test.jl" => :private,
        "value_invention_materialize_conformance_test.jl" => :fixture,
        "join_keys_conformance_test.jl" => :fixture,
    ],
    :conformance => [
        "faq_conformance_test.jl" => :fixture,
        "removed_op_test.jl" => :private,
        "expression_ic_conformance_test.jl" => :private,
        "inverse_trig_conformance_test.jl" => :private,
        "geometry_templates_test.jl" => :fixture,
        "overlap_area_derivative_test.jl" => :private,
        "setup_map_compile_once_test.jl" => :private,
        "evaluate_cellwise_blas_accel_test.jl" => :private,
        "setup_fill_test.jl" => :private,
        "geom_sweep_specialize_test.jl" => :private,
        "geom_overlap_drive_test.jl" => :private,
        "overlap_gated_template_test.jl" => :private,
        "geom_on_drive_test.jl" => :private,
        "broad_phase_conformance_test.jl" => :private,
        "overlap_gate_conformance_test.jl" => :private,
        "overlap_gate_live_forcing_test.jl" => :private,
        "product_document_scaling_test.jl" => :private,
        "join_namespacing_test.jl" => :private,
        "join_on_equality_gate_test.jl" => :private,
        "join_on_self_join_test.jl" => :private,
        "vi_overlap_scaling_test.jl" => :private,
        "vi_on_drive_test.jl" => :private,
        "pushdown_edge_test.jl" => :private,
        "auto_pushdown_rewrite_test.jl" => :private,
        "pushdown_template_ref_test.jl" => :private,
        "phase5_clean_auto_test.jl" => :private,
        "prepare_pushdown_record_gate_test.jl" => :private,
        "prepare_pushdown_single_member_test.jl" => :private,
        "pushdown_cell_geometry_test.jl" => :private,
        "observed_materialization_test.jl" => :private,
        "gated_sibling_loaders_test.jl" => :private,
        "build_inspection_test.jl" => :private,
        "setup_select_dynamic_test.jl" => :private,
        "observed_field_static_test.jl" => :private,
        "inline_tests_test.jl" => :private,
        "inline_tests_adapter_test.jl" => :private,
        "pde_inline_scalar_slot_collision_test.jl" => :private,
        "pde_inline_dead_observed_test.jl" => :private,
        "mounted_component_tests_test.jl" => :fixture,
        "enum_lowering_test.jl" => :private,
        "mount_enums_test.jl" => :fixture,
        "mount_template_registry_test.jl" => :fixture,
        "mount_element_type_test.jl" => :fixture,
        "toplevel_reaction_system_ref_test.jl" => :fixture,
        "scoped_assertion_variable_test.jl" => :fixture,
        "conformance_inline_golden_test.jl" => :fixture,
        "conformance_pde_inline_dead_observed_test.jl" => :fixture,
        "conformance_pde_inline_ic_param_override_test.jl" => :fixture,
        "conformance_assertion_nonfinite_test.jl" => :private,
        "conformance_const_array_gather_bounds_test.jl" => :fixture,
        "assertion_tolerance_symmetry_test.jl" => :private,
        "conformance_assertion_tolerance_test.jl" => :fixture,
        "conformance_tolerance_resolution_test.jl" => :fixture,
        "conformance_scalar_ic_test.jl" => :fixture,
        "conformance_static_evaluation_assertions_test.jl" => :fixture,
        "conformance_shaped_parameter_const_arrays_test.jl" => :fixture,
        "conformance_missing_data_test.jl" => :fixture,
        "conformance_override_key_diagnostics_test.jl" => :fixture,
        "rhs_time_derivative_resolution_test.jl" => :fixture,
        "unlowered_operator_walk_test.jl" => :private,
        "template_array_args_test.jl" => :private,
    ],
    :templates => [
        "expression_templates_test.jl" => :fixture,
        "template_imports_test.jl" => :fixture,
        "stdlib_refs_test.jl" => :fixture,
        "source_documents_test.jl" => :fixture,
        "scope_injection_test.jl" => :fixture,
        "out_of_line_templates_test.jl" => :fixture,
        "one_operator_type_test.jl" => :fixture,
        "compile_once_templates_test.jl" => :private,
        "template_instance_functions_test.jl" => :private,
        "template_frames_test.jl" => :private,
        "template_calls_test.jl" => :private,
        "template_array_calls_test.jl" => :private,
        "template_views_test.jl" => :private,
        "template_refs_compile_cases_test.jl" => :private,
        "nested_reference_calls_test.jl" => :private,
        "expanded_model_seam_test.jl" => :private,
    ],
    :fixtures => [
        "fixture_sweeps_test.jl" => :fixture,
    ],
]

# `file => class` for an entry; the `:contract` group is a class of its own.
_classified(group::Symbol, file::String) = group === :contract ? file => :contract :
    error("$file (group :$group) is not classified :fixture or :private")
_classified(::Symbol, entry::Pair{String, Symbol}) = entry.second in (:fixture, :private) ? entry :
    error("$(entry.first) has the unknown class :$(entry.second)")

const _SELECTED = Symbol.(split(get(ENV, "ESM_TEST_GROUPS", ""), ','; keepempty = false))
issubset(_SELECTED, first.(GROUPS)) ||
    error("ESM_TEST_GROUPS names an unknown group; the groups are $(join(first.(GROUPS), ", "))")

const _SCOPE = get(ENV, "ESM_TEST_SCOPE", "all")
_SCOPE in ("", "all", "fixtures") || error("ESM_TEST_SCOPE is \"all\" or \"fixtures\", not \"$_SCOPE\"")

_selected(group::Symbol) = isempty(_SELECTED) || group in _SELECTED
_in_scope(class::Symbol) = _SCOPE != "fixtures" || class !== :private

const _WORKERS = let count = get(ENV, "ESM_TEST_WORKERS", "")
    isempty(count) ? 1 : something(tryparse(Int, count), 0)
end
_WORKERS >= 1 || error("ESM_TEST_WORKERS is a number of processes, not \"$(ENV["ESM_TEST_WORKERS"])\"")

const _JOBS = [
    (; group, file, class) for (group, entries) in GROUPS if _selected(group)
        for (file, class) in _classified.(group, entries) if _in_scope(class)
]
const _TIMES = TestTimes.start()

_WORKERS == 1 && import_test_target()   # a worker loads it for itself
try
    @testset verbose = true "EarthSciAST.jl Tests" begin
        # With workers, every file has run once this returns, and the loop below
        # collects the results in the order of the table: the summary's times
        # are right for the files and mean nothing for the groups.
        pool = _WORKERS == 1 ? nothing : run_in_workers(_JOBS, _WORKERS, _TIMES)
        deferred = String[]
        for group in unique(job.group for job in _JOBS)
            @testset verbose = true "$group" begin
                for job in _JOBS
                    job.group === group || continue
                    if pool === nothing
                        TestTimes.timed!(() -> run_file(job.file, deferred), _TIMES, job...)
                    else
                        report_file(pool, job.file)
                    end
                end
            end
        end
        if pool !== nothing
            report_rest(pool)
        elseif !isempty(deferred)
            TestTimes.timed!(_TIMES, :threaded, "threaded_checks.jl", :private) do
                @testset "$(threaded_title(deferred))" begin
                    run_threaded_child(deferred)
                end
            end
        end
    end
finally
    TestTimes.report(_TIMES; full = isempty(_SELECTED) && _SCOPE != "fixtures")
end
