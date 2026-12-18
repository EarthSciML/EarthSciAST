// Command esm-scalar-difftest is the Go participant in the seeded
// differential tests (scripts/difftest/README.md).
//
// Go has no simulator. A static scalar observation is the value of an
// observed unknown at the assertion time, so this adapter answers it with the
// binding's public scalar evaluator: it evaluates the variable's defining
// equation (ObservedDefinition) with the sample time, parameter defaults, the
// test's parameter overrides, and the values of other observed unknowns it reads.
//
// Each stdin line is a JSON object with `document` and `requests`. Each
// stdout line holds `values` in request order, as decimal strings of the
// binary64 bits, or an `error` string. Shaped observations are refused with
// an error: the driver runs this participant in the scalar sweep only.
package main

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"strconv"

	"github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm"
)

const modelName = "Probe"

type request struct {
	Document json.RawMessage `json:"document"`
	Requests []struct {
		TestID       string `json:"test_id"`
		AssertionIdx int    `json:"assertion_idx"`
	} `json:"requests"`
}

type response struct {
	Values []string `json:"values,omitempty"`
	Error  string   `json:"error,omitempty"`
}

// probe holds one assertion's inputs and memoizes the observed values it reads.
type probe struct {
	model     *esm.Model
	overrides map[string]any
	values    map[string]float64
	visiting  map[string]bool
}

func (p *probe) value(name string) (float64, error) {
	if v, ok := p.values[name]; ok {
		return v, nil
	}
	variable, ok := p.model.Variables[name]
	if !ok {
		return 0, fmt.Errorf("unknown variable %q", name)
	}
	if variable.Shape != nil && len(*variable.Shape) > 0 {
		return 0, fmt.Errorf("variable %q is shaped; the Go binding evaluates only scalar observations", name)
	}
	var v float64
	var err error
	switch variable.Type {
	case esm.VarTypeParameter:
		literal, overridden := p.overrides[name]
		if !overridden {
			literal, overridden = p.overrides[modelName+"."+name]
		}
		if !overridden {
			literal = variable.Default
		}
		if literal == nil {
			return 0, fmt.Errorf("parameter %q has no value", name)
		}
		v, err = esm.Evaluate(literal, nil)
	case esm.VarTypeUnknown:
		rhs, defined := esm.ObservedDefinition(p.model, name)
		if !defined {
			return 0, fmt.Errorf("unknown %q is not an observed variable", name)
		}
		v, err = p.evaluate(name, rhs)
	default:
		return 0, fmt.Errorf("variable %q of type %q has no static value", name, variable.Type)
	}
	if err != nil {
		return 0, err
	}
	p.values[name] = v
	return v, nil
}

func (p *probe) evaluate(name string, expr esm.Expression) (float64, error) {
	if p.visiting[name] {
		return 0, fmt.Errorf("observed variable %q depends on itself", name)
	}
	p.visiting[name] = true
	defer delete(p.visiting, name)
	return esm.EvaluateWithLookup(expr, p.value)
}

func answer(line []byte) ([]string, error) {
	var req request
	if err := json.Unmarshal(line, &req); err != nil {
		return nil, fmt.Errorf("invalid request: %w", err)
	}
	file, err := esm.LoadString(string(req.Document))
	if err != nil {
		return nil, fmt.Errorf("load: %w", err)
	}
	model, ok := file.Models[modelName]
	if !ok {
		return nil, fmt.Errorf("document has no %s model", modelName)
	}
	independent := esm.DefaultIndepVar
	if file.Domain != nil && file.Domain.IndependentVariable != nil {
		independent = *file.Domain.IndependentVariable
	}
	values := make([]string, 0, len(req.Requests))
	for _, r := range req.Requests {
		var test *esm.Test
		for i := range model.Tests {
			if model.Tests[i].ID == r.TestID {
				test = &model.Tests[i]
			}
		}
		if test == nil || r.AssertionIdx < 1 || r.AssertionIdx > len(test.Assertions) {
			return nil, fmt.Errorf("missing %s assertion %q at index %d", modelName, r.TestID, r.AssertionIdx)
		}
		assertion := test.Assertions[r.AssertionIdx-1]
		if len(assertion.Coords) > 0 || assertion.Reduce != "" {
			return nil, errors.New("shaped observations are not evaluated by the Go binding")
		}
		p := &probe{
			model:     &model,
			overrides: test.ParameterOverrides,
			values:    map[string]float64{independent: assertion.Time},
			visiting:  map[string]bool{},
		}
		var v float64
		if assertion.Variable != "" {
			v, err = p.value(assertion.Variable)
		} else {
			v, err = p.evaluate("", assertion.Expression)
		}
		if err != nil {
			return nil, err
		}
		values = append(values, strconv.FormatUint(math.Float64bits(v), 10))
	}
	return values, nil
}

func main() {
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 1<<20), 1<<30)
	out := bufio.NewWriter(os.Stdout)
	encoder := json.NewEncoder(out)
	for scanner.Scan() {
		var resp response
		values, err := answer(scanner.Bytes())
		if err != nil {
			resp.Error = err.Error()
		} else {
			resp.Values = values
		}
		if err := encoder.Encode(resp); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		if err := out.Flush(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
	}
	if err := scanner.Err(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
