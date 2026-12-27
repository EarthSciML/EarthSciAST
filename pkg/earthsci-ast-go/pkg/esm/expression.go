package esm

import (
	"encoding/json"
	"fmt"
	"math"
	"reflect"
	"slices"
	"strconv"
)

// EvaluationError is raised by the scalar evaluator when an expression cannot be
// evaluated. The Code field carries a stable diagnostic code — in particular
// `unlowered_operator` when a rewrite-target op (a spatial/RHS `D`, the
// `integral` sugar, or a user op) reaches evaluation without having been
// lowered to a stencil by a rewrite rule (esm-spec §4.2 / §9.6.8). The gate fires
// before evaluation, not at load: loading such a file stays permissive.
type EvaluationError struct {
	Code    string
	Message string
}

func (e *EvaluationError) Error() string {
	return fmt.Sprintf("[%s] %s", e.Code, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *EvaluationError) DiagnosticCode() string { return e.Code }

// leftHandLoopSymbols is the set of loop symbols an equation's left-hand side
// binds over the whole equation: those of a `faq` (`faq{k}(y[k]) ~ …`, or its
// `D` form). A bare `k` on the right-hand side is then the loop index, even when
// the component declares a `k` (esm-spec §4.3).
func leftHandLoopSymbols(lhs Expression) map[string]bool {
	if node, ok := asExprNode(lhs); ok && node.Op == "faq" {
		return expressionBoundNames(node, nil)
	}
	return nil
}

// inLeftHandFrame is the right-hand side rhs as an expression that stands by
// itself. In `faq{k}(y[k]) ~ 2*k` the left-hand side binds the `k` of `2*k`
// (leftHandLoopSymbols), so apart from its equation the right-hand side reads
// `faq{k}(2*k)`. One that reads no output symbol of the left-hand side is
// returned as it is.
func inLeftHandFrame(lhs, rhs Expression) Expression {
	node, ok := asExprNode(lhs)
	if !ok || node.Op != "faq" {
		return rhs
	}
	read := map[string]bool{}
	collectUnboundNames(rhs, nil, read)
	ranges := map[string]any{}
	reads := false
	for _, s := range node.OutputIdx {
		name, ok := s.(string)
		if !ok {
			continue
		}
		reads = reads || read[name]
		if r, ok := node.Ranges[name]; ok {
			ranges[name] = r
		}
	}
	if !reads {
		return rhs
	}
	return ExprNode{Op: "faq", Args: []any{}, OutputIdx: slices.Clone(node.OutputIdx), Ranges: ranges, Expr: rhs}
}

// atLeftHandCell undoes inLeftHandFrame: the value at one cell that lhs writes,
// whose arrays align with those cells (esm-spec §6.3.1).
func atLeftHandCell(lhs, rhs Expression) Expression {
	left, isNode := asExprNode(lhs)
	right, isFrame := asExprNode(rhs)
	if !isNode || !isFrame || left.Op != opAggregate || right.Op != opAggregate ||
		right.Filter != nil || len(right.Join) > 0 || right.Key != nil ||
		!reflect.DeepEqual(left.OutputIdx, right.OutputIdx) || !reflect.DeepEqual(left.Ranges, right.Ranges) {
		return rhs
	}
	return right.Expr
}

// FreeVariables returns the set of all variable names that appear in an
// expression, including those reachable ONLY through a sidecar (non-`args`)
// field — an aggregate's `expr`/`filter`/`key`/`join`, an integral's
// `lower`/`upper`, a makearray's `values`, an
// apply_operator's `bindings`, … The walk is the shared
// field-preserving one (mapExprChildren), so a name can never again hide from
// it in a field the walker was not taught about (audit G1 — and G2, where a
// false-negative Contains made the DAE contract delete a still-referenced
// equation).
func FreeVariables(expr Expression) map[string]bool {
	variables := make(map[string]bool)
	collectVariables(expr, variables)
	return variables
}

// collectVariables recursively collects variable names from an expression.
func collectVariables(expr Expression, variables map[string]bool) {
	if s, ok := expr.(string); ok {
		variables[s] = true
		return
	}
	node, ok := asExprNode(expr)
	if !ok {
		// Numeric / boolean / nil leaves, and non-operator objects, contribute
		// no variables. A raw []interface{} (a nested literal list in a sidecar)
		// is descended so a reference inside it is still seen.
		if list, isList := expr.([]any); isList {
			for _, el := range list {
				collectVariables(el, variables)
			}
		}
		return
	}

	// Every child Expression, in every expression-bearing field.
	_, _ = mapExprChildren(node, func(child Expression) (Expression, error) {
		collectVariables(child, variables)
		return child, nil
	})

	// The variable-NAME slots a node carries outside `args`.
	if node.Wrt != nil {
		variables[*node.Wrt] = true
	}
	if node.Dim != nil {
		variables[*node.Dim] = true
	}
}

// Contains checks if a specific variable appears anywhere in an expression.
func Contains(expr Expression, varName string) bool {
	variables := FreeVariables(expr)
	return variables[varName]
}

// Simplify performs constant folding and basic algebraic simplification.
//
// A typed-nil *ExprNode is returned unchanged rather than dereferenced (audit
// no audit ID; found while fixing G3), matching Substitute/asExprNode.
func Simplify(expr Expression) Expression {
	if node, ok := asExprNode(expr); ok {
		return simplifyExprNode(node)
	}
	return expr
}

// simplifyExprNode performs simplification on an expression node.
//
// Children are recursively simplified through the shared field-preserving
// walker so a non-arithmetic node (integral, aggregate, …) keeps EVERY field —
// the old rebuild copied only Op/Args/Wrt/Dim and silently stripped
// Var/Lower/Upper/…
func simplifyExprNode(node ExprNode) Expression {
	simplified, _ := mapExprChildren(node, func(child Expression) (Expression, error) {
		return Simplify(child), nil
	})

	switch node.Op {
	case "+":
		return simplifyAddition(simplified)
	case "-":
		return simplifySubtraction(simplified)
	case "*":
		return simplifyMultiplication(simplified)
	case "/":
		return simplifyDivision(simplified)
	case "^":
		return simplifyExponentiation(simplified)
	default:
		if result, done := foldConstants(simplified); done {
			return result
		}
		return simplified
	}
}

// simplifyAddition handles addition simplification
func simplifyAddition(node ExprNode) Expression {
	if result, done := foldConstants(node); done {
		return result
	}

	// Filter out zeros and collect non-zero terms
	nonZeroArgs := make([]any, 0, len(node.Args))
	for _, arg := range node.Args {
		if !isZero(arg) {
			nonZeroArgs = append(nonZeroArgs, arg)
		}
	}

	switch len(nonZeroArgs) {
	case 0:
		return 0.0
	case 1:
		return nonZeroArgs[0]
	default:
		return ExprNode{Op: "+", Args: nonZeroArgs}
	}
}

// simplifySubtraction handles subtraction simplification
func simplifySubtraction(node ExprNode) Expression {
	if len(node.Args) == 1 {
		// Unary minus
		if isZero(node.Args[0]) {
			return 0.0
		}
		return node
	}

	if result, done := foldConstants(node); done {
		return result
	}
	// x - 0 = x
	if len(node.Args) == 2 && isZero(node.Args[1]) {
		return node.Args[0]
	}

	return node
}

// simplifyMultiplication handles multiplication simplification
func simplifyMultiplication(node ExprNode) Expression {
	if result, done := foldConstants(node); done {
		return result
	}

	// Check for zeros - if any argument is zero, result is zero
	for _, arg := range node.Args {
		if isZero(arg) {
			return 0.0
		}
	}

	// Filter out ones
	nonOneArgs := make([]any, 0, len(node.Args))
	for _, arg := range node.Args {
		if !isOne(arg) {
			nonOneArgs = append(nonOneArgs, arg)
		}
	}

	switch len(nonOneArgs) {
	case 0:
		return 1.0
	case 1:
		return nonOneArgs[0]
	default:
		return ExprNode{Op: "*", Args: nonOneArgs}
	}
}

// simplifyDivision handles division simplification
func simplifyDivision(node ExprNode) Expression {
	if len(node.Args) != 2 {
		return node
	}

	if result, done := foldConstants(node); done {
		return result
	}

	// 0 / x = 0 (for x != 0)
	if isZero(node.Args[0]) && !isZero(node.Args[1]) {
		return 0.0
	}

	// x / 1 = x
	if isOne(node.Args[1]) {
		return node.Args[0]
	}

	return node
}

// simplifyExponentiation handles exponentiation simplification
func simplifyExponentiation(node ExprNode) Expression {
	if len(node.Args) != 2 {
		return node
	}

	if result, done := foldConstants(node); done {
		return result
	}

	base := node.Args[0]
	exponent := node.Args[1]

	// x^0 = 1
	if isZero(exponent) {
		return 1.0
	}

	// x^1 = x
	if isOne(exponent) {
		return base
	}

	// 1^x = 1
	if isOne(base) {
		return 1.0
	}

	// 0^x = 0 (for x > 0)
	if isZero(base) && isPositive(exponent) {
		return 0.0
	}

	return node
}

// arithOp describes a numeric operator: its inclusive arity bounds and a pure
// reduction over already-evaluated float64 arguments. The SAME table drives
// both the scalar evaluator (evaluateExprNode) and constant folding
// (foldConstants), so the two can never again disagree on which ops exist,
// their arity, or how they reduce. maxArgs < 0 means unbounded (n-ary).
//
// A pole, an overflow or an operand outside a function's domain gives the IEEE
// 754 / C99 Annex F value (`1/0` is +Inf, `log(0)` is -Inf, `log(-1)` and
// `sqrt(-1)` are NaN; esm-spec §4.2), never an error. apply returns an error
// only for an operator-specific refusal; folding treats ANY apply error or an
// arity mismatch as "cannot fold" and keeps a non-finite result unfolded.
type arithOp struct {
	minArgs, maxArgs int
	apply            func(args []float64) (float64, error)
}

func (op arithOp) arityOK(n int) bool {
	return n >= op.minArgs && (op.maxArgs < 0 || n <= op.maxArgs)
}

// arityDesc renders an op's arity bounds for evaluator error messages.
func arityDesc(op arithOp) string {
	switch {
	case op.maxArgs < 0:
		return fmt.Sprintf("at least %d", op.minArgs)
	case op.minArgs == op.maxArgs:
		return strconv.Itoa(op.minArgs)
	default:
		return fmt.Sprintf("%d to %d", op.minArgs, op.maxArgs)
	}
}

// unaryMath wraps a total 1-argument math function as an arithOp.
func unaryMath(fn func(float64) float64) arithOp {
	return arithOp{1, 1, func(a []float64) (float64, error) { return fn(a[0]), nil }}
}

func powApply(a []float64) (float64, error) { return math.Pow(a[0], a[1]), nil }

// logApply is the natural logarithm, shared by the `log` and `ln` spellings.
func logApply(a []float64) (float64, error) { return libmLog(a[0]), nil }

// arithOpTable is the single source of truth for the scalar-evaluable /
// foldable operator set (esm-spec §4.2) AND for the arity of every SCALAR
// operator the format admits. Non-evaluable ops handled before argument
// evaluation (const/enum/D) are intentionally absent.
//
// The structural validator reads the bounds here through scalarOpArity
// (op_registry.go) to decide whether a `broadcast` node's `fn`/`args` pair is
// legal (esm-spec §4.3.4), so the evaluator and validate() cannot disagree about
// how many operands an operator takes. The arities below are therefore the
// SPEC's, not a lenient superset: `+`/`*` are n-ary from ONE operand (`+(x)` is
// `x`), `and`/`or` from two, `min`/`max` from two ("Conforming bindings MUST
// reject `min`/`max` nodes with fewer than two arguments", §4.2).
var arithOpTable = map[string]arithOp{
	"+": {1, -1, func(a []float64) (float64, error) {
		// The left fold over args in the order written, seeded with the
		// first operand (esm-spec §4.2): a 0.0 seed would turn -0.0 into 0.0.
		s := a[0]
		for _, x := range a[1:] {
			s += x
		}
		return s, nil
	}},
	"*": {1, -1, func(a []float64) (float64, error) {
		p := a[0]
		for _, x := range a[1:] {
			p *= x
		}
		return p, nil
	}},
	// `neg` is the DEPRECATED word spelling of unary `-` (esm-spec §4.2
	// "Deprecated ops"). The loader rewrites it to `-` (deprecated_ops.go) and
	// the canonicalizer never emits it; it is evaluated here only for an
	// expression built in code.
	"neg": {1, 1, func(a []float64) (float64, error) { return -a[0], nil }},
	// One operand is negation; two or more are the left fold of binary
	// subtraction in the order written (esm-spec §4.2).
	"-": {1, -1, func(a []float64) (float64, error) {
		if len(a) == 1 {
			return -a[0], nil
		}
		d := a[0]
		for _, x := range a[1:] {
			d -= x
		}
		return d, nil
	}},
	// IEEE binary64 division: a zero denominator gives ±Inf or NaN, never an
	// error (esm-spec §4.2, §11.3.1, CONFORMANCE_SPEC §5.5).
	"/":     {2, 2, func(a []float64) (float64, error) { return a[0] / a[1], nil }},
	"^":     {2, 2, powApply},
	"pow":   {2, 2, powApply}, // deprecated §4.2 word spelling of ^; the loader rewrites it
	"**":    {2, 2, powApply}, // evaluator leniency for ^; not a format operator
	"exp":   unaryMath(libmExp),
	"log":   {1, 1, logApply},
	"log10": unaryMath(libmLog10),
	"sqrt":  unaryMath(math.Sqrt),
	"abs":   unaryMath(math.Abs),
	"sin":   unaryMath(math.Sin),
	"cos":   unaryMath(math.Cos),
	"tan":   unaryMath(math.Tan),
	"asin":  unaryMath(math.Asin),
	"acos":  unaryMath(math.Acos),
	"atan":  unaryMath(math.Atan),
	"atan2": {2, 2, func(a []float64) (float64, error) { return libmAtan2(a[0], a[1]), nil }},
	"sinh":  unaryMath(math.Sinh),
	"cosh":  unaryMath(math.Cosh),
	"tanh":  unaryMath(math.Tanh),
	"asinh": unaryMath(math.Asinh),
	"acosh": unaryMath(math.Acosh),
	"atanh": unaryMath(math.Atanh),
	// Γ(x) and ln|Γ(x)| (esm-spec §4.2). `math.Lgamma` returns (log|Γ|, sign);
	// the format's `loggamma` is the log-of-absolute-value, so the first
	// return is the value.
	"gamma": unaryMath(math.Gamma),
	"loggamma": {1, 1, func(a []float64) (float64, error) {
		lg, _ := math.Lgamma(a[0])
		return lg, nil
	}},
	// erf(x) / erfc(x) (esm-spec §4.2): Go's math package carries both, and
	// both are defined for every real argument (no poles).
	"erf":  unaryMath(math.Erf),
	"erfc": unaryMath(math.Erfc),
	"sign": {1, 1, func(a []float64) (float64, error) {
		switch {
		case a[0] > 0:
			return 1, nil
		case a[0] < 0:
			return -1, nil
		}
		// A zero keeps its sign and NaN stays NaN (esm-spec §4.2).
		return a[0], nil
	}},
	"min": {2, -1, func(a []float64) (float64, error) {
		r := a[0]
		for _, x := range a[1:] {
			r = min(r, x)
		}
		return r, nil
	}},
	"max": {2, -1, func(a []float64) (float64, error) {
		r := a[0]
		for _, x := range a[1:] {
			r = max(r, x)
		}
		return r, nil
	}},
	"floor": unaryMath(math.Floor),
	"ceil":  unaryMath(math.Ceil),

	// ---- comparison / boolean tier (esm-spec §4.2 closed evaluable core) ----
	//
	// Booleans are encoded in the float domain the scalar evaluator speaks:
	// TRUE is 1.0, FALSE is 0.0, and any non-zero input counts as true —
	// the same encoding TS's op-registry uses, so a trigger condition
	// evaluates identically across the two bindings.
	//
	// `and`, `or` and `ifelse` also appear here so they FOLD (all-literal
	// arguments) and so their arity is declared in one place; the EVALUATOR
	// intercepts them before argument evaluation to keep them lazy (see
	// evaluateExprNode / evalLazyOp). Folding is unaffected by laziness: it
	// only fires when every argument is already a literal.
	">":  cmpOp(func(a, b float64) bool { return a > b }),
	"<":  cmpOp(func(a, b float64) bool { return a < b }),
	">=": cmpOp(func(a, b float64) bool { return a >= b }),
	"<=": cmpOp(func(a, b float64) bool { return a <= b }),
	"==": cmpOp(func(a, b float64) bool { return a == b }),
	"!=": cmpOp(func(a, b float64) bool { return a != b }),
	"not": {1, 1, func(a []float64) (float64, error) {
		return boolValue(a[0] == 0), nil
	}},
	"and": {2, -1, func(a []float64) (float64, error) {
		for _, x := range a {
			if x == 0 {
				return 0, nil
			}
		}
		return 1, nil
	}},
	"or": {2, -1, func(a []float64) (float64, error) {
		for _, x := range a {
			if x != 0 {
				return 1, nil
			}
		}
		return 0, nil
	}},
	"ifelse": {3, 3, func(a []float64) (float64, error) {
		if a[0] != 0 {
			return a[1], nil
		}
		return a[2], nil
	}},
	"true":  {0, 0, func([]float64) (float64, error) { return 1, nil }},
	"false": {0, 0, func([]float64) (float64, error) { return 0, nil }},

	// Pre(x) — the pre-event value of x (esm-spec §4.2). The scalar evaluator
	// carries a single bindings map with no event history, so it passes the
	// argument through unchanged, matching the Rust interpreter
	// (simulate.rs: `"Pre" => v(0)`). This keeps an event affect such as
	// `max(0, Pre(u))` evaluable instead of erroring out.
	"Pre": {1, 1, func(a []float64) (float64, error) { return a[0], nil }},
}

// boolValue is the float encoding of a boolean in the scalar evaluator: 1.0 for
// true, 0.0 for false.
func boolValue(b bool) float64 {
	if b {
		return 1
	}
	return 0
}

// cmpOp wraps a binary float comparison as a 2-ary arithOp returning 1.0/0.0.
func cmpOp(fn func(a, b float64) bool) arithOp {
	return arithOp{2, 2, func(a []float64) (float64, error) { return boolValue(fn(a[0], a[1])), nil }}
}

// lazyOps are the closed-core operators whose arguments MUST NOT all be
// evaluated: evaluating the untaken branch of an `ifelse`, or the operand an
// `and`/`or` already short-circuits past, would surface a domain error the
// expression deliberately guards against — `ifelse(x > 0, log(x), 0)` at
// x = -1 must return 0, not raise. evaluateExprNode dispatches these through
// evalLazyOp BEFORE the eager argument loop. (Their entries in arithOpTable
// still supply arity bounds and the folding body, which only ever sees literal
// arguments and so cannot raise.)
var lazyOps = map[string]struct{}{
	"ifelse": {}, "and": {}, "or": {},
}

// evalLazyOp evaluates a short-circuiting operator, evaluating only the
// arguments its semantics actually demand.
func evalLazyOp(node ExprNode, lookup variableLookup) (float64, error) {
	op := arithOpTable[node.Op]
	if !op.arityOK(len(node.Args)) {
		return 0, fmt.Errorf("%s: got %d argument(s), expected %s", node.Op, len(node.Args), arityDesc(op))
	}
	switch node.Op {
	case "ifelse":
		cond, err := evaluateExpr(node.Args[0], lookup)
		if err != nil {
			return 0, err
		}
		if cond != 0 {
			return evaluateExpr(node.Args[1], lookup)
		}
		return evaluateExpr(node.Args[2], lookup)

	case "and":
		for _, arg := range node.Args {
			v, err := evaluateExpr(arg, lookup)
			if err != nil {
				return 0, err
			}
			if v == 0 {
				return 0, nil // short-circuit: later operands are never evaluated
			}
		}
		return 1, nil

	case "or":
		for _, arg := range node.Args {
			v, err := evaluateExpr(arg, lookup)
			if err != nil {
				return 0, err
			}
			if v != 0 {
				return 1, nil // short-circuit
			}
		}
		return 0, nil
	}
	return 0, fmt.Errorf("evalLazyOp: %s is not a lazy operator", node.Op)
}

// closedNonScalarOps are evaluable-core ops (esm-spec §4.2) that carry real
// semantics but no SCALAR evaluator in this binding — the array/query and
// value-invention tier. They are distinguished from the OPEN rewrite-target tier
// so that reaching one reports `unevaluable_operator` rather than the (wrong)
// `unlowered_operator`, which would tell an author to write a rewrite rule for an
// op that needs none (esm-spec §9.6.6).
var closedNonScalarOps = map[string]struct{}{
	"faq": {}, "makearray": {}, "index": {}, "broadcast": {}, "reshape": {},
	"transpose": {}, "concat": {}, "distinct": {},
	"apply_operator": {}, "ic": {},
}

// foldConstants folds numeric literals using arithOpTable. Its bool reports
// whether to stop simplifying this node. If evaluation returns a non-finite
// value, keep the node: JSON cannot encode the value, and identities like 0*x
// could erase it.
func foldConstants(node ExprNode) (Expression, bool) {
	op, ok := arithOpTable[node.Op]
	if !ok || !op.arityOK(len(node.Args)) {
		return node, false
	}
	nums := make([]float64, len(node.Args))
	for i, arg := range node.Args {
		f, isNum := toFloat64Strict(arg)
		if !isNum {
			return node, false
		}
		nums[i] = f
	}
	result, err := op.apply(nums)
	if err != nil {
		return node, false
	}
	if math.IsInf(result, 0) || math.IsNaN(result) {
		return node, true
	}
	return result, true
}

// Evaluate numerically evaluates an expression with variable bindings.
//
// A boolean leaf reduces to the evaluator's float encoding (1.0 / 0.0), so a
// literal predicate such as `and(true, false)` is evaluable. A typed-nil
// *ExprNode is reported as an error rather than dereferenced (no audit ID; found
// while fixing G3).
//
// The whole expression is walked BEFORE any of it is evaluated (esm-spec
// §9.6.6): an operator this evaluator cannot evaluate is refused up front with
// `unlowered_operator` or `unevaluable_operator`, including one sitting in an
// `ifelse` branch that evaluation would not have taken.
func Evaluate(expr Expression, bindings map[string]float64) (float64, error) {
	return evaluateIn(expr, bindings, nil)
}

// EvaluateWithLookup evaluates an expression like Evaluate, resolving variables
// through lookup only when evaluation reaches them.
func EvaluateWithLookup(expr Expression, lookup func(string) (float64, error)) (float64, error) {
	return evaluateWithLookupIn(expr, lookup, nil)
}

type variableLookup func(string) (float64, error)

// operatorScope is the definitions in scope of an evaluated expression: the
// registry (name → raw entry) and the declared shapes its `where` constraints
// read. It is read only to explain an `unlowered_operator` refusal (esm-spec
// §9.6.6); nil means no definition is in scope.
type operatorScope struct {
	registry map[string]any
	shapeEnv map[string][]string
}

// evaluateIn is Evaluate with the definitions in scope of expr, which an
// `unlowered_operator` refusal lists with the reason each was not eligible.
func evaluateIn(expr Expression, bindings map[string]float64, scope *operatorScope) (float64, error) {
	return evaluateWithLookupIn(expr, func(name string) (float64, error) {
		if value, exists := bindings[name]; exists {
			return value, nil
		}
		return 0, fmt.Errorf("unbound variable: %s", name)
	}, scope)
}

func evaluateWithLookupIn(expr Expression, lookup variableLookup, scope *operatorScope) (float64, error) {
	if err := checkEvaluableIn(expr, scope); err != nil {
		return 0, err
	}
	return evaluateExpr(expr, lookup)
}

// checkEvaluableIn returns the diagnostic for the first operator (pre-order)
// in expr that this scalar evaluator cannot evaluate, or nil; scope holds the
// definitions in scope of expr (nil for none). An op outside the §4.2
// evaluable core reports `unlowered_operator`; a core op with no rule here
// reports `unevaluable_operator`. It evaluates nothing.
func checkEvaluableIn(expr Expression, scope *operatorScope) error {
	node, ok := asExprNode(expr)
	if !ok {
		return nil
	}
	switch node.Op {
	case "const":
		// A literal: whether its value is scalar is checked when it is evaluated.
		return nil
	case "D":
		return unloweredDerivativeError(node)
	case "enum":
		return enumNotLoweredError()
	case "index":
		// Only the scalar read of a 1-D `const` literal has a rule here (see
		// constVectorIndex); every other `index` stays unevaluable.
		if _, ok := constVectorIndex(node); !ok {
			return unevaluableOpError(node)
		}
		return checkEvaluableIn(node.Args[1], scope)
	}
	_, lazy := lazyOps[node.Op]
	_, arith := arithOpTable[node.Op]
	if !lazy && !arith {
		return unevaluableOpErrorIn(node, scope)
	}
	for _, arg := range node.Args {
		if err := checkEvaluableIn(arg, scope); err != nil {
			return err
		}
	}
	return nil
}

// evaluateExpr is Evaluate without the up-front walk, for recursion inside an
// expression Evaluate has already walked.
func evaluateExpr(expr Expression, lookup variableLookup) (float64, error) {
	switch e := expr.(type) {
	case float64:
		return e, nil
	case int:
		return float64(e), nil
	case int64:
		return float64(e), nil
	case bool:
		return boolValue(e), nil
	case string:
		return lookup(e)
	}
	if node, ok := asExprNode(expr); ok {
		return evaluateExprNode(node, lookup)
	}
	return 0, fmt.Errorf("unknown expression type: %T", expr)
}

// evaluateExprNode evaluates an expression node
func evaluateExprNode(node ExprNode, lookup variableLookup) (float64, error) {
	// `const` carries an inline literal payload that the scalar-only fast path
	// below would reject (a `const` array is not a float). Handle it first.
	switch node.Op {
	case "const":
		f, ok := toFloat64(node.Value)
		if !ok {
			return 0, fmt.Errorf("const-op node has non-numeric value (%T): scalar evaluator cannot reduce", node.Value)
		}
		return f, nil
	case "enum":
		// `enum` MUST have been lowered to `const` at load time
		// (esm-spec §9.3). Reaching it here is a bug in the loader.
		return 0, enumNotLoweredError()
	case "index":
		return evaluateConstVectorIndex(node, lookup)
	case "D":
		// esm-spec §4.2 / §9.6.8: `D` is evaluable-core only in its STRUCTURAL
		// equation-LHS role. One reaching the evaluator is an unlowered
		// rewrite target (checkEvaluableIn refuses it before evaluation).
		return 0, unloweredDerivativeError(node)
	}

	// Short-circuiting core ops are dispatched BEFORE the eager argument loop:
	// evaluating the untaken branch would surface the very domain error the
	// expression guards against (esm-spec §4.2; `ifelse(x>0, log(x), 0)` at
	// x = -1 must return 0). Matches the Julia reference's lazy `_eval_node_op`.
	if _, lazy := lazyOps[node.Op]; lazy {
		return evalLazyOp(node, lookup)
	}

	op, ok := arithOpTable[node.Op]
	if !ok {
		return 0, unevaluableOpError(node)
	}

	// Evaluate all arguments, then apply the operation via the shared op-spec
	// table (the same table that drives constant folding, so the two never
	// diverge on op set / arity).
	args := make([]float64, len(node.Args))
	for i, arg := range node.Args {
		val, err := evaluateExpr(arg, lookup)
		if err != nil {
			return 0, err
		}
		args[i] = val
	}
	if !op.arityOK(len(args)) {
		return 0, fmt.Errorf("%s: got %d argument(s), expected %s", node.Op, len(args), arityDesc(op))
	}
	return op.apply(args)
}

// constVectorIndex recognizes the one `index` form the scalar evaluator reduces:
// `index(<const 1-D numeric array>, i)`, a single 1-based subscript into an
// inline literal (esm-spec §4.3.3). It returns the literal's entries.
func constVectorIndex(node ExprNode) ([]float64, bool) {
	if len(node.Args) != 2 {
		return nil, false
	}
	arr, ok := asExprNode(node.Args[0])
	if !ok || arr.Op != OpConst {
		return nil, false
	}
	var values []float64
	switch v := arr.Value.(type) {
	case []float64:
		values = v
	case []any:
		values = make([]float64, len(v))
		for i, e := range v {
			f, ok := toFloat64Strict(e)
			if !ok {
				if n, isNum := e.(json.Number); isNum {
					if g, err := n.Float64(); err == nil {
						values[i] = g
						continue
					}
				}
				return nil, false
			}
			values[i] = f
		}
	default:
		return nil, false
	}
	return values, true
}

// evaluateConstVectorIndex evaluates `index(<const 1-D array>, i)`. The
// subscript must be an integer in 1..N.
func evaluateConstVectorIndex(node ExprNode, lookup variableLookup) (float64, error) {
	values, ok := constVectorIndex(node)
	if !ok {
		return 0, unevaluableOpError(node)
	}
	sub, err := evaluateExpr(node.Args[1], lookup)
	if err != nil {
		return 0, err
	}
	if sub != math.Trunc(sub) || sub < 1 || sub > float64(len(values)) {
		return 0, fmt.Errorf("index: subscript %v is not an integer in 1..%d", sub, len(values))
	}
	return values[int(sub)-1], nil
}

// enumNotLoweredError reports an `enum` node reaching evaluation: an
// evaluable-core op whose only rule is its load-time lowering to `const`
// (esm-spec §9.3).
func enumNotLoweredError() error {
	return &EvaluationError{
		Code: CodeUnevaluableOperator,
		Message: "operator 'enum' is an evaluable-core op with no evaluation rule: it must be " +
			"lowered to `const` at load (esm-spec §9.3 / §9.6.6).",
	}
}

// unloweredDerivativeError reports a `D` outside its structural equation-LHS
// role: a spatial or right-hand-side derivative no discretization rule lowered.
func unloweredDerivativeError(node ExprNode) error {
	wrtDesc := ""
	if node.Wrt != nil {
		wrtDesc = fmt.Sprintf(" (wrt=%s)", *node.Wrt)
	}
	return &EvaluationError{
		Code: CodeUnloweredOperator,
		Message: fmt.Sprintf("unlowered derivative operator 'D'%s reached evaluation: a spatial or "+
			"right-hand-side `D` must be lowered to a stencil by a rewrite rule before evaluation "+
			"(esm-spec §4.2 / §9.6.8).", wrtDesc),
	}
}

// unevaluableOpError classifies an op that the scalar evaluator cannot reduce
// (esm-spec §4.2's two tiers):
//
//   - a CLOSED-core array/query op (faq, makearray, index, …) has real
//     semantics but no scalar evaluator in this binding (`unevaluable_operator`);
//   - ANY other identifier is OPEN-tier — a rewrite target (the `integral`
//     sugar, a user op such as `godunov_hamiltonian`) that a rewrite rule was
//     supposed to eliminate before evaluation. It gets the spec-pinned,
//     cross-binding `unlowered_operator` code — the same one the dedicated `D`
//     arm emits above — instead of an untyped "unknown operation". The message
//     names the call and lists each definition of the operator in scope with
//     why it was not eligible (esm-spec §9.6.6; explainUnresolvedCall).
func unevaluableOpError(node ExprNode) error {
	return unevaluableOpErrorIn(node, nil)
}

// unevaluableOpErrorIn is unevaluableOpError with the definitions in scope.
func unevaluableOpErrorIn(node ExprNode, scope *operatorScope) error {
	if _, closed := closedNonScalarOps[node.Op]; closed {
		return &EvaluationError{
			Code: CodeUnevaluableOperator,
			Message: fmt.Sprintf("operator '%s' is an evaluable-core op with no evaluation rule in the "+
				"scalar evaluator: an earlier pipeline stage (value invention, or a load-time lowering "+
				"pass) must eliminate it, or the document belongs to a runtime that evaluates it "+
				"(esm-spec §4.2 / §9.6.6).", node.Op),
		}
	}
	callText, why := "", ""
	if b, err := json.Marshal(node); err == nil {
		callText = " " + string(b)
		if call, err := decodeJSONView(b); err == nil {
			var reg map[string]any
			var shapes map[string][]string
			if scope != nil {
				reg, shapes = scope.registry, scope.shapeEnv
			}
			why = explainUnresolvedCall(call, reg, shapes)
		}
	}
	if why != "" {
		why = " (" + why + ")"
	}
	return &EvaluationError{
		Code: CodeUnloweredOperator,
		Message: fmt.Sprintf("unlowered call%s of the defined operator '%s'%s reached evaluation: it is "+
			"not a core operator, so a definition in scope must resolve it before evaluation "+
			"(esm-spec §4.2 / §9.6.8 / §9.6.12).", callText, node.Op, why),
	}
}

// Helper functions

// toFloat64 is the LENIENT numeric coercion: it converts the numeric Go types
// AND parses numeric strings (via strconv.ParseFloat, which also accepts
// "NaN"/"Inf"). It exists for `const`-value coercion, where an argument may
// legitimately arrive as a numeric string literal. It MUST NOT be used to test
// whether an expression is a numeric literal for Simplify/folding, because a
// bare string there is a variable reference, not a number — use
// toFloat64Strict instead.
func toFloat64(value any) (float64, bool) {
	switch v := value.(type) {
	case float64:
		return v, true
	case int:
		return float64(v), true
	case float32:
		return float64(v), true
	case int64:
		return float64(v), true
	case int32:
		return float64(v), true
	case string:
		if f, err := strconv.ParseFloat(v, 64); err == nil {
			return f, true
		}
		return 0, false
	default:
		return 0, false
	}
}

// toFloat64Strict is the STRICT numeric coercion: it accepts only the numeric
// Go types and never parses strings. Simplify/Evaluate identity predicates
// (isZero/isOne/isPositive) and constant folding use it so that a variable
// literally named "0" or "1" is treated as a symbol, never as the number it
// spells.
func toFloat64Strict(value any) (float64, bool) {
	switch v := value.(type) {
	case float64:
		return v, true
	case int:
		return float64(v), true
	case float32:
		return float64(v), true
	case int64:
		return float64(v), true
	case int32:
		return float64(v), true
	default:
		return 0, false
	}
}

// isZero checks if an expression represents the number zero
func isZero(expr any) bool {
	if num, ok := toFloat64Strict(expr); ok {
		return num == 0.0
	}
	return false
}

// isOne checks if an expression represents the number one
func isOne(expr any) bool {
	if num, ok := toFloat64Strict(expr); ok {
		return num == 1.0
	}
	return false
}

// isPositive checks if an expression represents a positive number
func isPositive(expr any) bool {
	if num, ok := toFloat64Strict(expr); ok {
		return num > 0.0
	}
	return false
}
