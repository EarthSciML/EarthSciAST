package esm

import (
	"encoding/json"
	"fmt"
	"math"
	"reflect"
	"strconv"
	"strings"
)

// canonicalFloat64String returns the DOCUMENT-serialization on-wire text form
// of f (CONFORMANCE_SPEC.md §5.5.3.1), used by canonicalizeForJSON for .esm
// serialization and the property-corpus round-trip driver.
//
// It applies §5.5.3.1 rule 1 (integral-float normalization): a float whose
// value is integral and fits int64 serializes as an INTEGER literal — no
// trailing ".0" — regardless of how it was spelled (0.0→"0", 9.0→"9",
// -696723.0→"-696723", 2.5e1→"25", ±0.0→"0"). The int64 round-trip test
// (int64(f) back to float64) is exact and also screens values outside int64
// range: a huge integral magnitude like 1e20 fails it and falls through to
// float rendering. All other values delegate to the shared §5.4.6 renderer
// (formatCanonicalFloatShared), so non-integral floats keep shortest-round-trip
// form and NaN/±Inf are rejected with an error wrapping ErrCanonicalNonFinite.
//
// This differs deliberately from the CanonicalJSON expression-equivalence form
// (formatCanonicalFloat / §5.4.6), which KEEPS the ".0" so 1.0 and 1 stay
// distinguishable for algebraic canonicalization (tests/conformance/canonical).
func canonicalFloat64String(f float64) (string, error) {
	if !math.IsNaN(f) && !math.IsInf(f, 0) && f == math.Trunc(f) {
		if i := int64(f); float64(i) == f {
			return strconv.FormatInt(i, 10), nil
		}
	}
	return formatCanonicalFloatShared(f)
}

var jsonMarshalerType = reflect.TypeOf((*json.Marshaler)(nil)).Elem()

var jsonNumberType = reflect.TypeOf(json.Number(""))

var variableBoundType = reflect.TypeOf((*VariableBound)(nil))

// canonicalizeForJSON walks v via reflection and returns a tree of Go
// primitives, []interface{}, and map[string]interface{} where every
// float encountered has been replaced with a json.Number holding its
// §5.4.6 canonical text form. Feeding the result to json.Marshal then
// yields output that satisfies the on-wire int/float disambiguation.
//
// Types implementing json.Marshaler (e.g. json.Number, json.RawMessage)
// are passed through untouched so that prior canonicalization inside
// interface{} slots is preserved.
func canonicalizeForJSON(v any) (any, error) {
	return canonicalWalk{}.value(reflect.ValueOf(v))
}

// canonicalWalk is the walk behind canonicalizeForJSON and jsonTree.
type canonicalWalk struct {
	// keepNonFinite keeps a NaN or infinite float as a float64 rather than
	// returning an error.
	keepNonFinite bool
	// marks gives each object that holds the expansion of an operator call the
	// call, as its text under templateOriginKey or its leafCalls under
	// leafCallsKey (saved_calls.go). The result is not a document.
	marks bool
	// raw is where the marks of the maps a load leaves undecoded are.
	raw markedMaps
	// Repeated operands of a marked expression share their argument slices.
	args map[argsKey]any
}

type argsKey struct {
	first  *any
	length int
}

// jsonTree is v as the same walk yields it, except that a non-finite float,
// which no JSON holds, stays a float64 instead of failing the walk. It is the
// in-memory tree of a typed value, not a value to serialize.
func jsonTree(v any) any {
	tree, _ := canonicalWalk{keepNonFinite: true}.value(reflect.ValueOf(v))
	return tree
}

func (w canonicalWalk) value(rv reflect.Value) (any, error) {
	if !rv.IsValid() {
		return nil, nil
	}

	// Preserve values that already marshal themselves (json.Number,
	// json.RawMessage). Check both value and addressable pointer receivers.
	if rv.Kind() != reflect.Invalid {
		t := rv.Type()
		// A bound writes itself, without marks.
		if w.marks && t == variableBoundType && !rv.IsNil() {
			b := rv.Interface().(*VariableBound)
			if _, isFloat := b.Number.(float64); isFloat {
				text, err := b.MarshalJSON()
				return json.Number(text), err
			}
			return w.value(reflect.ValueOf(boundExpression(b)))
		}
		// json.Number is NOT a json.Marshaler (encoding/json special-cases
		// it), and its Kind is String, so without this it would be re-emitted
		// as a JSON string: a raw numeric slot such as concat's `axis` would
		// round-trip 1 -> "1".
		if t == jsonNumberType {
			return rv.Interface(), nil
		}
		if t.Implements(jsonMarshalerType) {
			return rv.Interface(), nil
		}
		if rv.CanAddr() && reflect.PointerTo(t).Implements(jsonMarshalerType) {
			return rv.Addr().Interface(), nil
		}
	}

	switch rv.Kind() {
	case reflect.Pointer, reflect.Interface:
		if rv.IsNil() {
			return nil, nil
		}
		return w.value(rv.Elem())

	case reflect.Struct:
		if w.marks && w.args == nil {
			if node, ok := rv.Interface().(ExprNode); ok && node.origin != nil {
				w.args = make(map[argsKey]any)
			}
		}
		return w.object(rv)

	case reflect.Map:
		if rv.IsNil() {
			return nil, nil
		}
		result := make(map[string]any, rv.Len())
		iter := rv.MapRange()
		for iter.Next() {
			key := iter.Key()
			var ks string
			if key.Kind() == reflect.String {
				ks = key.String()
			} else {
				ks = fmt.Sprintf("%v", key.Interface())
			}
			val, err := w.value(iter.Value())
			if err != nil {
				return nil, err
			}
			result[ks] = val
		}
		if w.marks {
			w.markMap(result, rv)
			return result, checkReshapeDimensions(result)
		}
		return result, nil

	case reflect.Slice:
		if rv.IsNil() {
			return nil, nil
		}
		if w.args != nil {
			if args, ok := rv.Interface().([]any); ok && len(args) > 0 {
				key := argsKey{&args[0], len(args)}
				if known, ok := w.args[key]; ok {
					return known, nil
				}
				value, err := w.sequence(rv)
				w.args[key] = value
				return value, err
			}
		}
		return w.sequence(rv)

	case reflect.Array:
		return w.sequence(rv)

	case reflect.Float32, reflect.Float64:
		if f := rv.Float(); w.keepNonFinite && (math.IsNaN(f) || math.IsInf(f, 0)) {
			return f, nil
		}
		s, err := canonicalFloat64String(rv.Float())
		if err != nil {
			return nil, err
		}
		return json.Number(s), nil

	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return rv.Int(), nil

	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return rv.Uint(), nil

	case reflect.Bool:
		return rv.Bool(), nil

	case reflect.String:
		return rv.String(), nil
	}

	return rv.Interface(), nil
}

func (w canonicalWalk) sequence(rv reflect.Value) (any, error) {
	// []byte is a special case: encoding/json emits it as a base64 string.
	if rv.Type().Elem().Kind() == reflect.Uint8 {
		if rv.Kind() == reflect.Slice {
			return rv.Bytes(), nil
		}
		// Fixed-size [N]byte: copy into a slice so json.Marshal emits base64.
		b := make([]byte, rv.Len())
		for i := 0; i < rv.Len(); i++ {
			b[i] = byte(rv.Index(i).Uint())
		}
		return b, nil
	}
	result := make([]any, rv.Len())
	for i := 0; i < rv.Len(); i++ {
		val, err := w.value(rv.Index(i))
		if err != nil {
			return nil, err
		}
		result[i] = val
	}
	return result, nil
}

func (w canonicalWalk) object(rv reflect.Value) (any, error) {
	t := rv.Type()
	result := make(map[string]any, t.NumField())
	for i := 0; i < t.NumField(); i++ {
		field := t.Field(i)
		if !field.IsExported() {
			continue
		}
		name, omitempty, skip := parseJSONTag(field)
		if skip {
			continue
		}
		fv := rv.Field(i)
		if omitempty && isEmptyValue(fv) && !keepsEmptyContainer(field, fv) {
			continue
		}
		val, err := w.value(fv)
		if err != nil {
			return nil, err
		}
		result[name] = val
	}
	if holder, ok := rv.Interface().(expansionHolder); ok && w.marks {
		if err := checkReshapeDimensions(result); err != nil {
			return nil, err
		}
		origin, leaves := holder.expandedFrom()
		if origin != nil && origin.Call != "" {
			result[templateOriginKey] = origin.Call
		}
		if len(leaves) > 0 {
			result[leafCallsKey] = leaves
		}
	}
	return result, nil
}

// A binding can substitute an expression into a previously symbolic extent
// after schema validation. Check both typed nodes and raw subsystem maps.
func checkReshapeDimensions(node map[string]any) error {
	if node["op"] == "reshape" {
		dims, _ := node["shape"].([]any)
		for _, dim := range dims {
			if _, ok := dim.(map[string]any); ok {
				return fmt.Errorf("reshape dimensions must be integers or strings")
			}
		}
	}
	return nil
}

func parseJSONTag(field reflect.StructField) (name string, omitempty, skip bool) {
	tag := field.Tag.Get("json")
	if tag == "-" {
		return "", false, true
	}
	name = field.Name
	if tag == "" {
		return name, false, false
	}
	parts := strings.Split(tag, ",")
	if parts[0] != "" {
		name = parts[0]
	}
	for _, p := range parts[1:] {
		if p == "omitempty" {
			omitempty = true
		}
	}
	return name, omitempty, false
}

// keepsEmptyContainer reports whether a field tagged `esm:"keepempty"` holds an
// ALLOCATED but empty map/slice, which the canonical emitter must still write
// out (as `{}` / `[]`) even though `omitempty` would drop it.
//
// A handful of wire keys distinguish "absent" from "present but empty", and
// eliding them is a conformance bug, not a cosmetic one: a `faq` node
// with no free indices carries `"output_idx": []`, which esm-schema.json
// REQUIRES on every aggregate, and one with no `where` clause carries
// `"ranges": {}`, which the other language bindings emit. A nil field is still
// omitted, so nodes that never had the key keep their compact form.
func keepsEmptyContainer(field reflect.StructField, v reflect.Value) bool {
	if !strings.Contains(field.Tag.Get("esm"), "keepempty") {
		return false
	}
	switch v.Kind() {
	case reflect.Map, reflect.Slice:
		return !v.IsNil()
	}
	return false
}

// isEmptyValue mirrors encoding/json's isEmptyValue so omitempty behavior
// of the reflection walker matches json.Marshal exactly.
func isEmptyValue(v reflect.Value) bool {
	switch v.Kind() {
	case reflect.Array, reflect.Map, reflect.Slice, reflect.String:
		return v.Len() == 0
	case reflect.Bool:
		return !v.Bool()
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return v.Int() == 0
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64, reflect.Uintptr:
		return v.Uint() == 0
	case reflect.Float32, reflect.Float64:
		return v.Float() == 0
	case reflect.Interface, reflect.Pointer:
		return v.IsNil()
	}
	return false
}
