package esm

import (
	"fmt"
	"strings"
)

// What the body of a called definition does with the call (esm-spec §9.6.3
// constraint 5): the three uses that are refused.
//
// "Captured names". A name a body spells that is neither a parameter nor a loop
// symbol the body binds is read in the component where the call stands. When
// that component declares it, and a node around the call binds it as a loop
// symbol, the expansion would read the loop index where the body names the
// variable: operator_free_name_captured. A free name that is not declared is
// the loop index of the caller, which a body may read.
//
// "Captured arguments". The reverse: a call passes a variable of its component
// for a parameter that the body reads inside a loop of that name, so the
// expansion would read the loop index where the call names the variable:
// operator_argument_captured. A name that a loop around the call binds is that
// loop's index, which a call may pass.
//
// "Calls in scalar fields". A parameter fills a scalar field when the body
// spells it there, or passes it on to a parameter that does. A call or any other
// expression node bound to it is refused with operator_field_bound_to_call: the
// field takes a literal, and a node is none, whatever its value.

// capture is a loop and the free name it captures. `param` is empty when the
// loop has that name, else the parameter of the definition that names the loop.
type capture struct{ param, name string }

// calledReads is what the calls in a tree read. `free` holds each name some body
// spells that no loop of the tree binds, with the definition whose body it is;
// `captured` holds each such name a loop of the tree does bind; `fields` holds
// the parameters of the body the tree is that fill a scalar field; `refused` is
// the error of a call bound to such a parameter, in the tree or below it;
// `calls` holds the references of the tree.
type calledReads struct {
	free     map[string]string
	captured map[capture]string
	fields   map[string]struct{}
	refused  error
	calls    []callInLoops
}

// callInLoops is a reference with the loop symbols around it.
type callInLoops struct {
	call  map[string]any
	bound nameSet
}

// refuse records `err`, or keeps the error there that sorts before it, so that
// a document is refused with the same message every time.
func (r *calledReads) refuse(err error) {
	if err != nil && (r.refused == nil || err.Error() < r.refused.Error()) {
		r.refused = err
	}
}

// calledBodies checks the calls that `definitions`, the registry of the
// component `owner`, resolve. What a definition's body reads is computed once.
type calledBodies struct {
	definitions map[string]any
	owner       string
	fieldsOnly  bool
	bodies      map[string]*calledReads
	arguments   *capturedArguments
	lowering    *lowering
}

func newCalledBodies(definitions map[string]any, owner string) *calledBodies {
	return &calledBodies{
		definitions: definitions, owner: owner, bodies: map[string]*calledReads{},
		arguments: newCapturedArguments(definitions),
	}
}

// checkDefinitions refuses a call in the body of any definition, called or not,
// that is bound to a parameter which fills a scalar field.
func (c *calledBodies) checkDefinitions() error {
	fields := newCalledBodies(c.definitions, c.owner)
	fields.fieldsOnly = true
	fields.lowering = c.lowering
	for _, name := range sortedKeys(c.definitions) {
		if decl, ok := c.definitions[name].(map[string]any); ok {
			if err := fields.body(name, decl).refused; err != nil {
				return err
			}
		}
	}
	return nil
}

// check refuses `tree`, an expression or a field of a component that declares
// `declared`, when a loop captures a declared name, whether the body or the call
// spells it, or when a call is bound to a parameter which fills a scalar field.
func (c *calledBodies) check(tree any, declared nameSet, scope string) error {
	reads := c.scan(tree, nil, scope)
	if reads.refused != nil {
		return reads.refused
	}
	hits := map[string]string{}
	for at, definition := range reads.captured {
		if at.param == "" && declared[at.name] {
			hits[at.name] = definition
		}
	}
	for _, name := range sortedKeys(hits) {
		return newETErr(codeOperatorFreeNameCaptured, fmt.Sprintf(
			"%s: the body of definition '%s' reads the variable '%s', and a loop over '%s' is around "+
				"the call, so the body would read the loop index. Rename the loop, or pass the "+
				"variable as a parameter (esm-spec §9.6.3 constraint 5)", scope, hits[name], name, name))
	}
	captured := map[string]landingOrigin{}
	for _, at := range reads.calls {
		c.arguments.find(at.call, at.bound, declared, captured)
	}
	for _, name := range sortedKeys(captured) {
		at := captured[name]
		return newETErr(codeOperatorArgumentCaptured, fmt.Sprintf(
			"%s: the variable '%s' is passed for the parameter '%s' of definition '%s', whose body "+
				"reads '%s' inside a loop over '%s', so the body would read the loop index. Rename the "+
				"loop or the variable (esm-spec §9.6.3 constraint 5)",
			scope, name, at.param, at.definition, at.param, name))
	}
	return nil
}

// checkComponent runs check over the fields of `comp` and of its subsystems,
// each with the names declared beside it.
func (c *calledBodies) checkComponent(comp map[string]any, scope string) error {
	declared := declaredNames(comp)
	for _, k := range sortedKeys(comp) {
		subs, nested := comp[k].(map[string]any)
		switch {
		case k == "operators":
		case k == "subsystems" && nested:
			for _, name := range sortedKeys(subs) {
				if sub, ok := subs[name].(map[string]any); ok {
					if err := c.checkComponent(sub, scope+".subsystems."+name); err != nil {
						return err
					}
				}
			}
		default:
			if err := c.check(comp[k], declared, scope+"."+k); err != nil {
				return err
			}
		}
	}
	return nil
}

// body is what the body of the definition `name` reads.
func (c *calledBodies) body(name string, decl map[string]any) *calledReads {
	if r, ok := c.bodies[name]; ok {
		return r
	}
	params := map[string]struct{}{}
	for _, p := range liftStrings(decl["params"]) {
		params[p] = struct{}{}
	}
	r := c.scan(decl["body"], &bodyView{params: params}, c.owner+".operators."+name)
	structuralWalk(r.fields, decl["body"], params, true, false)
	if !c.fieldsOnly {
		leaves := map[string]bool{}
		tplFreeLeaves(decl["body"], map[string]bool{}, leaves)
		for n := range leaves {
			if _, isParam := params[n]; !isParam && !strings.Contains(n, ".") {
				r.free[n] = name
			}
		}
	}
	c.bodies[name] = r
	return r
}

// Before instantiation any matching definition might win. A parameter
// body yields its captured operand, which must itself be able to give a leaf.
func possibleLeaf(n map[string]any, L *lowering, bv *bodyView, bound nameSet) any {
	if isApplyMap(n) {
		return n
	}
	op, _ := n["op"].(string)
	var calls []matchRule
	if onlyOpArgs(n) {
		calls = L.callRules[op]
	}
	for _, rules := range [][]matchRule{calls, L.rules} {
		for i := range rules {
			rule := &rules[i]
			switch rule.body.(type) {
			case map[string]any, []any:
				continue
			}
			b := map[string]any{}
			at := &matchPlace{bound: bound, operand: true, notRead: nameSet{}}
			if !matchPattern(rule.pattern, n, rule.params, b, bv, at) {
				continue
			}
			value := ruleReference(rule, b, false)
			if child, ok := value.(map[string]any); ok {
				value = possibleLeaf(child, L, bv, bound)
			}
			if _, node := value.(map[string]any); !node {
				return value
			}
		}
	}
	return n
}

// scan is what the references in `tree` read through the definitions they name.
// `bv` views `tree` as a body with its parameters, and is nil for a component's
// field. `scope` names the tree in a refusal.
func (c *calledBodies) scan(tree any, bv *bodyView, scope string) *calledReads {
	out := &calledReads{
		free: map[string]string{}, captured: map[capture]string{}, fields: map[string]struct{}{},
	}
	visitInLoops(tree, bv, func(n map[string]any, bound nameSet) {
		name, _ := n["name"].(string)
		decl, ok := c.definitions[name].(map[string]any)
		if !ok || !isApplyMap(n) {
			return
		}
		out.calls = append(out.calls, callInLoops{n, bound})
		inner := c.body(name, decl)
		out.refuse(inner.refused)
		bindings, _ := n["bindings"].(map[string]any)
		for param := range inner.fields {
			switch given := bindings[param].(type) {
			case string:
				if bv.isParam(given) {
					out.fields[given] = struct{}{}
				}
			case map[string]any:
				if c.lowering != nil && !isApplyMap(given) {
					var value any
					var err error
					if c.fieldsOnly {
						value = possibleLeaf(given, c.lowering, bv, bound)
					} else {
						value, _, err = rewriteToFixpoint(given, c.lowering, scope, bv)
					}
					if err != nil {
						out.refuse(err)
						continue
					}
					if _, node := value.(map[string]any); !node {
						if passed, ok := value.(string); ok && bv.isParam(passed) {
							out.fields[passed] = struct{}{}
						}
						continue
					}
				}
				what := fmt.Sprintf("an expression ('%v')", given["op"])
				if isApplyMap(given) {
					what = fmt.Sprintf("a call of '%v'", given["name"])
				}
				out.refuse(newETErr(codeOperatorFieldBoundToCall, fmt.Sprintf(
					"%s: %s is bound to the parameter '%s' of definition '%s', which "+
						"fills a scalar field, where only a literal may stand. Write the literal in "+
						"its place (esm-spec §9.6.3 constraint 5)", scope, what, param, name)))
			}
		}
		for free, definition := range inner.free {
			if bound[free] && !bv.isParam(free) {
				keepFirst(out.captured, capture{name: free}, definition)
			} else {
				keepFirst(out.free, free, definition)
			}
			for loop := range bound {
				if bv.isParam(loop) {
					keepFirst(out.captured, capture{loop, free}, definition)
				}
			}
		}
		for at, definition := range inner.captured {
			if at.param != "" {
				loop, _ := bindings[at.param].(string)
				switch {
				case bv.isParam(loop):
					at.param = loop
				case loop == at.name:
					at.param = ""
				default:
					continue
				}
			}
			keepFirst(out.captured, at, definition)
		}
	})
	return out
}

// keepFirst records `definition` at `key`, or keeps the one there that sorts
// before it, so that a refusal names the same one every time.
func keepFirst[K comparable](m map[K]string, key K, definition string) {
	if have, ok := m[key]; !ok || definition < have {
		m[key] = definition
	}
}

// declaredNames are the variables, species and parameters `comp` declares.
func declaredNames(comp map[string]any) nameSet {
	out := nameSet{}
	for _, k := range []string{"variables", "species", "parameters"} {
		block, _ := comp[k].(map[string]any)
		for n := range block {
			out[n] = true
		}
	}
	return out
}

// leafBodies are the names that are the whole body of one of `definitions`, and
// that `comp` or a subsystem below it declares.
func leafBodies(definitions, comp map[string]any) nameSet {
	out := nameSet{}
	for _, d := range definitions {
		decl, _ := d.(map[string]any)
		if name, ok := decl["body"].(string); ok && declaredBelow(comp, name) {
			out[name] = true
		}
	}
	return out
}

func declaredBelow(comp map[string]any, name string) bool {
	if declaredNames(comp)[name] {
		return true
	}
	subs, _ := comp["subsystems"].(map[string]any)
	for _, s := range subs {
		if sub, ok := s.(map[string]any); ok && declaredBelow(sub, name) {
			return true
		}
	}
	return false
}

// namesDeclaredBeside are the names declared by the component of the typed file,
// or the subsystem of one, that owns the scoped reference `target`.
func (file *ESMFile) namesDeclaredBeside(target string) nameSet {
	path := strings.Split(target, ".")
	out, subsystems := nameSet{}, map[string]any(nil)
	if m, ok := file.Models[path[0]]; ok {
		subsystems = m.Subsystems
		for n := range m.Variables {
			out[n] = true
		}
	} else {
		r := file.ReactionSystems[path[0]]
		subsystems = r.Subsystems
		for n := range r.Species {
			out[n] = true
		}
		for n := range r.Parameters {
			out[n] = true
		}
	}
	for _, name := range path[1 : len(path)-1] {
		sub := subsystemObject(subsystems[name])
		if sub == nil {
			break
		}
		out = declaredNames(sub)
		subsystems, _ = sub["subsystems"].(map[string]any)
	}
	return out
}
