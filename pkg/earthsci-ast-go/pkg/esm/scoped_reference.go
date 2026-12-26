package esm

import (
	"encoding/json"
	"strings"
)

// resolveScopedReference resolves a scoped reference like "Model.Subsystem.var"
// by walking the subsystem hierarchy to the variable it names.
//
// The reading is decided by the FIRST segment alone (esm-spec §4.6, "References
// inside a component"): when it is a key of currentSystem's own `subsystems`
// map the walk starts at that subsystem and never falls back to the top level,
// even if the same path read from the top level would resolve; any other dotted
// reference walks from the top-level `models` / `reaction_systems`.
//
// The second result reports whether resolution succeeded. On success the first
// result is the resolved LEAF variable name (the final path segment); a bare
// (dot-less) input is returned unchanged with ok=true. On failure the first
// result is a best-effort remainder — the original reference when the top-level
// system is unknown, or the joined unresolved remaining path when navigation
// fails partway down a subsystem chain — and callers must not treat it as a
// resolved name.
func resolveScopedReference(scopedRef string, file *ESMFile, currentSystem string) (string, bool) {
	if !strings.Contains(scopedRef, ".") {
		// Not a scoped reference, return as-is
		return scopedRef, true
	}

	parts := strings.Split(scopedRef, ".")
	systemName := parts[0]

	// Relative to the current system: its own subsystem key is the head.
	if localSubsystemHead(file, currentSystem, systemName) {
		if currentModel, exists := file.Models[currentSystem]; exists {
			return resolveScopedInModel(parts, &currentModel)
		}
		currentReactionSystem := file.ReactionSystems[currentSystem]
		return resolveScopedInReactionSystem(parts, &currentReactionSystem)
	}

	// Absolute: the head is a top-level model or reaction system.
	remainingPath := parts[1:]
	if model, exists := file.Models[systemName]; exists {
		// An instance of an operator model's intermediate stands in a scope that
		// no `subsystems` map holds (esm-spec §6.4).
		if instanceDeclaration(file, scopedRef) != "" {
			return parts[len(parts)-1], true
		}
		return resolveScopedInModel(remainingPath, &model)
	}

	if system, exists := file.ReactionSystems[systemName]; exists {
		return resolveScopedInReactionSystem(remainingPath, &system)
	}

	// A DATA SOURCE is deliberately NOT a scopable namespace. Until esm 1.0.0 a
	// loader exposed a `variables` map and `GEOSFP.u` named one of them; from
	// 1.0.0 a source exposes nothing and is not a path root (esm-spec §8) — a
	// model reaches external data through a PARAMETER whose `update` names the
	// source, and that parameter is resolved like any other model variable. A
	// source-rooted scoped reference is therefore unresolved, which is the
	// correct answer rather than a gap.

	return scopedRef, false
}

// localSubsystemHead reports whether head is a key of the `subsystems` map of
// the top-level component currentSystem, the case in which a dotted reference
// written in that component is read below it only (esm-spec §4.6).
func localSubsystemHead(file *ESMFile, currentSystem, head string) bool {
	if currentSystem == "" {
		return false
	}
	if model, exists := file.Models[currentSystem]; exists {
		_, local := model.Subsystems[head]
		return local
	}
	if system, exists := file.ReactionSystems[currentSystem]; exists {
		_, local := system.Subsystems[head]
		return local
	}
	return false
}

// subsystemPathExists reports whether a dotted name addresses a subsystem that
// really exists — "AtmosphericChemistry.Aerosols", or a deeper chain such as
// "EmissionSources.Biogenic.Forest". Coupling `systems` entries may name a
// subsystem, so the coupling check consults this before reporting the name as an
// undefined system.
func subsystemPathExists(dotted string, file *ESMFile) bool {
	parts := strings.Split(dotted, ".")
	if len(parts) < 2 {
		return false
	}
	root, rest := parts[0], parts[1:]

	if model, exists := file.Models[root]; exists {
		return subsystemChainExists(rest, model.Subsystems)
	}
	if system, exists := file.ReactionSystems[root]; exists {
		return subsystemChainExists(rest, system.Subsystems)
	}
	return false
}

// subsystemChainExists walks a chain of subsystem names down from a subsystems
// map, reporting whether the whole chain resolves.
func subsystemChainExists(path []string, subsystems map[string]any) bool {
	if len(path) == 0 {
		return true
	}
	raw, exists := subsystems[path[0]]
	if !exists {
		return false
	}
	if len(path) == 1 {
		return true
	}
	comp := subsystemObject(raw)
	return subsystemChainExists(path[1:], subsystemObject(comp["subsystems"]))
}

// resolveScopedInModel resolves a scoped reference within a model
func resolveScopedInModel(path []string, model *Model) (string, bool) {
	if len(path) == 1 {
		// Direct variable reference
		varName := path[0]
		if _, exists := model.Variables[varName]; exists {
			return varName, true
		}
		return varName, false
	}

	// Navigate to subsystem
	subsystemName := path[0]
	remainingPath := path[1:]

	if subsystemData, exists := model.Subsystems[subsystemName]; exists {
		if resolved, ok := resolveScopedInSubsystem(remainingPath, subsystemData); ok {
			return resolved, true
		}
	}

	return strings.Join(path, "."), false
}

// resolveScopedInSubsystem follows the shared subsystem maps before choosing
// the declaration fields at the leaf. A failed lookup visits each edge once.
func resolveScopedInSubsystem(path []string, raw any) (string, bool) {
	comp := subsystemObject(raw)
	for _, segment := range path[:len(path)-1] {
		subs := subsystemObject(comp["subsystems"])
		comp = subsystemObject(subs[segment])
		if comp == nil {
			return strings.Join(path, "."), false
		}
	}
	name := path[len(path)-1]
	if !isReactionSystemMap(comp) {
		if _, exists := subsystemObject(comp["variables"])[name]; exists {
			return name, true
		}
	}
	for _, field := range []string{"species", "parameters"} {
		if _, exists := subsystemObject(comp[field])[name]; exists {
			return name, true
		}
	}
	return strings.Join(path, "."), false
}

// Loaded subsystems are already JSON maps. Normalize typed values supplied
// by callers constructing a document in Go when needed.
func subsystemObject(raw any) map[string]any {
	if raw == nil {
		return nil
	}
	if comp, ok := raw.(map[string]any); ok {
		return comp
	}
	comp, _ := decodeSubsystemAs[map[string]any](raw)
	return comp
}

// decodeSubsystemAs re-decodes a raw subsystem value (a generic JSON map, as it
// is stored in Model/ReactionSystem.Subsystems) into the typed component T
// (Model or ReactionSystem) via a marshal→unmarshal round-trip. It reports false
// if the value cannot be marshaled or decoded into T.
func decodeSubsystemAs[T any](raw any) (T, bool) {
	var out T
	data, err := json.Marshal(raw)
	if err != nil {
		return out, false
	}
	if err := json.Unmarshal(data, &out); err != nil {
		return out, false
	}
	return out, true
}

// resolveScopedInReactionSystem resolves a scoped reference within a reaction system
func resolveScopedInReactionSystem(path []string, system *ReactionSystem) (string, bool) {
	if len(path) == 1 {
		// Direct variable reference
		varName := path[0]

		// Check species
		if _, exists := system.Species[varName]; exists {
			return varName, true
		}

		// Check parameters
		if _, exists := system.Parameters[varName]; exists {
			return varName, true
		}

		return varName, false
	}

	// Navigate to subsystem
	subsystemName := path[0]
	remainingPath := path[1:]

	if subsystemData, exists := system.Subsystems[subsystemName]; exists {
		if resolved, ok := resolveScopedInSubsystem(remainingPath, subsystemData); ok {
			return resolved, true
		}
	}

	return strings.Join(path, "."), false
}
