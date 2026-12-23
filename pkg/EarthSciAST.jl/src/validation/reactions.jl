# Reaction-system consistency.

"""
    validate_reaction_consistency(rs::ReactionSystem, path::String) -> Vector{StructuralError}

Validate reaction system consistency: species declared, positive stoichiometries,
no null-null reactions, rate references declared.
"""
function validate_reaction_consistency(
        rs::ReactionSystem, path::String; indep::AbstractString = "t"
    )::Vector{StructuralError}
    errors = StructuralError[]
    _foreach_component(rs, path) do r, p, _
        append!(errors, _validate_reaction_consistency_here(r, p; indep = indep))
    end
    return errors
end

function _validate_reaction_consistency_here(
        rs::ReactionSystem, path::String;
        indep::AbstractString = "t"
    )::Vector{StructuralError}
    errors = StructuralError[]

    # Get set of declared species / parameters
    species_names = Set(sp.name for sp in rs.species)
    param_names = Set(p.name for p in rs.parameters)

    # Validate each reaction
    for (i, reaction) in enumerate(rs.reactions)
        reaction_path = _pointer(path, "reactions", i)

        # Check substrates (reactants) are declared species (ordered
        # StoichiometryEntry vector, not the backward-compat Dict view). An
        # undefined species is pinned at the offending ENTRY's `species` field
        # (`.../substrates/j/species`), not the whole `substrates` array (§7.1.2).
        substrates_field = raw_substrates(reaction)
        if substrates_field !== nothing
            for (j, entry) in enumerate(substrates_field)
                if entry.species ∉ species_names
                    _report!(
                        errors, ERROR_CODES.UNDEFINED_SPECIES,
                        _pointer(reaction_path, "substrates", j, "species"),
                        "Species '$(_qualified_name(path, entry.species, keys(rs.subsystems)))' not declared",
                        Dict{String, Any}("species" => entry.species)
                    )
                end

                # Check positive stoichiometry
                if entry.stoichiometry <= 0
                    _report!(
                        errors, ERROR_CODES.INVALID_STOICHIOMETRY,
                        _pointer(reaction_path, "substrates", j, "species"),
                        "Species '$(_qualified_name(path, entry.species, keys(rs.subsystems)))' has non-positive stoichiometry $(entry.stoichiometry)"
                    )
                end
            end
        end

        # Check products are declared species (ordered StoichiometryEntry
        # vector, not the backward-compat Dict view). Same per-entry pointer.
        products_field = raw_products(reaction)
        if products_field !== nothing
            for (j, entry) in enumerate(products_field)
                if entry.species ∉ species_names
                    _report!(
                        errors, ERROR_CODES.UNDEFINED_SPECIES,
                        _pointer(reaction_path, "products", j, "species"),
                        "Species '$(_qualified_name(path, entry.species, keys(rs.subsystems)))' not declared",
                        Dict{String, Any}("species" => entry.species)
                    )
                end

                # Check positive stoichiometry
                if entry.stoichiometry <= 0
                    _report!(
                        errors, ERROR_CODES.INVALID_STOICHIOMETRY,
                        _pointer(reaction_path, "products", j, "species"),
                        "Species '$(_qualified_name(path, entry.species, keys(rs.subsystems)))' has non-positive stoichiometry $(entry.stoichiometry)"
                    )
                end
            end
        end

        # Check for null-null reaction (no reactants and no products)
        has_substrates = substrates_field !== nothing && !isempty(substrates_field)
        has_products = products_field !== nothing && !isempty(products_field)
        if !has_substrates && !has_products
            _report!(
                errors, ERROR_CODES.NULL_REACTION,
                reaction_path,
                "Reaction has no reactants or products (null-null reaction)"
            )
        end

        # Rate expression references. A DOTTED name (`Meteo.T`) is a qualified
        # cross-system reference and belongs to the qualified-reference resolver,
        # not here — but a BARE name that is neither a declared parameter, a
        # declared species, nor the time variable can never resolve to anything
        # — an op name is not a variable (esm-spec §4.1) — so it is flagged
        # (`tests/invalid/undefined_parameter.esm`).
        for name in sort!(collect(_referenced_var_names(reaction.rate)))
            # (d) A DOTTED name is a SCOPED reference (`Meteo.T`) — a rate may
            # legitimately reach into another system, and it is the
            # qualified-reference resolver's job, not this one's.
            occursin('.', name) && continue
            name == indep && continue
            (name in species_names || name in param_names) && continue
            _report!(
                errors, ERROR_CODES.UNDEFINED_PARAMETER,
                "$reaction_path/rate",
                "Parameter '$(_qualified_name(path, name))' referenced in rate expression is not declared",
                Dict{String, Any}("variable" => name)
            )
        end
    end


    return errors
end
