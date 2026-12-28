package esm

import (
	"fmt"
	"maps"
	"slices"
	"strings"
)

// placeholder_instances.go implements the intermediate equations of an operator
// model (esm-spec §6.4, "Intermediate equations"): an observed unknown of an
// operator model that depends on `_var` exists once per ODE state the model is
// composed onto, in the instance scope of that state
// (`Advection.Chemistry.O3.flux`).

// PlaceholderInstances is one intermediate of an operator model that depends on
// `_var`, with its instances in the order of the matched states.
type PlaceholderInstances struct {
	// Name is the authored name, namespaced ("Advection.flux").
	Name string
	// Instances are the flattened names ("Advection.Chemistry.O3.flux").
	Instances []string
}

// PlaceholderScopeNameTakenError reports that an operator model has both an
// unknown that depends on `_var` and a subsystem whose key is the first segment
// of a matched state's name, so a path below that key could mean the subsystem
// or the instances' scope (esm-spec §6.4, "Intermediate equations", point 3).
type PlaceholderScopeNameTakenError struct{ Message string }

func (e *PlaceholderScopeNameTakenError) Error() string {
	return fmt.Sprintf("[%s] %s", CodePlaceholderScopeNameTaken, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *PlaceholderScopeNameTakenError) DiagnosticCode() string {
	return CodePlaceholderScopeNameTaken
}

// PlaceholderInstanceAmbiguousError reports a reference that gives the authored
// name of an operator model's intermediate that has several instances (esm-spec
// §6.4, "Intermediate equations", point 5).
type PlaceholderInstanceAmbiguousError struct {
	// Name is the authored name, and Instances what it could mean.
	Name      string
	Instances []string
	// Reader is what gives the name.
	Reader string
}

func (e *PlaceholderInstanceAmbiguousError) Error() string {
	return fmt.Sprintf("[%s] %s reads '%s', an intermediate of an operator model that has one instance "+
		"per matched state (esm-spec §6.4). Name one of them: %s.",
		CodePlaceholderInstanceAmbiguous, e.Reader, e.Name, strings.Join(e.Instances, ", "))
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *PlaceholderInstanceAmbiguousError) DiagnosticCode() string {
	return CodePlaceholderInstanceAmbiguous
}

// PlaceholderUnknownNotRepeatedError reports that an operator model composed
// onto several states has an unknown that depends on `_var` and is no observed,
// or an event or update handler that reads or sets an intermediate with several
// instances (esm-spec §6.4, "Intermediate equations", point 7).
type PlaceholderUnknownNotRepeatedError struct{ Message string }

func (e *PlaceholderUnknownNotRepeatedError) Error() string {
	return fmt.Sprintf("[%s] %s", CodePlaceholderUnknownNotRepeated, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *PlaceholderUnknownNotRepeatedError) DiagnosticCode() string {
	return CodePlaceholderUnknownNotRepeated
}

// unresolvedInstanceError is the `unresolved_scoped_ref` of a name that no
// instance has.
func unresolvedInstanceError(name, reader string) error {
	return newETErr(ErrorUnresolvedScopedRef, fmt.Sprintf(
		"flatten: %s reads '%s', but no instance of an operator model's intermediates has this name (esm-spec §6.4)",
		reader, name))
}

// addNamesRead adds to out every name in expr, the plain strings of a `join`
// included.
func addNamesRead(expr Expression, out map[string]bool) {
	if name, ok := expr.(string); ok {
		out[name] = true
		return
	}
	node, ok := asExprNode(expr)
	if !ok {
		return
	}
	for _, child := range exprRefChildren(node) {
		addNamesRead(child.Child, out)
	}
	addStrings := func(v any) {
		items, _ := v.([]any)
		for _, item := range items {
			if name, ok := item.(string); ok {
				out[name] = true
			}
		}
	}
	for _, raw := range node.Join {
		clause, _ := raw.(map[string]any)
		pairs, _ := clause["on"].([]any)
		for _, pair := range pairs {
			addStrings(pair)
		}
		overlap, _ := clause["overlap"].(map[string]any)
		addStrings(overlap["src_env"])
		addStrings(overlap["tgt_env"])
	}
}

func namesRead(exprs ...Expression) map[string]bool {
	names := map[string]bool{}
	for _, expr := range exprs {
		addNamesRead(expr, names)
	}
	return names
}

func scopeRoot(name string) string {
	root, _, _ := strings.Cut(name, ".")
	return root
}

// placeholderUnknowns is the unknowns of the operator model b that depend on
// `_var` (esm-spec §6.4), in document order: an equation that defines one reads
// `_var`, or reads another such unknown. An implicit constraint defines the
// algebraic unknowns it holds; an initialization equation defines none. others
// are unknowns of other operator models composed onto the same system that do.
func placeholderUnknowns(b *componentSystem, others []string) []string {
	type equation struct {
		defines string
		names   map[string]bool
	}
	var equations []equation
	defined := map[string]bool{}
	mentioned := false
	seeds := append([]string{operatorPlaceholderVar}, others...)
	for _, eq := range b.equations {
		if isInitializationEquation(eq.LHS, eq.RHS) {
			continue
		}
		e := equation{lhsDependentVar(eq.LHS), namesRead(eq.LHS, eq.RHS)}
		equations = append(equations, e)
		defined[e.defines] = true
		mentioned = mentioned || slices.ContainsFunc(seeds, func(name string) bool { return e.names[name] })
	}
	if !mentioned {
		return nil
	}
	var unknowns []string
	reads := map[string]map[string]bool{}
	for _, name := range b.declaredUnknowns {
		if b.stateVars.has(name) || b.observed.has(name) {
			unknowns = append(unknowns, name)
			reads[name] = map[string]bool{}
		}
	}
	for _, e := range equations {
		if e.defines != "" {
			if into, ok := reads[e.defines]; ok {
				maps.Copy(into, e.names)
			}
			continue
		}
		for _, name := range unknowns {
			if !defined[name] && e.names[name] {
				maps.Copy(reads[name], e.names)
			}
		}
	}
	found := map[string]bool{}
	for _, name := range seeds {
		found[name] = true
	}
	for grew := true; grew; {
		grew = false
		for name, names := range reads {
			if found[name] {
				continue
			}
			for read := range names {
				if found[read] {
					found[name], grew = true, true
					break
				}
			}
		}
	}
	return slices.DeleteFunc(unknowns, func(name string) bool { return !found[name] })
}

// intermediates is what a document's operator models author that depends on
// `_var`.
type intermediates struct {
	operatorModels
	absent map[string]bool
	// applied is the coupling entries, by position, that were read per state.
	applied map[int]bool
}

func (im intermediates) hasSubsystem(operator, key string) bool {
	return localSubsystemHead(im.file, operator, key)
}

// inInstanceScope reports whether name stands in an instance scope: its path
// goes from an operator model on to the name of a component, which is no
// subsystem of the model (esm-spec §6.4, points 2 and 3).
func (im intermediates) inInstanceScope(name string) bool {
	operator, rest, _ := strings.Cut(name, ".")
	head, _, deeper := strings.Cut(rest, ".")
	_, isComponent := im.components[head]
	return deeper && im.dependent[operator] != nil && isComponent && !im.hasSubsystem(operator, head)
}

// refuseTakenScopeName refuses the instance scopes `operator.head.…` when head
// is a subsystem of the operator model (esm-spec §6.4, point 3).
func (im intermediates) refuseTakenScopeName(operator, head, intermediate string) error {
	if !im.hasSubsystem(operator, head) {
		return nil
	}
	return &PlaceholderScopeNameTakenError{Message: fmt.Sprintf(
		"'%[1]s.%[2]s' is a subsystem, and also the start of the scope '%[1]s.<state>' that holds the instances "+
			"of '%[3]s', which depends on `_var` (esm-spec §6.4). Rename the subsystem.",
		operator, head, intermediate)}
}

// refuseTranslatedUnknown refuses a `translate` endpoint that names an unknown
// that depends on `_var`: instances are not matched, so it could have no effect
// (esm-spec §6.4, point 6).
func (im intermediates) refuseTranslatedUnknown(entry OperatorComposeCoupling) error {
	translate := buildTranslateMap(entry)
	for _, bName := range sortedKeys(translate) {
		for _, endpoint := range []string{translate[bName].target, bName} {
			if slices.Contains(im.dependent[scopeRoot(endpoint)], endpoint) {
				return &operatorComposeUnresolvedTranslateError{variableMapTransformError{
					Code:    ErrorUnresolvedScopedRef,
					Pointer: fmt.Sprintf("operator_compose(%s + %s)", entry.Systems[0], entry.Systems[1]),
					Message: fmt.Sprintf("the translate endpoint '%s' names an unknown that depends on `_var`, "+
						"which takes no part in the matching (esm-spec §6.4)", endpoint),
				}}
			}
		}
	}
	return nil
}

// instanceName is the instance for state of the unknown name of operator: the
// state's flattened name is a scope directly under the operator's.
func instanceName(name, operator, state string) string {
	return operator + "." + state + strings.TrimPrefix(name, operator)
}

// expandOperatorComposePlaceholders expands `_var` placeholders in B's equations
// against A's ODE states (esm-spec §4.7.1): an equation like
// `D(_var, t) = -u·D(_var, wrt: x)` is cloned once per ODE state of A, with
// `_var` substituted for the actual namespaced name.
//
// An observed unknown of B that depends on `_var` is expanded with it, into one
// instance per state that stands where the authored one stood (esm-spec §6.4,
// "Intermediate equations"). It returns those instances.
func (im intermediates) expandOperatorComposePlaceholders(entry OperatorComposeCoupling, expanded map[string]bool) ([]PlaceholderInstances, error) {
	a, aok := im.components[entry.Systems[0]]
	b, bok := im.components[entry.Systems[1]]
	if !aok || !bok {
		return nil, nil
	}
	states := placeholderTargets(im.components, a)
	if len(states) == 0 {
		return nil, nil
	}
	expanded[b.name] = true
	return im.expandOntoStates(a, b, states)
}

// expandOntoStates is expandOperatorComposePlaceholders onto states of A. With
// none, B's equations on `_var` and its intermediates are removed.
func (im intermediates) expandOntoStates(a, b *componentSystem, states []string) ([]PlaceholderInstances, error) {
	var made []PlaceholderInstances
	instances := map[string][]string{}
	var single []string
	for _, name := range im.dependent[b.name] {
		if !b.observed.has(name) && !b.stateVars.has(name) {
			continue // an earlier expansion replaced it
		}
		if len(states) > 0 {
			if err := im.refuseTakenScopeName(b.name, a.name, name); err != nil {
				return nil, err
			}
		}
		if !b.observed.has(name) {
			single = append(single, name)
			continue
		}
		names := make([]string, len(states))
		for k, x := range states {
			names[k] = instanceName(name, b.name, x)
		}
		instances[name] = names
		made = append(made, PlaceholderInstances{Name: name, Instances: names})
	}
	if len(single) > 0 && len(states) > 1 {
		return nil, &PlaceholderUnknownNotRepeatedError{Message: fmt.Sprintf(
			"operator_compose(%s + %s): %s depends on `_var` and is not an observed unknown, so it has no "+
				"instance for each of the %d states of '%s' (esm-spec §6.4).",
			a.name, b.name, strings.Join(single, ", "), len(states), a.name)}
	}

	// For each state, what stands for `_var` and for each repeated unknown, of b
	// and of the other operator models of its system.
	read := map[string]string{}
	for _, other := range im.peers(b.name) {
		for _, name := range im.dependent[other] {
			if im.repeated[name] {
				read[name] = other
			}
		}
	}
	composes := slices.ContainsFunc(b.equations, func(eq FlattenedEquation) bool {
		return exprHasVarPlaceholder(eq.LHS) || exprHasVarPlaceholder(eq.RHS)
	})
	walks, frames := make([]nameRenamer, len(states)), make([]*stateFrame, len(states))
	for k, x := range states {
		if composes {
			var err error
			if frames[k], err = im.frame(a, b, x); err != nil {
				return nil, err
			}
		}
		renames := map[string]string{operatorPlaceholderVar: x}
		for name, other := range read {
			renames[name] = instanceName(name, other, x)
		}
		for name, names := range instances {
			renames[name] = names[k]
		}
		walks[k] = newNameRenamer(renames)
	}
	var out []FlattenedEquation
	for _, eq := range b.equations {
		repeated := instances[lhsDependentVar(eq.LHS)] != nil || exprHasVarPlaceholder(eq.LHS) || exprHasVarPlaceholder(eq.RHS)
		if !repeated && len(read) > 0 {
			for name := range namesRead(eq.LHS, eq.RHS) {
				repeated = repeated || read[name] != ""
			}
		}
		if !repeated {
			out = append(out, eq)
			continue
		}
		// Each clone keeps B's contributions, and so B's component as their origin.
		placeholder := im.declaredAt(eq.SourceSystem)
		for k, walk := range walks {
			lhs, _, err := frames[k].lift(eq.LHS, eq.RHS, placeholder)
			if err != nil {
				return nil, err
			}
			out = append(out, mapContributions(eq, func(expr Expression) Expression {
				_, rhs, failed := frames[k].lift(eq.LHS, expr, placeholder)
				if failed != nil {
					err = failed
				}
				return walk.apply(rhs)
			}, walk.apply(lhs)))
			if err != nil {
				return nil, err
			}
		}
	}
	b.equations = out
	if len(states) == 1 {
		for _, name := range single {
			declared, err := frames[0].declaration(b.stateVars.m[name])
			if err != nil {
				return nil, err
			}
			b.stateVars.m[name] = declared
		}
	}
	if len(made) == 0 {
		return nil, nil
	}
	var failed error
	expanded := func(table *varTable) *varTable {
		next := newVarTable()
		for _, v := range table.slice() {
			names := instances[v.Name]
			if names == nil {
				next.set(v)
			}
			for k, name := range names {
				instance, err := frames[k].declaration(v)
				if err != nil {
					failed = err
				}
				instance.Name = name
				instance.LB, instance.UB = walks[k].apply(v.LB), walks[k].apply(v.UB)
				next.set(instance)
			}
		}
		return next
	}
	b.stateVars, b.observed = expanded(b.stateVars), expanded(b.observed)
	if failed != nil {
		return nil, failed
	}
	var declared []string
	for _, name := range b.declaredUnknowns {
		if names := instances[name]; names != nil {
			declared = append(declared, names...)
		} else {
			declared = append(declared, name)
		}
	}
	b.declaredUnknowns = declared
	return made, nil
}

// renameInstances renames instances, or the authored names that stand for one,
// everywhere in the component tables.
func renameInstances(components map[string]*componentSystem, renames map[string]string) {
	if len(renames) == 0 {
		return
	}
	retargetMergedNames(components, renames)
	renamed := func(name string) string {
		if to, ok := renames[name]; ok {
			return to
		}
		return name
	}
	moved := func(table *varTable) *varTable {
		next := newVarTable()
		for _, v := range table.slice() {
			v.Name = renamed(v.Name)
			next.set(v)
		}
		return next
	}
	for _, comp := range components {
		comp.stateVars, comp.observed = moved(comp.stateVars), moved(comp.observed)
		var declared []string
		for _, name := range comp.declaredUnknowns {
			if name = renamed(name); !slices.Contains(declared, name) {
				declared = append(declared, name)
			}
		}
		comp.declaredUnknowns = declared
	}
}

// renameInstanceScopes renames the instance scope of each state that merged
// renames, so that it always carries the state's surviving name (esm-spec §6.4,
// point 2). It returns the instances' renames.
//
// Two states merged into one have one scope. Their instances of an unknown are
// then the same definition, and the first stands for both.
func (im intermediates) renameInstanceScopes(made []PlaceholderInstances, merged map[string]string) (map[string]string, error) {
	moved := map[string]string{}
	if len(merged) == 0 {
		return moved, nil
	}
	// Another operator model may already read an instance that is not made yet.
	pending := map[string]string{}
	for name := range im.repeated {
		if slices.ContainsFunc(made, func(p PlaceholderInstances) bool { return p.Name == name }) {
			continue
		}
		operator := scopeRoot(name)
		for state, survivor := range merged {
			pending[instanceName(name, operator, state)] = instanceName(name, operator, survivor)
		}
	}
	renameInstances(im.components, pending)
	for i, intermediate := range made {
		operator := scopeRoot(intermediate.Name)
		tail := strings.TrimPrefix(intermediate.Name, operator)
		kept := map[string]bool{}
		for _, instance := range intermediate.Instances {
			state := strings.TrimSuffix(strings.TrimPrefix(instance, operator+"."), tail)
			survivor, ok := merged[state]
			if !ok {
				kept[instance] = true
				continue
			}
			if err := im.refuseTakenScopeName(operator, scopeRoot(survivor), intermediate.Name); err != nil {
				return nil, err
			}
			moved[instance] = instanceName(intermediate.Name, operator, survivor)
		}
		var names []string
		for _, instance := range intermediate.Instances {
			name, ok := moved[instance]
			if !ok {
				name = instance
			} else if kept[name] {
				b := im.components[operator]
				b.equations = slices.DeleteFunc(slices.Clone(b.equations), func(eq FlattenedEquation) bool {
					return lhsDependentVar(eq.LHS) == instance
				})
			}
			kept[name] = true
			if !slices.Contains(names, name) {
				names = append(names, name)
			}
		}
		made[i].Instances = names
	}
	renameInstances(im.components, moved)
	return moved, nil
}

// apply expands and merges every `operator_compose` entry, in order. It returns
// the names that no longer exist, each with the name that stands for it, and
// the instances of the operator models' intermediates.
func (im intermediates) apply(composes []OperatorComposeCoupling, sizes map[string]int64) (map[string]string, []PlaceholderInstances, error) {
	for _, entry := range composes {
		if err := im.refuseTranslatedUnknown(entry); err != nil {
			return nil, nil, err
		}
	}
	// The authored intermediates and their instances, which no entry matches.
	unmatched := map[string]bool{}
	for operator, names := range im.dependent {
		for _, name := range names {
			unmatched[name] = im.components[operator].observed.has(name)
		}
	}
	renames := map[string]string{}
	expanded := map[string]bool{}
	var all []PlaceholderInstances
	for _, entry := range composes {
		made, err := im.expandOperatorComposePlaceholders(entry, expanded)
		if err != nil {
			return nil, nil, err
		}
		all = append(all, made...)
		for _, intermediate := range made {
			for _, name := range intermediate.Instances {
				unmatched[name] = true
			}
		}
		merged, err := applyOperatorCompose(im.components, entry, renames, sizes, unmatched)
		if err != nil {
			return nil, nil, err
		}
		composeRenames(renames, merged)
		moved, err := im.renameInstanceScopes(all, merged)
		if err != nil {
			return nil, nil, err
		}
		for _, name := range moved {
			unmatched[name] = true
		}
		composeRenames(renames, moved)
	}
	// What no entry found a state for exists zero times. It goes only now: until
	// here it takes part in the matching, whose report names `_var`, and a later
	// entry may still find it a state.
	for _, entry := range composes {
		a, aok := im.components[entry.Systems[0]]
		b, bok := im.components[entry.Systems[1]]
		if !aok || !bok || expanded[b.name] {
			continue
		}
		expanded[b.name] = true
		made, err := im.expandOntoStates(a, b, nil)
		if err != nil {
			return nil, nil, err
		}
		all = append(all, made...)
	}
	// The authored name names the instance when there is exactly one.
	only := map[string]string{}
	for _, intermediate := range all {
		if len(intermediate.Instances) == 1 {
			only[intermediate.Name] = intermediate.Instances[0]
		}
	}
	renameInstances(im.components, only)
	composeRenames(renames, only)
	return renames, all, nil
}

// refuseAmbiguous refuses reader when names holds the authored name of an
// intermediate with several instances.
func (m *FlattenMetadata) refuseAmbiguous(names map[string]bool, reader string) error {
	for _, intermediate := range m.PlaceholderInstances {
		if len(intermediate.Instances) > 1 && names[intermediate.Name] {
			return &PlaceholderInstanceAmbiguousError{
				Name: intermediate.Name, Instances: intermediate.Instances, Reader: reader}
		}
	}
	return nil
}

// refuseNotRepeated is refuseAmbiguous for an event or an update rule of the
// component at owner, whose names may still be local to it. One of the operator
// model itself is refused as not repeated (esm-spec §6.4, point 7).
func (m *FlattenMetadata) refuseNotRepeated(names map[string]bool, owner, reader string) error {
	for _, intermediate := range m.PlaceholderInstances {
		if len(intermediate.Instances) < 2 || scopeRoot(intermediate.Name) != scopeRoot(owner) {
			continue
		}
		local, below := strings.CutPrefix(intermediate.Name, owner+".")
		if names[intermediate.Name] || (below && names[local]) {
			return &PlaceholderUnknownNotRepeatedError{Message: fmt.Sprintf(
				"%s of '%s' reads or sets '%s', which has one instance per matched state, and the operator "+
					"model's events and update handlers are not repeated (esm-spec §6.4). Name one instance: %s.",
				reader, owner, intermediate.Name, strings.Join(intermediate.Instances, ", "))}
		}
	}
	return m.refuseAmbiguous(names, reader)
}

// refuseUnknownInstance refuses reader when names holds a name in an instance
// scope that is no instance, or the authored name of an intermediate without
// one (esm-spec §6.4, point 5).
func (m *FlattenMetadata) refuseUnknownInstance(names map[string]bool, im intermediates, reader string) error {
	for _, name := range sortedKeys(names) {
		if _, renamed := m.MergedVariableRenames[name]; renamed {
			continue
		}
		if !im.inInstanceScope(name) && !im.absent[name] {
			continue
		}
		if !slices.ContainsFunc(m.PlaceholderInstances, func(p PlaceholderInstances) bool {
			return slices.Contains(p.Instances, name)
		}) {
			return unresolvedInstanceError(name, reader)
		}
	}
	return nil
}

// checkReferences refuses a reference that gives the authored name of an
// intermediate with several instances, or a name in an instance scope that is
// no instance (esm-spec §6.4, point 5), wherever it stands: an equation, a
// bound, a parameter's `update` or a coupling entry. Events are checked where
// they are namespaced (namespaceEvents).
func (im intermediates) checkReferences(order []string, coupling []CouplingEntry, m *FlattenMetadata) error {
	if len(m.PlaceholderInstances) == 0 {
		return nil
	}
	check := func(names map[string]bool, reader string) error {
		if err := m.refuseAmbiguous(names, reader); err != nil {
			return err
		}
		return m.refuseUnknownInstance(names, im, reader)
	}
	for _, sysName := range order {
		comp := im.components[sysName]
		for _, eq := range comp.equations {
			reader := fmt.Sprintf("a constraint of '%s'", eq.SourceSystem)
			if defined := lhsDependentVar(eq.LHS); defined != "" {
				reader = fmt.Sprintf("the equation for '%s' of '%s'", defined, eq.SourceSystem)
			}
			if err := check(namesRead(eq.LHS, eq.RHS), reader); err != nil {
				return err
			}
		}
		for _, table := range []*varTable{comp.stateVars, comp.observed, comp.parameters} {
			for _, v := range table.slice() {
				if err := check(namesRead(v.LB, v.UB), fmt.Sprintf("a bound of '%s'", v.Name)); err != nil {
					return err
				}
				for _, rule := range v.UpdateRules() {
					names := namesRead(rule.When, rule.Expression)
					if rule.From != nil {
						converted := namesRead(rule.From.UnitConversion)
						delete(converted, rule.From.FileVariable)
						maps.Copy(names, converted)
					}
					if rule.Handler != nil {
						// A handler's names stay as authored, local to the component.
						for _, name := range rule.Handler.ReadVars {
							names[name] = true
							names[v.SourceSystem+"."+name] = true
						}
					}
					reader := fmt.Sprintf("the update of '%s'", v.Name)
					if err := m.refuseNotRepeated(names, v.SourceSystem, reader); err != nil {
						return err
					}
					if err := m.refuseUnknownInstance(names, im, reader); err != nil {
						return err
					}
				}
			}
		}
	}
	for i, entry := range coupling {
		if im.applied[i] {
			continue
		}
		var names map[string]bool
		reader := fmt.Sprintf("coupling[%d]", i)
		switch c := entry.(type) {
		case VariableMapCoupling:
			names = namesRead(c.From, c.To)
			if c.TransformIsExpression() {
				addNamesRead(c.Transform, names)
			}
			for _, end := range [][2]string{{"from", c.From}, {"to", c.To}} {
				if m.refuseUnknownInstance(namesRead(end[1]), im, reader) != nil {
					return &variableMapUnresolvedEndpointError{From: c.From, To: c.To, Side: end[0], Endpoint: end[1]}
				}
			}
		case CouplingCouple:
			names = map[string]bool{}
			for _, eq := range c.Connector.Equations {
				maps.Copy(names, namesRead(eq.From, eq.To, eq.Expression))
			}
		}
		if err := check(names, reader); err != nil {
			return err
		}
	}
	return nil
}

// checkEvent is checkReferences for the event reader of the component at owner,
// which gives names; scope maps those that are local to flattened ones.
func (im intermediates) checkEvent(m *FlattenMetadata, names map[string]bool, scope map[string]Expression, owner, reader string) error {
	if len(m.PlaceholderInstances) == 0 {
		return nil
	}
	if err := m.refuseNotRepeated(names, owner, reader); err != nil {
		return err
	}
	flattened := map[string]bool{}
	for name := range names {
		if to, ok := scope[name].(string); ok {
			name = to
		}
		flattened[name] = true
	}
	return m.refuseUnknownInstance(flattened, im, reader)
}

// instanceDeclaration is the authored name of the intermediate that ref can
// name an instance of, or "": the intermediate of an operator model, in the
// scope of an ODE state of a component that an `operator_compose` entry names.
//
// Which instances exist depends on what the entries merge, and flatten refuses
// a reference to one that does not (checkReferences); a check of the document as
// written resolves the name to the authored declaration.
func instanceDeclaration(file *ESMFile, ref string) string {
	parts := strings.Split(ref, ".")
	if file == nil || len(parts) < 4 {
		return ""
	}
	operator, head := parts[0], parts[1]
	if _, ok := file.Models[operator]; !ok || localSubsystemHead(file, operator, head) {
		return ""
	}
	coupling, err := expandCouplingImports(file, CouplingImportOptions{})
	if err != nil {
		coupling = file.Coupling // the check of the import itself reports it
	}
	applied, composed := false, false
	var composes []OperatorComposeCoupling
	for _, entry := range coupling {
		if c, ok := entry.(OperatorComposeCoupling); ok {
			composes = append(composes, c)
			applied = applied || c.Systems[1] == operator
			composed = composed || slices.Contains(c.Systems[:], head)
		}
	}
	if !applied || !composed {
		return ""
	}
	components, _, err := collectComponents(file)
	if err != nil || components[head] == nil {
		return "" // flatten reports the document's own error
	}
	states := placeholderTargets(components, components[head])
	b := components[operator]
	for _, name := range operatorModelsOf(file, components, composes).dependent[operator] {
		for _, x := range states {
			if b.observed.has(name) && instanceName(name, operator, x) == ref {
				return name
			}
		}
	}
	return ""
}
