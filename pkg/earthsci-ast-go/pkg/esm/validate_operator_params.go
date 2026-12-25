package esm

import (
	"encoding/json"
	"fmt"
	"slices"
)

// operatorParamUnread reports every parameter a definition's body never names
// (esm-spec §9.6.1, "A parameter the body never names"; warning
// `operator_param_unread`, §9.6.6). A parameter is named when its name is a
// string value anywhere in the `body` (a variable reference, a scalar field, a
// `ranges` entry, a nested reference's binding) or a key of the `where`. A
// `match` rule's parameters are pattern captures and a `reference_only` entry
// is engine- or emit-written, so neither is judged. The blocks judged are the
// top-level `operators` (an operator-library file) and each `models` /
// `reaction_systems` component's block as loaded.
func operatorParamUnread(file *ESMFile) []ValidationWarning {
	var out []ValidationWarning
	if rawIsPresent(file.ExpressionTemplates) {
		var block map[string]any
		if err := json.Unmarshal(file.ExpressionTemplates, &block); err == nil {
			for _, name := range orderedKeysOf(block, file.declarationOrder("/operators")) {
				out = append(out, unreadParams("/operators", name, block[name])...)
			}
		}
	}
	for _, kind := range []string{"models", "reaction_systems"} {
		var names []string
		if kind == "models" {
			names = orderedKeys(file.Models, file.declarationOrder("/models"))
		} else {
			names = orderedKeys(file.ReactionSystems, file.declarationOrder("/reaction_systems"))
		}
		for _, cname := range names {
			block := file.componentTemplates[kind+"."+cname]
			if block == nil {
				continue
			}
			prefix := "/" + kind + "/" + escapeJSONPointerSegment(cname) + "/operators"
			for _, name := range block.keys {
				out = append(out, unreadParams(prefix, name, block.get(name))...)
			}
		}
	}
	return out
}

// unreadParams is operatorParamUnread for the one definition `decl`, keyed
// `defName` in the block at pointer `prefix`.
func unreadParams(prefix, defName string, decl any) []ValidationWarning {
	dm, ok := decl.(map[string]any)
	if !ok {
		return nil
	}
	if ro, _ := dm["reference_only"].(bool); ro {
		return nil
	}
	params, _ := dm["params"].([]any)
	var out []ValidationWarning
	for _, name := range unreadParamNames(dm) {
		out = append(out, ValidationWarning{
			Code: CodeOperatorParamUnread,
			Path: fmt.Sprintf("%s/%s/params/%d", prefix, escapeJSONPointerSegment(defName), slices.Index(params, any(name))),
			Message: fmt.Sprintf("operator definition '%s' never reads its parameter '%s': "+
				"every binding of it is dead; drop the parameter (esm-spec §9.6.1)", defName, name),
		})
	}
	return out
}

// unreadParamNames is the parameters of the match-less definition decl whose
// name is no string anywhere in its `body` and no key of its `where`.
func unreadParamNames(decl map[string]any) []string {
	if declHasMatch(decl) {
		return nil
	}
	params, _ := decl["params"].([]any)
	if len(params) == 0 {
		return nil
	}
	named := map[string]bool{}
	collectJSONStrings(decl["body"], named)
	if where, ok := decl["where"].(map[string]any); ok {
		for k := range where {
			named[k] = true
		}
	}
	var out []string
	for _, p := range params {
		if name, ok := p.(string); ok && !named[name] {
			out = append(out, name)
		}
	}
	return out
}

// collectJSONStrings adds every string value in the decoded JSON `v` (object
// keys excluded) to `acc`.
func collectJSONStrings(v any, acc map[string]bool) {
	switch x := v.(type) {
	case string:
		acc[x] = true
	case []any:
		for _, e := range x {
			collectJSONStrings(e, acc)
		}
	case map[string]any:
		for _, e := range x {
			collectJSONStrings(e, acc)
		}
	case *orderedMap:
		for _, k := range x.keys {
			collectJSONStrings(x.get(k), acc)
		}
	}
}
