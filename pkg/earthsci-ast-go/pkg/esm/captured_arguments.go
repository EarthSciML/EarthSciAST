package esm

import (
	"maps"
	"strings"
)

// Where the arguments of a call land in the body of the called definition
// (esm-spec §9.6.3 constraint 5, "Captured arguments").
//
// Substitution puts an argument where the body spells the parameter. When a loop
// is around the parameter there, and the argument reads a name that the loop
// binds, the expansion reads the loop index. What a definition's expansion puts
// around each of its parameters is computed once, without expanding anything.

// landingOrigin is the definition whose body reads a parameter inside a loop,
// and the parameter. It is zero for a loop of the body an expression is in.
type landingOrigin struct{ definition, param string }

// landing is what an expansion does with the names it is given. `params` holds,
// for each parameter it reads, the loops around it; `names` the names it reads
// that are no parameter and that no loop in it binds; `captured` the names its
// own calls pass into a loop of that name; `loopParams` the parameters that name
// a loop.
type landing struct {
	params     map[string]map[string]landingOrigin
	always     map[string]nameSet // loops surrounding every read
	names      nameSet
	captured   map[string]landingOrigin
	loopParams nameSet
}

func newLanding() *landing {
	return &landing{
		params: map[string]map[string]landingOrigin{}, always: map[string]nameSet{}, names: nameSet{},
		captured: map[string]landingOrigin{}, loopParams: nameSet{},
	}
}

// capturedArguments finds the captured arguments of the calls that
// `definitions`, the registry of a component, resolves.
type capturedArguments struct {
	definitions map[string]any
	landings    map[string]*landing
}

func newCapturedArguments(definitions map[string]any) *capturedArguments {
	return &capturedArguments{definitions: definitions, landings: map[string]*landing{}}
}

// find adds to `out` each name of `declared` that the reference `call`, or a call
// in the body it names, passes into a loop of that name, with where it is read.
// `call` stands inside loops over `bound`, whose names are loop indices.
func (a *capturedArguments) find(
	call map[string]any, bound, declared nameSet, out map[string]landingOrigin,
) {
	callee := a.callee(call, nil)
	captured := callee.captured
	if callee.landsInLoopOf(declared) {
		found := newLanding()
		w := &landingWalk{arguments: a, out: found}
		w.walk(call, bound, nil, map[string]landingOrigin{}, nil, nil)
		captured = found.captured
	}
	for name, origin := range captured {
		if declared[name] {
			keepFirstOrigin(out, name, origin)
		}
	}
}

// landsInLoopOf reports whether a parameter is read in a loop named in `names`.
func (l *landing) landsInLoopOf(names nameSet) bool {
	for _, loops := range l.params {
		for loop := range loops {
			if names[loop] {
				return true
			}
		}
	}
	return false
}

// callee is the landing of what the reference `call` names. The call stands in a
// body whose parameters give loops the names `loopNames`.
func (a *capturedArguments) callee(call map[string]any, loopNames map[string]string) *landing {
	name, _ := call["name"].(string)
	generic := a.landing(name, nil)
	if len(generic.loopParams) == 0 {
		return generic
	}
	bindings, _ := call["bindings"].(map[string]any)
	given := map[string]string{}
	for p := range generic.loopParams {
		if v, ok := bindings[p].(string); ok {
			if loop, isParam := loopNames[v]; isParam {
				v = loop
			}
			given[p] = v
		}
	}
	return a.landing(name, given)
}

// loopsNamedBy are the names, as `call` spells them, that it gives by other
// parameters to loops around `param`, and that no loop of the body itself has
// there. In the argument for `param` such a name is the index of that loop.
func (a *capturedArguments) loopsNamedBy(
	call map[string]any, param string, loopNames map[string]string,
) nameSet {
	name, _ := call["name"].(string)
	generic := a.landing(name, nil)
	bindings, _ := call["bindings"].(map[string]any)
	out := nameSet{}
	for loop := range generic.params[param] {
		given, ok := bindings[loop].(string)
		if !ok || !generic.loopParams[loop] {
			continue
		}
		at := given
		if concrete, isParam := loopNames[given]; isParam {
			at = concrete
		}
		if _, has := generic.params[param][at]; !has || generic.loopParams[at] {
			out[given] = true
		}
	}
	return out
}

// landing is the landing of the definition `name` for a call that binds
// `loopNames` to the parameters which name its loops. It is computed once.
func (a *capturedArguments) landing(name string, loopNames map[string]string) *landing {
	key := []string{name}
	for _, p := range sortedKeys(loopNames) {
		key = append(key, p, loopNames[p])
	}
	at := strings.Join(key, "\x00")
	if known, ok := a.landings[at]; ok {
		return known
	}
	out := newLanding()
	a.landings[at] = out
	decl, _ := a.definitions[name].(map[string]any)
	w := &landingWalk{arguments: a, definition: name, params: map[string]string{}, out: out}
	for _, p := range liftStrings(decl["params"]) {
		w.params[p] = p
	}
	maps.Copy(w.params, loopNames)
	w.walk(decl["body"], nil, nil, map[string]landingOrigin{}, nil, nil)
	return out
}

// landingWalk fills `out` from the body of `definition`, whose parameters are
// `params`, each with the name it gives a loop; or from a call in a field of a
// component, which has no parameters.
type landingWalk struct {
	arguments  *capturedArguments
	definition string
	params     map[string]string
	out        *landing
}

// walk records what the expression `x` reads. `bound` holds the names of the
// loops around it where it is written, and `indices` the names that are a loop's
// index there: those of the parameters that name one, and those the call gives a
// loop. `around` holds the loops that are around it in the expansion: those same
// loops, and those of the definitions it is passed to.
func (w *landingWalk) walk(x any, bound, indices nameSet, around map[string]landingOrigin, always, mixed nameSet) {
	switch n := x.(type) {
	case string:
		if indices[n] {
			return
		}
		if _, isParam := w.params[n]; !isParam {
			if mixed[n] {
				around = nil
			}
			w.name(n, bound, around)
		} else {
			lands := w.out.params[n]
			if lands == nil {
				lands = map[string]landingOrigin{}
				w.out.params[n] = lands
				w.out.always[n] = maps.Clone(always)
			} else {
				maps.DeleteFunc(w.out.always[n], func(loop string, _ bool) bool { return !always[loop] })
			}
			for loop, origin := range around {
				if mixed[n] && loop == w.params[n] {
					continue
				}
				if origin == (landingOrigin{}) {
					origin = landingOrigin{w.definition, n}
				}
				keepFirstOrigin(lands, loop, origin)
			}
		}
	case map[string]any:
		op, isOp := n["op"].(string)
		switch {
		case isApplyMap(n):
			w.call(n, bound, indices, around, always, mixed)
			return
		case !isOp || op == "enum": // the `args` of an enum name it and a member
			return
		}
		if loops, own := w.loops(n); len(loops) > 0 {
			always = union(always, loops)
			bound, indices = union(bound, loops), union(indices, own)
			around = maps.Clone(around)
			for loop := range loops {
				around[loop] = landingOrigin{}
			}
		}
		for _, name := range tplJoinNames(n) {
			w.walk(name, bound, indices, around, always, mixed)
		}
		tplEachChild(n, func(c any) { w.walk(c, bound, indices, around, always, mixed) })
	}
}

// loops are the names of the loops the node `n` binds, and the parameters that
// name one.
func (w *landingWalk) loops(n map[string]any) (loops, own nameSet) {
	view := &bodyView{params: map[string]struct{}{}}
	for p := range w.params {
		view.params[p] = struct{}{}
	}
	loops, own = nameSet{}, nameSet{}
	for symbol := range namesBoundIn(n, nil, view) {
		if loop, isParam := w.params[symbol]; isParam {
			own[symbol], w.out.loopParams[symbol] = true, true
			symbol = loop
		}
		loops[symbol] = true
	}
	// A `ranges` key is no substitution site (esm-spec §9.6.1).
	ranges, _ := n["ranges"].(map[string]any)
	for key := range ranges {
		loops[key] = true
	}
	return loops, own
}

// name records a read of `name`, which is no parameter of the body.
func (w *landingWalk) name(name string, bound nameSet, around map[string]landingOrigin) {
	if bound[name] {
		return
	}
	w.out.names[name] = true
	if origin := around[name]; origin != (landingOrigin{}) {
		keepFirstOrigin(w.out.captured, name, origin)
	}
}

func (w *landingWalk) call(
	x map[string]any, bound, indices nameSet, around map[string]landingOrigin, always, mixed nameSet,
) {
	callee := w.arguments.callee(x, w.params)
	for name := range callee.names {
		w.name(name, bound, around)
	}
	for name, origin := range callee.captured {
		keepFirstOrigin(w.out.captured, name, origin)
	}
	bindings, _ := x["bindings"].(map[string]any)
	for param, given := range bindings {
		if s, ok := given.(string); ok && callee.loopParams[param] {
			if _, isParam := w.params[s]; isParam {
				w.out.loopParams[s] = true
			}
		}
		// The expansion does not hold an argument the called body does not read.
		if lands, read := callee.params[param]; read {
			inside := maps.Clone(lands)
			maps.Copy(inside, around)
			named := w.arguments.loopsNamedBy(x, param, w.params)
			certain := callee.always[param]
			resolved := func(v string) string {
				if n, ok := w.params[v]; ok {
					return n
				}
				return v
			}
			// Mixed reads survive outside the named loop, exempt from that loop alone.
			exempt := nameSet{}
			for v := range mixed {
				if _, ok := lands[resolved(v)]; !ok {
					exempt[v] = true
				}
			}
			for v := range named {
				if !certain[resolved(v)] {
					delete(named, v)
					if _, ok := around[resolved(v)]; !ok || mixed[v] {
						exempt[v] = true
					}
				}
			}
			w.walk(given, bound, union(indices, named), inside, union(always, certain), exempt)
		}
	}
}

// keepFirstOrigin records `origin` at `name`, or keeps the one there that sorts
// before it, so that a refusal names the same one every time.
func keepFirstOrigin(m map[string]landingOrigin, name string, origin landingOrigin) {
	have, ok := m[name]
	if !ok || origin.definition < have.definition ||
		(origin.definition == have.definition && origin.param < have.param) {
		m[name] = origin
	}
}

func union(a, b nameSet) nameSet {
	out := make(nameSet, len(a)+len(b))
	maps.Copy(out, a)
	maps.Copy(out, b)
	return out
}
