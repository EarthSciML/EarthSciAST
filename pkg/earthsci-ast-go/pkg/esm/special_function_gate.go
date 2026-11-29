package esm

import "fmt"

// specialFunctionOps are the core ops that arrive at esm 2.6.0 (esm-spec §4.2
// "Version gate").
var specialFunctionOps = map[string]bool{
	"gamma":    true,
	"loggamma": true,
	"erf":      true,
	"erfc":     true,
}

// firstSpecialFunctionPath returns the pointer of the first expression node
// (pre-order, object keys in sorted order) whose `op` is a special function,
// or "" when there is none.
func firstSpecialFunctionPath(view any) string {
	found := ""
	_ = walkJSONTree(view, "", func(p string, obj map[string]any) error {
		if found != "" {
			return errStopWalk
		}
		if op, ok := obj["op"].(string); ok && specialFunctionOps[op] {
			found = p
			return errStopWalk
		}
		return nil
	})
	return found
}

// errStopWalk ends a walkJSONTree early; it never escapes this file.
var errStopWalk = fmt.Errorf("stop walk")

// rejectSpecialFunctionsPreV26 refuses a document declaring esm < 2.6.0 that
// uses gamma, loggamma, erf or erfc with `special_function_version_too_old`,
// naming the first such node. Like the `faq` gate it runs at the wire boundary
// (prepareDocumentOps), so every document a load reads is held to its own
// declared version. The declared version is probed first, so a current
// document is never walked.
func rejectSpecialFunctionsPreV26(jsonStr string) error {
	declared, below := declaredEsmBelow(jsonStr, 2, 6)
	if !below {
		return nil
	}
	view, err := decodeJSONView([]byte(jsonStr))
	if err != nil {
		return nil
	}
	path := firstSpecialFunctionPath(view)
	if path == "" {
		return nil
	}
	return newETErr(
		CodeSpecialFunctionVersionTooOld,
		fmt.Sprintf("special_function_version_too_old at %s: gamma, loggamma, erf and erfc arrive at esm 2.6.0; file declares %s. Raise the declared version.", path, declared),
	)
}

// raiseSpecialFunctionEsmFloor raises a document's declared `esm` to 2.6.0
// when it contains a special-function node but declares less (esm-spec §4.7
// "Save-time version floors"): a 2.6.0 leaf mounted into an older root makes
// the assembled document carry one the root's version does not admit. It only
// ever raises.
func raiseSpecialFunctionEsmFloor(jsonStr string) string {
	declared, below := declaredEsmBelow(jsonStr, 2, 6)
	if !below {
		return jsonStr
	}
	view, err := decodeJSONView([]byte(jsonStr))
	if err != nil {
		return jsonStr
	}
	if firstSpecialFunctionPath(view) == "" {
		return jsonStr
	}
	return raiseEsmFloorTo(jsonStr, declared, "2.6.0")
}
