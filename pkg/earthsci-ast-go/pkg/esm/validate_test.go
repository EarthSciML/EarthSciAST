package esm

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestValidateTextIgnoresNilLoadOptions(t *testing.T) {
	const document = `{
		"esm": "1.0.0",
		"metadata": {"name": "nil load option"},
		"models": {"M": {"variables": {"x": {"type": "unknown"}}, "equations": [{"lhs": "x", "rhs": 1}]}}
	}`
	result := ValidateText(document, nil, WithBasePath(t.TempDir()), nil)
	if !result.IsValid {
		t.Fatalf("expected valid document with nil load options: %+v", result)
	}
}

func TestValidateValidModel(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {
						Type:    "unknown",
						Units:   strPtr("m"),
						Default: 0.0,
					},
					"y": {
						Type: "unknown",
					},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: float64(1.0),
					},
					{LHS: "y", RHS: "x"},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.True(t, result.Valid)
	assert.Empty(t, result.Messages)
}

func TestValidateModelWithUnknownVariable(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: "unknown_var", // This variable doesn't exist
					},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.False(t, result.Valid)
	assert.Len(t, result.Messages, 1)
	assert.Contains(t, result.Messages[0].Message, "Unknown variable 'TestModel.unknown_var'")
	assert.Equal(t, "error", result.Messages[0].Level)
}

// TestValidationPathsAreJSONPointer pins that structural-error Paths are emitted
// as RFC 6901 JSON Pointers (as SchemaError.Path and the shared invalid-fixture
// goldens are), not the legacy JSONPath-ish "$.models.x.equations[0]" dialect.
func TestValidationPathsAreJSONPointer(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "0.1.0",
		Metadata: Metadata{Name: "TestModel", Authors: []string{"Test Author"}},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{"x": {Type: "unknown"}},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
					RHS: "unknown_var",
				}},
			},
		},
	}

	result := ValidateStructuralWithCodes(esmFile)
	require.NotEmpty(t, result.StructuralErrors)
	for _, se := range result.StructuralErrors {
		assert.Truef(t, strings.HasPrefix(se.Path, "/"), "path %q must start with '/'", se.Path)
		assert.NotContainsf(t, se.Path, "$", "path %q must not use the '$' JSONPath root", se.Path)
		assert.NotContainsf(t, se.Path, "[", "path %q must use '/index', not '[index]'", se.Path)
		assert.Containsf(t, se.Path, "/models/TestModel", "path %q must locate the model", se.Path)
	}
}

// esm 1.0.0 retires `missing_observed_expr`: the variable `expression` field it
// named is gone, and an observed unknown is DEFINED BY AN EQUATION. An unknown
// with nothing defining it is therefore an unbalanced system, reported as
// `equation_count_mismatch` (esm-spec §4.9.4) — which is exactly what
// tests/invalid/unknown_without_equation.esm pins.
func TestValidateUnknownWithoutEquation(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "unknown"}, // no equation defines it
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: float64(1.0),
					},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.False(t, result.Valid)
	assert.Len(t, result.Messages, 1)
	assert.Contains(t, result.Messages[0].Message,
		"Number of equations (1) does not match number of unknowns (2)")
}

func TestValidateReactionSystem(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestReactions",
			Authors: []string{"Test Author"},
		},
		ReactionSystems: map[string]ReactionSystem{
			"TestReactions": {
				Species: map[string]Species{
					"A": {Units: strPtr("mol/mol")},
					"B": {Units: strPtr("mol/mol")},
				},
				Parameters: map[string]Parameter{
					"k": {Units: strPtr("1/s")},
				},
				Reactions: []Reaction{
					{
						ID:         "R1",
						Substrates: []SubstrateProduct{{Species: "A", Stoichiometry: 1}},
						Products:   []SubstrateProduct{{Species: "B", Stoichiometry: 1}},
						Rate:       "k",
					},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.True(t, result.Valid)
	assert.Empty(t, result.Messages)
}

// TestDuplicateSpeciesWarningBothTracks pins that a duplicated reaction species
// is surfaced as an advisory warning on BOTH validation surfaces (previously the
// coded track lacked it) and that the warning does NOT invalidate the document.
func TestDuplicateSpeciesWarningBothTracks(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "0.1.0",
		Metadata: Metadata{Name: "TestReactions", Authors: []string{"Test Author"}},
		ReactionSystems: map[string]ReactionSystem{
			"TestReactions": {
				Species:    map[string]Species{"A": {Units: strPtr("mol/mol")}, "B": {Units: strPtr("mol/mol")}},
				Parameters: map[string]Parameter{"k": {Units: strPtr("1/s")}},
				Reactions: []Reaction{{
					ID:         "R1",
					Substrates: []SubstrateProduct{{Species: "A", Stoichiometry: 1}, {Species: "A", Stoichiometry: 1}},
					Products:   []SubstrateProduct{{Species: "B", Stoichiometry: 1}},
					Rate:       "k",
				}},
			},
		},
	}

	// Coded surface: warning present, code stable, document still valid.
	coded := ValidateStructuralWithCodes(esmFile)
	assert.True(t, coded.Valid, "an advisory duplicate-species warning must not invalidate the document")
	var found *StructuralError
	for i := range coded.StructuralErrors {
		if coded.StructuralErrors[i].Code == CodeDuplicateReactionSpecies {
			found = &coded.StructuralErrors[i]
		}
	}
	require.NotNil(t, found, "coded track must surface the duplicate-species warning")
	assert.Equal(t, "warning", found.Level)
	assert.Equal(t, "/reaction_systems/TestReactions/reactions/0/substrates", found.Path)

	// Legacy surface: same finding rendered as a warning-level message.
	legacy := ValidateStructural(esmFile)
	assert.True(t, legacy.Valid)
	sawWarning := false
	for _, m := range legacy.Messages {
		if m.Level == "warning" && strings.Contains(m.Message, "appears multiple times") {
			sawWarning = true
		}
	}
	assert.True(t, sawWarning, "legacy track must still surface the duplicate-species warning")
}

func TestValidateReactionWithUnknownSpecies(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestReactions",
			Authors: []string{"Test Author"},
		},
		ReactionSystems: map[string]ReactionSystem{
			"TestReactions": {
				Species: map[string]Species{
					"A": {Units: strPtr("mol/mol")},
				},
				Parameters: map[string]Parameter{
					"k": {Units: strPtr("1/s")},
				},
				Reactions: []Reaction{
					{
						ID:         "R1",
						Substrates: []SubstrateProduct{{Species: "A", Stoichiometry: 1}},
						Products:   []SubstrateProduct{{Species: "UnknownSpecies", Stoichiometry: 1}},
						Rate:       "k",
					},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.False(t, result.Valid)
	assert.Len(t, result.Messages, 1)
	assert.Contains(t, result.Messages[0].Message, "Unknown species 'TestReactions.UnknownSpecies'")
}

func TestValidateComplexExpression(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "unknown"},
					"k": {Type: "parameter"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: ExprNode{
							Op: "*",
							Args: []any{
								"k",
								ExprNode{Op: "+", Args: []any{"x", "y"}},
							},
						},
					},
					{
						LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")},
						RHS: ExprNode{
							Op: "*",
							Args: []any{
								"k",
								ExprNode{Op: "-", Args: []any{"x", "y"}},
							},
						},
					},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.True(t, result.Valid)
	assert.Empty(t, result.Messages)
}

func TestValidateDiscreteEvent(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: float64(1.0),
					},
				},
				DiscreteEvents: []DiscreteEvent{
					{
						Trigger: DiscreteEventTrigger{
							Type:       "condition",
							Expression: ExprNode{Op: ">", Args: []any{"x", 10.0}},
						},
						Affects: []AffectEquation{
							{
								LHS: "x",
								RHS: float64(0.0),
							},
						},
					},
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.True(t, result.Valid)
	assert.Empty(t, result.Messages)
}

func TestValidateDataSources(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: float64(1.0),
					},
				},
			},
		},
		DataSources: map[string]DataSource{
			"TestSource": {
				Kind: "grid",
				Source: DataSourceLocation{
					URLTemplate: "https://example.com/{date:%Y%m%d}.nc",
				},
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.True(t, result.Valid)
	assert.Empty(t, result.Messages)
}

// A data source still owes `kind` and `source.url_template`. What it no longer
// owes is a `variables` map: from esm 1.0.0 a source declares no fields at all,
// so the three per-variable checks that used to sit beside these have no subject.
func TestValidateDataSourceMissingRequiredFields(t *testing.T) {
	esmFile := &ESMFile{
		ESM: "0.1.0",
		Metadata: Metadata{
			Name:    "TestModel",
			Authors: []string{"Test Author"},
		},
		Models: map[string]Model{
			"TestModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: float64(1.0),
					},
				},
			},
		},
		DataSources: map[string]DataSource{
			"BadSource": {
				// Missing Kind and Source.URLTemplate.
			},
		},
	}

	result := ValidateStructural(esmFile)
	assert.False(t, result.Valid)

	// Expect errors for the missing kind and url_template.
	errorCount := 0
	for _, msg := range result.Messages {
		if msg.Level == "error" {
			errorCount++
		}
	}

	assert.GreaterOrEqual(t, errorCount, 2)
}

// Equation-unknown balance is UNKNOWNS vs EQUATIONS (esm-spec §4.9.4), not ODE
// states vs time-derivative equations. Since esm 1.0.0 it is also the only thing
// it could be: `unknown` is the declared type, and ODE-state-ness is derived
// from the very equations being counted (§6.3.1).
//
// An equation is credited whichever LHS form it takes — a derivative, a bare
// variable, or an arbitrary EXPRESSION — so an algebraic system is balanced by
// the same rule as a differential one.
func TestValidateEquationUnknownBalance(t *testing.T) {
	tests := []struct {
		name          string
		model         Model
		expectedValid bool
		expectedError string
	}{
		{
			name: "one unknown, one differential equation",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
				},
			},
			expectedValid: true,
		},
		{
			name: "two unknowns, two differential equations",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "unknown"},
					"k": {Type: "parameter"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: ExprNode{Op: "*", Args: []any{"k", "y"}}},
					{LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")},
						RHS: ExprNode{Op: "*", Args: []any{"k", "x"}}},
				},
			},
			expectedValid: true,
		},
		{
			name: "an unknown with no defining equation is unbalanced",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "unknown"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
				},
			},
			expectedValid: false,
			expectedError: "Number of equations (1) does not match number of unknowns (2)",
		},
		{
			name: "more equations than unknowns is unbalanced",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"k": {Type: "parameter"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
					{LHS: ExprNode{Op: "D", Args: []any{"k"}, Wrt: strPtr("t")}, RHS: float64(2.0)},
				},
			},
			expectedValid: false,
			expectedError: "Number of equations (2) does not match number of unknowns (1)",
		},
		{
			name: "equations but no unknowns at all",
			model: Model{
				Variables: map[string]ModelVariable{
					"k": {Type: "parameter"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"k"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
				},
			},
			expectedValid: false,
			expectedError: "Number of equations (1) does not match number of unknowns (0)",
		},
		{
			name: "a bare-variable (observed) equation counts",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "unknown"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
					{LHS: "y", RHS: ExprNode{Op: "*", Args: []any{"x", 2.0}}},
				},
			},
			expectedValid: true,
		},
		{
			// The ISORROPIA shape: two unknowns determined by one bare-variable
			// equation and one EXPRESSION-LHS constraint. A checker that credits
			// only assignment-shaped LHSs reports "1 equation, 2 unknowns" and
			// rejects a perfectly balanced 2x2 system.
			name: "an expression-LHS algebraic constraint counts",
			model: Model{
				Variables: map[string]ModelVariable{
					"H":   {Type: "unknown"},
					"SO4": {Type: "unknown"},
					"Ksp": {Type: "parameter"},
				},
				Equations: []Equation{
					{LHS: "H", RHS: ExprNode{Op: "*", Args: []any{2.0, "SO4"}}},
					{LHS: ExprNode{Op: "*", Args: []any{"H", "H", "SO4"}}, RHS: "Ksp"},
				},
			},
			expectedValid: true,
		},
		{
			// An `ic` equation PRESCRIBES an initial value; it is not a
			// determining equation and must not inflate the count.
			name: "an ic equation does not count as an equation",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
					{LHS: ExprNode{Op: OpIC, Args: []any{"x"}}, RHS: float64(100.0)},
				},
			},
			expectedValid: true,
		},
		{
			// A Brownian noise source is a PARAMETER in 1.0.0, so it is not an
			// unknown and owes no equation — the balance is the ordinary one.
			name: "a wiener parameter is not an unknown",
			model: Model{
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"w": {Type: "parameter",
						Distribution: &Distribution{Kind: DistributionNormal, Mean: 0.0, Std: 1.0},
						Update:       ParameterUpdate{Kind: UpdateKindWiener}},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: ExprNode{Op: "*", Args: []any{"x", "w"}}},
				},
			},
			expectedValid: true,
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			esmFile := &ESMFile{
				ESM: "1.0.0",
				Metadata: Metadata{
					Name:    "TestModel",
					Authors: []string{"Test Author"},
				},
				Models: map[string]Model{
					"TestModel": tc.model,
				},
			}

			result := ValidateStructural(esmFile)
			assert.Equal(t, tc.expectedValid, result.Valid, "messages: %+v", result.Messages)
			if tc.expectedError != "" {
				found := false
				for _, msg := range result.Messages {
					if strings.Contains(msg.Message, tc.expectedError) {
						found = true
						break
					}
				}
				assert.True(t, found, "want %q among %+v", tc.expectedError, result.Messages)
			}
		})
	}
}

// `missing_equations_for` is the detail that preserves the discriminating power
// of the removed `missing_observed_expr`: it names exactly the unknowns that
// code used to name.
func TestEquationBalanceNamesUndefinedUnknowns(t *testing.T) {
	model := Model{
		Variables: map[string]ModelVariable{
			"x":     {Type: "unknown"},
			"y":     {Type: "unknown"},
			"total": {Type: "unknown"},
		},
		Equations: []Equation{
			{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
			{LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")}, RHS: float64(1.0)},
		},
	}
	s := &structuralScan{indep: DefaultIndepVar}
	s.validateEquationUnknownBalance("M", &model, "/models/M")
	require.Len(t, s.errors, 1)
	se := s.errors[0]
	assert.Equal(t, ErrorEquationCountMismatch, se.Code)
	assert.Equal(t, "/models/M", se.Path)
	assert.Equal(t, []string{"total", "x", "y"}, se.Details["unknowns"])
	assert.Equal(t, 2, se.Details["equations"])
	assert.Equal(t, []string{"total"}, se.Details["missing_equations_for"])
}

func TestValidateFileSpecCompliant(t *testing.T) {
	// Test the new spec-compliant ValidateFile function
	jsonStr := `{
		"esm": "0.1.0",
		"metadata": {
			"name": "Test",
			"authors": ["Test Author"]
		},
		"models": {
			"TestModel": {
				"variables": {
					"x": {"type": "unknown", "default": 0.0},
					"y": {"type": "unknown", "default": 0.0}
				},
				"equations": [
					{
						"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
						"rhs": "y"
					}
				]
			}
		}
	}`

	esmFile, err := LoadString(jsonStr)
	require.NoError(t, err)

	result := Validate(esmFile)

	// Check that result has the correct structure per spec
	assert.NotNil(t, result)
	assert.NotNil(t, result.SchemaErrors)
	assert.NotNil(t, result.StructuralErrors)
	assert.NotNil(t, result.UnitWarnings)

	// Schema should be valid
	assert.Empty(t, result.SchemaErrors, "No schema errors expected for valid JSON")

	// Should have structural error due to equation-unknown balance (2 state vars, 1 ODE equation)
	assert.NotEmpty(t, result.StructuralErrors, "Should have structural error for equation count mismatch")
	assert.False(t, result.IsValid, "Should be invalid due to structural errors")

	// Check that structural error has proper code
	if len(result.StructuralErrors) > 0 {
		foundEquationError := false
		for _, err := range result.StructuralErrors {
			if err.Code == ErrorEquationCountMismatch {
				foundEquationError = true
				assert.Contains(t, err.Message, "does not match number of unknowns")
			}
		}
		assert.True(t, foundEquationError, "Should have equation count mismatch error")
	}
}

func TestValidateFileValidModel(t *testing.T) {
	// Test with a properly balanced model
	jsonStr := `{
		"esm": "0.1.0",
		"metadata": {
			"name": "Test",
			"authors": ["Test Author"]
		},
		"models": {
			"TestModel": {
				"variables": {
					"x": {"type": "unknown", "default": 0.0},
					"k": {"type": "parameter", "default": 1.0}
				},
				"equations": [
					{
						"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
						"rhs": {"op": "*", "args": ["k", "x"]}
					}
				]
			}
		}
	}`

	esmFile, err := LoadString(jsonStr)
	require.NoError(t, err)

	result := Validate(esmFile)

	// Should be valid - 1 state variable, 1 ODE equation
	assert.Empty(t, result.SchemaErrors)
	assert.Empty(t, result.StructuralErrors)
	assert.True(t, result.IsValid)
}

// TestUndefinedVariableInAggregateBodyFlagged pins that a reference-checking walk
// descends the non-`args` child fields of an operator node. An undefined variable
// hidden in a `faq` `expr` body (a field the historical args-only walker
// never visited, so the document was silently accepted) is now reported as an
// ErrorUndefinedVariable at the aggregate's `/expr` sub-path.
func TestUndefinedVariableInAggregateBodyFlagged(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "0.8.0",
		Metadata: Metadata{Name: "AggBody", Authors: []string{"Test Author"}},
		IndexSets: map[string]IndexSet{
			"cells": {Kind: "interval"},
		},
		Models: map[string]Model{
			"AggBody": {
				Variables: map[string]ModelVariable{
					"total": {Type: "unknown"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"total"}, Wrt: strPtr("t")},
						// aggregate contracts over loop index `i` (bound via
						// ranges) but its body references an undeclared variable.
						RHS: ExprNode{
							Op:        "faq",
							Args:      []any{},
							OutputIdx: []any{},
							Ranges:    map[string]any{"i": map[string]any{"from": "cells"}},
							Expr:      "undefined_var",
						},
					},
				},
			},
		},
	}

	result := ValidateStructuralWithCodes(esmFile)

	var found *StructuralError
	for i := range result.StructuralErrors {
		if result.StructuralErrors[i].Code == ErrorUndefinedVariable {
			found = &result.StructuralErrors[i]
			break
		}
	}
	require.NotNil(t, found, "undefined variable in aggregate expr body must be flagged; got %+v", result.StructuralErrors)
	assert.Equal(t, "undefined_var", found.Details["variable"])
	// The reference is inside the aggregate body (`expr` sidecar), but the pointer
	// names the containing expression FIELD, not the leaf position: §7.1.2 carries
	// a reference-integrity defect at the equation `rhs`, and the shared corpus
	// (undefined_variable_in_faq_expr.esm) and TypeScript pin `/rhs`.
	assert.Equal(t, "/models/AggBody/equations/0/rhs", found.Path,
		"reference-integrity finding must point at the rhs field, not the aggregate-body leaf")
	assert.False(t, result.Valid)
}

// TestBoundLoopIndexInAggregateNotFlagged pins that a name introduced ONLY as a
// bound loop index — the `i` an aggregate contracts over and then uses via
// `index(u, i)` in its body — is treated as in-scope for the full-child descent
// and is NOT mis-reported as an undefined variable. Without bound-symbol
// filtering the deeper descent would false-flag `i`.
func TestBoundLoopIndexInAggregateNotFlagged(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "0.8.0",
		Metadata: Metadata{Name: "AggIdx", Authors: []string{"Test Author"}},
		IndexSets: map[string]IndexSet{
			"cells": {Kind: "interval"},
		},
		Models: map[string]Model{
			"AggIdx": {
				Variables: map[string]ModelVariable{
					"total": {Type: "unknown"},
					"u":     {Type: "parameter"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"total"}, Wrt: strPtr("t")},
						RHS: ExprNode{
							Op:        "faq",
							Args:      []any{},
							OutputIdx: []any{},
							Ranges:    map[string]any{"i": map[string]any{"from": "cells"}},
							// body references the array `u` at bound index `i`.
							Expr: ExprNode{Op: "index", Args: []any{"u", "i"}},
						},
					},
				},
			},
		},
	}

	result := ValidateStructuralWithCodes(esmFile)
	for _, se := range result.StructuralErrors {
		assert.NotEqualf(t, ErrorUndefinedVariable, se.Code,
			"bound loop index / declared array must not be flagged: %+v", se)
	}
	assert.True(t, result.Valid, "valid aggregate should pass: %+v", result.StructuralErrors)
}

// TestUnparseableUnitIsAHardError pins the units-severity policy for a declared
// unit string that denotes NO REAL UNIT.
//
// It is a HARD ERROR (`unit_inconsistency`), not an advisory warning: if a
// declared unit is not a unit, the defect is in the FILE, not in the checker's
// ability to reach a conclusion. (This reverses the earlier leniency, which this
// test previously pinned — see the UnitFinding* policy in units.go.)
//
// The variable is still treated as UNKNOWN for propagation — never coerced to
// dimensionless — so no *second*, bogus dimension-mismatch is manufactured on
// top of it: `D(x) = x` with an unknown-dimension `x` must not also report a
// mismatch.
func TestUnparseableUnitIsAHardError(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "0.1.0",
		Metadata: Metadata{Name: "BadUnit", Authors: []string{"Test Author"}},
		Models: map[string]Model{
			"BadUnit": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown", Units: strPtr("notaunit")},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: "x",
					},
				},
			},
		},
	}

	result := ValidateStructuralWithCodes(esmFile)

	// The finding is recorded, and CODED as unparseable (not as an analysis
	// limit) ...
	var sawParseFinding, sawMismatch bool
	for _, w := range result.UnitWarnings {
		if strings.Contains(w.Message, "could not parse unit") {
			sawParseFinding = true
			assert.Equal(t, UnitFindingUnparseable, w.Code)
			// The finding points at the VARIABLE, not its `units` scalar — §7.1.2
			// carries the defect on the declaration and the shared corpus pins the
			// promoted unit_parse_error at `/models/M/variables/<name>`.
			assert.Equal(t, "/models/BadUnit/variables/x", w.Path)
		}
		if strings.Contains(w.Message, "does not match") {
			sawMismatch = true
		}
	}
	assert.True(t, sawParseFinding, "unparseable unit must surface a finding: %+v", result.UnitWarnings)
	// ... the variable is treated as UNKNOWN, so no false mismatch is piled on ...
	assert.False(t, sawMismatch, "unknown-unit variable must not manufacture a dimension mismatch: %+v", result.UnitWarnings)

	// ... and it IS a hard error that invalidates the document. The code is
	// `unit_parse_error` — a unit string that denotes NO real unit — which the
	// shared corpus pins separately from `unit_inconsistency` (a provable
	// mismatch between two units that DO resolve); see
	// tests/invalid/unparseable_unit.esm.
	var sawHardError bool
	for _, se := range result.StructuralErrors {
		if se.Code == ErrorUnitParseError {
			sawHardError = true
			assert.Empty(t, se.Level, "a provable unit defect must be error-level, not a warning")
		}
	}
	assert.True(t, sawHardError, "unparseable unit must be a hard unit_parse_error: %+v", result.StructuralErrors)
	assert.False(t, result.Valid, "a file with an unreal unit is invalid")
}

// hasReservedError reports whether an ERROR-level structural error with the
// given code sits at the given JSON Pointer. Peer of hasStructuralError in
// units_fixtures_test.go, over the coded structural surface's error slice.
func hasReservedError(errs []StructuralError, code, path string) bool {
	for _, e := range errs {
		if e.Code == code && e.Path == path && e.Level == "" {
			return true
		}
	}
	return false
}

// TestReservedDeclarationNameIsRejected pins esm-spec §4.9.1.1: a DECLARATION
// spelled with a globally-scoped name — the document's independent variable or
// the §6.4 `_var` placeholder — is a hard `reserved_variable_name` error at the
// offending key.
//
// The declaration never wins. creditIndependentVariable puts the independent
// variable into scope BY NAME, ahead of the declaration maps, so the implicit
// symbol shadows the declaration rather than the other way round: the reported
// document (issue #200) validated clean, then handed every reader of `t` the
// simulation clock in place of a fuel time-lag constant.
func TestReservedDeclarationNameIsRejected(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "1.0.0",
		Metadata: Metadata{Name: "FuelMoistureProbe"},
		Models: map[string]Model{
			"FuelMoisture": {
				Variables: map[string]ModelVariable{
					"m":    {Type: "unknown", Units: strPtr("1")},
					"t":    {Type: "unknown", Units: strPtr("s")},
					"_var": {Type: "parameter", Units: strPtr("1")},
					"tau":  {Type: "parameter", Units: strPtr("s")},
				},
				Equations: []Equation{
					{LHS: ExprNode{Op: "D", Args: []any{"m"}, Wrt: strPtr("t")}, RHS: "m"},
					{LHS: "t", RHS: "tau"},
				},
			},
		},
	}

	result := ValidateStructuralWithCodes(esmFile)

	assert.False(t, result.Valid, "a document declaring the independent variable is invalid")
	assert.True(t,
		hasReservedError(result.StructuralErrors, ErrorReservedVariableName, "/models/FuelMoisture/variables/t"),
		"want reserved_variable_name @ /models/FuelMoisture/variables/t, got %+v",
		result.StructuralErrors)
	assert.True(t,
		hasReservedError(result.StructuralErrors, ErrorReservedVariableName, "/models/FuelMoisture/variables/_var"),
		"want reserved_variable_name @ /models/FuelMoisture/variables/_var, got %+v",
		result.StructuralErrors)
	for _, se := range result.StructuralErrors {
		if se.Code == ErrorReservedVariableName && se.Path == "/models/FuelMoisture/variables/t" {
			assert.Equal(t, "independent_variable", se.Details["reserved_as"])
		}
	}
}

// TestReservedDeclarationNameCoversReactionSystems pins that a species and a
// reaction parameter are held to the same rule: both become symbols of the
// derived ODE system exactly as a `variables` entry does (esm-spec §7.4).
func TestReservedDeclarationNameCoversReactionSystems(t *testing.T) {
	esmFile := &ESMFile{
		ESM:      "1.0.0",
		Metadata: Metadata{Name: "ReactionProbe"},
		ReactionSystems: map[string]ReactionSystem{
			"R": {
				Species: map[string]Species{
					"t": {Units: strPtr("mol/mol")},
					"P": {Units: strPtr("mol/mol")},
				},
				Parameters: map[string]Parameter{"t": {Units: strPtr("K")}},
				Reactions: []Reaction{{
					ID:         "R1",
					Substrates: []SubstrateProduct{{Species: "t", Stoichiometry: 1}},
					Products:   []SubstrateProduct{{Species: "P", Stoichiometry: 1}},
					Rate:       1.0,
				}},
			},
		},
	}

	result := ValidateStructuralWithCodes(esmFile)

	assert.True(t,
		hasReservedError(result.StructuralErrors, ErrorReservedVariableName, "/reaction_systems/R/species/t"),
		"want reserved_variable_name @ /reaction_systems/R/species/t, got %+v",
		result.StructuralErrors)
	assert.True(t,
		hasReservedError(result.StructuralErrors, ErrorReservedVariableName, "/reaction_systems/R/parameters/t"),
		"want reserved_variable_name @ /reaction_systems/R/parameters/t, got %+v",
		result.StructuralErrors)
}

// TestReservedDeclarationNameFollowsTheDocument pins that the reserved set is
// `domain.independent_variable`, not the literal "t". Renaming the independent
// variable MOVES the rejection onto the new name and FREES `t`, which is then
// an ordinary name — the same contract the sibling `reserved_index_symbol`
// binder rule follows, both reading their reserved set from §4.9.1.1.
func TestReservedDeclarationNameFollowsTheDocument(t *testing.T) {
	build := func(declared string) *ESMFile {
		return &ESMFile{
			ESM:      "1.0.0",
			Metadata: Metadata{Name: "Renamed"},
			Domain:   &Domain{IndependentVariable: strPtr("s")},
			Models: map[string]Model{
				"M": {
					SystemKind: strPtr(SystemKindNonlinear),
					Variables: map[string]ModelVariable{
						"y":      {Type: "unknown", Units: strPtr("1")},
						declared: {Type: "parameter", Units: strPtr("K")},
					},
					Equations: []Equation{{LHS: "y", RHS: 1.0}},
				},
			},
		}
	}

	renamed := ValidateStructuralWithCodes(build("s"))
	assert.True(t,
		hasReservedError(renamed.StructuralErrors, ErrorReservedVariableName, "/models/M/variables/s"),
		"the rename must move the rejection onto 's': %+v", renamed.StructuralErrors)

	freed := ValidateStructuralWithCodes(build("t"))
	for _, se := range freed.StructuralErrors {
		assert.NotEqual(t, ErrorReservedVariableName, se.Code,
			"renaming the independent variable frees 't': %+v", freed.StructuralErrors)
	}
}

// TestReservedDeclarationNameCoversSubsystems pins that a subsystem's
// `variables` map is held to §4.9.1.1 too. A subsystem is a model, and a
// MOUNTED subsystem is the exact shape issue #200 was reported in — a scan of
// only the top-level `models` map accepted the offending document.
func TestReservedDeclarationNameCoversSubsystems(t *testing.T) {
	esmFile, err := LoadPath("../../../../tests/invalid/reserved_variable_name_subsystem.esm")
	assert.NoError(t, err)

	result := ValidateStructuralWithCodes(esmFile)

	assert.True(t,
		hasReservedError(result.StructuralErrors, ErrorReservedVariableName,
			"/models/Column/subsystems/Fuel/variables/t"),
		"want reserved_variable_name @ /models/Column/subsystems/Fuel/variables/t, got %+v",
		result.StructuralErrors)
}

// TestDottedDeclarationKeyIsRejected pins esm-spec §4.9.1.3: a component or
// declaration key containing `.` is unreachable by a scoped reference, so it is
// `dotted_declaration_key` at the key's pointer. The schema refuses the same
// keys, so a document read from text never loads; ValidateText reports the
// structural finding alongside the schema refusal, and Validate reports it for
// a document built in code.
func TestDottedDeclarationKeyIsRejected(t *testing.T) {
	for fixture, path := range map[string]string{
		"dotted_declaration_key_model.esm":    "/models/A.B",
		"dotted_declaration_key_variable.esm": "/models/M/variables/x.y",
	} {
		raw, err := os.ReadFile("../../../../tests/invalid/" + fixture)
		require.NoError(t, err)
		result := ValidateText(string(raw))
		assert.False(t, result.IsValid, fixture)
		assert.NotEmpty(t, result.SchemaErrors, fixture)
		assert.True(t, hasReservedError(result.StructuralErrors, ErrorDottedDeclarationKey, path),
			"%s: want dotted_declaration_key @ %s, got %+v", fixture, path, result.StructuralErrors)
	}

	file := &ESMFile{
		Models: map[string]Model{
			"A.B": {Variables: map[string]ModelVariable{"c": {Type: "unknown"}}},
			"M": {
				Variables: map[string]ModelVariable{"x.y": {Type: "unknown"}},
				Subsystems: map[string]any{
					"S": map[string]any{"variables": map[string]any{"a.b": map[string]any{"type": "unknown"}}},
				},
			},
		},
		ReactionSystems: map[string]ReactionSystem{
			"R": {Species: map[string]Species{"x.y": {}}, Parameters: map[string]Parameter{"k.1": {}}},
		},
	}
	errs := Validate(file).StructuralErrors
	for _, path := range []string{
		"/models/A.B", "/models/M/variables/x.y", "/models/M/subsystems/S/variables/a.b",
		"/reaction_systems/R/species/x.y", "/reaction_systems/R/parameters/k.1",
	} {
		assert.True(t, hasReservedError(errs, ErrorDottedDeclarationKey, path),
			"want dotted_declaration_key @ %s, got %+v", path, errs)
	}
}

// TestDuplicateComponentKeyIsRejected pins esm-spec §4.9.1.4: the top-level
// `models` and `reaction_systems` maps share one namespace, so a key in both is
// `duplicate_component_key` at `/reaction_systems/<key>` — refused at load,
// reported by Validate for a document built in code, and refused by Flatten.
func TestDuplicateComponentKeyIsRejected(t *testing.T) {
	raw, err := os.ReadFile("../../../../tests/invalid/duplicate_component_key.esm")
	require.NoError(t, err)
	_, err = LoadString(string(raw))
	var etErr *ExpressionTemplateError
	require.ErrorAs(t, err, &etErr)
	assert.Equal(t, ErrorDuplicateComponentKey, etErr.Code)
	assert.Equal(t, "/reaction_systems/X", etErr.Path)

	textResult := ValidateText(string(raw))
	assert.False(t, textResult.IsValid)
	assert.Empty(t, textResult.SchemaErrors)
	require.Len(t, textResult.StructuralErrors, 1)
	finding := textResult.StructuralErrors[0]
	assert.Equal(t, ErrorDuplicateComponentKey, finding.Code)
	assert.Equal(t, "/reaction_systems/X", finding.Path)
	assert.Equal(t, map[string]any{"name": "X"}, finding.Details)

	file := &ESMFile{
		Models: map[string]Model{
			"X": {Variables: map[string]ModelVariable{"u": {Type: "unknown"}}},
			"Y": {Variables: map[string]ModelVariable{"v": {Type: "unknown"}}},
		},
		ReactionSystems: map[string]ReactionSystem{
			"X": {Species: map[string]Species{"c": {}}},
			"Z": {Species: map[string]Species{"d": {}}},
		},
	}
	result := Validate(file)
	assert.False(t, result.IsValid)
	var found []StructuralError
	for _, e := range result.StructuralErrors {
		if e.Code == ErrorDuplicateComponentKey {
			found = append(found, e)
		}
	}
	require.Len(t, found, 1, "got %+v", result.StructuralErrors)
	assert.Equal(t, "/reaction_systems/X", found[0].Path)
	assert.Equal(t, map[string]any{"name": "X"}, found[0].Details)

	_, err = Flatten(file)
	var coded DiagnosticError
	require.ErrorAs(t, err, &coded)
	assert.Equal(t, ErrorDuplicateComponentKey, coded.DiagnosticCode())
}

func TestDuplicateComponentKeyScanDoesNotAllocateForDistinctKeys(t *testing.T) {
	models := map[string]Model{"A": {}}
	systems := map[string]ReactionSystem{"B": {}, "C": {}}
	allocations := testing.AllocsPerRun(10, func() {
		if findings := duplicateComponentKeyErrors(models, systems); len(findings) != 0 {
			t.Fatalf("distinct keys produced findings: %v", findings)
		}
	})
	assert.Zero(t, allocations)
}

// TestEmptyDeclarationKeyIsRejected pins esm-spec §4.9.1.6: an empty key in a
// map a scoped path walks is `empty_declaration_key` at the key's pointer
// (`/models/` for a model keyed "") — refused at load, reported by ValidateText
// alongside the schema refusal and by Validate for a document built in code,
// and refused by Flatten.
func TestEmptyDeclarationKeyIsRejected(t *testing.T) {
	raw, err := os.ReadFile("../../../../tests/invalid/empty_declaration_key.esm")
	require.NoError(t, err)
	_, err = LoadString(string(raw))
	var etErr *ExpressionTemplateError
	require.ErrorAs(t, err, &etErr)
	assert.Equal(t, ErrorEmptyDeclarationKey, etErr.Code)
	assert.Equal(t, "/models/", etErr.Path)
	result := ValidateText(string(raw))
	assert.False(t, result.IsValid)
	assert.True(t, hasReservedError(result.StructuralErrors, ErrorEmptyDeclarationKey, "/models/"),
		"want empty_declaration_key @ /models/, got %+v", result.StructuralErrors)

	file := &ESMFile{
		Models: map[string]Model{
			"M": {
				Variables: map[string]ModelVariable{"": {Type: "unknown"}},
				Subsystems: map[string]any{
					"": map[string]any{"variables": map[string]any{}},
				},
			},
		},
		ReactionSystems: map[string]ReactionSystem{
			"R": {Species: map[string]Species{"": {}}},
		},
	}
	errs := Validate(file).StructuralErrors
	for _, path := range []string{
		"/models/M/variables/", "/models/M/subsystems/", "/reaction_systems/R/species/",
	} {
		found := false
		for _, e := range errs {
			if e.Code == ErrorEmptyDeclarationKey && e.Path == path {
				found = true
				assert.Equal(t, map[string]any{"name": ""}, e.Details)
			}
		}
		assert.True(t, found, "want empty_declaration_key @ %s, got %+v", path, errs)
	}
	_, err = Flatten(file)
	var coded DiagnosticError
	require.ErrorAs(t, err, &coded)
	assert.Equal(t, ErrorEmptyDeclarationKey, coded.DiagnosticCode())
}

// TestDottedIndependentVariableIsRejected pins esm-spec §4.9.1.5: a
// `domain.independent_variable` containing `.` could equal a flat variable
// name, so it is `dotted_independent_variable` at
// `/domain/independent_variable` — refused at load (ahead of the schema's
// pattern), reported by ValidateText and Validate, and refused by Flatten.
func TestDottedIndependentVariableIsRejected(t *testing.T) {
	raw, err := os.ReadFile("../../../../tests/invalid/dotted_independent_variable.esm")
	require.NoError(t, err)
	_, err = LoadString(string(raw))
	var etErr *ExpressionTemplateError
	require.ErrorAs(t, err, &etErr)
	assert.Equal(t, ErrorDottedIndependentVariable, etErr.Code)
	assert.Equal(t, "/domain/independent_variable", etErr.Path)
	result := ValidateText(string(raw))
	assert.False(t, result.IsValid)
	assert.True(t, hasReservedError(result.StructuralErrors, ErrorDottedIndependentVariable,
		"/domain/independent_variable"), "got %+v", result.StructuralErrors)

	iv := "A.x"
	file := &ESMFile{
		Domain: &Domain{IndependentVariable: &iv},
		Models: map[string]Model{
			"A": {
				Variables: map[string]ModelVariable{"x": {Type: "unknown"}},
				Equations: []Equation{{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("A.x")}, RHS: 0.0}},
			},
		},
	}
	var found []StructuralError
	for _, e := range Validate(file).StructuralErrors {
		if e.Code == ErrorDottedIndependentVariable {
			found = append(found, e)
		}
	}
	require.Len(t, found, 1)
	assert.Equal(t, "/domain/independent_variable", found[0].Path)
	assert.Equal(t, map[string]any{"name": "A.x"}, found[0].Details)
	_, err = Flatten(file)
	var coded DiagnosticError
	require.ErrorAs(t, err, &coded)
	assert.Equal(t, ErrorDottedIndependentVariable, coded.DiagnosticCode())
}

// TestScopedRefLocalHeadHasNoFallback pins esm-spec §4.6 "References inside a
// component" (Q-132): in model `A` with subsystem `B`, the reference `B.k` is
// read below `A` only, so when `A.B` declares no `k` it is
// `unresolved_scoped_ref` at the equation side even though the top-level model
// `B` declares `k`; Flatten refuses it with the same code. With no local
// subsystem `B` the same reference walks from the top level and resolves.
func TestScopedRefLocalHeadHasNoFallback(t *testing.T) {
	raw, err := os.ReadFile("../../../../tests/invalid/scoped_ref_local_head_no_fallback.esm")
	require.NoError(t, err)
	file, err := LoadString(string(raw))
	require.NoError(t, err)
	var found []StructuralError
	for _, e := range Validate(file).StructuralErrors {
		if e.Code == ErrorUnresolvedScopedRef {
			found = append(found, e)
		}
	}
	require.Len(t, found, 1, "got %+v", found)
	assert.Equal(t, "/models/A/equations/0/rhs", found[0].Path)
	assert.Contains(t, found[0].Message, "'B' is a subsystem of 'A'")
	// Flatten would otherwise emit the dangling `A.B.k`.
	_, err = Flatten(file)
	var etErr *ExpressionTemplateError
	require.ErrorAs(t, err, &etErr)
	assert.Equal(t, ErrorUnresolvedScopedRef, etErr.Code)
	assert.Equal(t, "/models/A/equations/0/rhs", etErr.Path)

	// The local walk still reaches what the subsystem declares.
	_, ok := resolveScopedReference("B.m", file, "A")
	assert.True(t, ok)
	// From the top level, and from a model with no subsystem `B`, `B.k` is
	// the top-level model's parameter.
	_, ok = resolveScopedReference("B.k", file, "")
	assert.True(t, ok)
	a := file.Models["A"]
	a.Subsystems = nil
	file.Models["A"] = a
	_, ok = resolveScopedReference("B.k", file, "A")
	assert.True(t, ok)
	for _, e := range Validate(file).StructuralErrors {
		assert.NotEqual(t, ErrorUnresolvedScopedRef, e.Code, "%+v", e)
	}
}

// TestEquationBalanceCountsTheSubtree pins esm-spec §4.9.4 "Where the balance
// is checked" at validate: a top-level model is counted together with its
// inline subsystems at every depth, a subsystem is never reported on its own,
// a reaction-system subsystem contributes nothing, and an operator model (one
// whose equations mention `_var`) is not checked.
func TestEquationBalanceCountsTheSubtree(t *testing.T) {
	sub := map[string]any{
		"variables": map[string]any{"x": map[string]any{"type": "unknown"}},
		"equations": []any{},
		"subsystems": map[string]any{
			"Inner": map[string]any{
				"variables": map[string]any{"z": map[string]any{"type": "unknown"}},
				"equations": []any{map[string]any{
					"lhs": map[string]any{"op": "D", "args": []any{"z"}, "wrt": "t"}, "rhs": 0.0,
				}},
			},
			"Chem": map[string]any{"species": map[string]any{"c": map[string]any{}}, "reactions": []any{}},
		},
	}
	model := Model{
		Variables:  map[string]ModelVariable{"y": {Type: "unknown"}},
		Subsystems: map[string]any{"Sub": sub},
		Equations: []Equation{
			// The parent writes the subsystem unknown's equation.
			{LHS: ExprNode{Op: "D", Args: []any{"Sub.x"}, Wrt: strPtr("t")}, RHS: "y"},
			{LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")}, RHS: 0.0},
		},
	}
	bal, balanced := computeEquationBalance(&model)
	assert.True(t, balanced, "%+v", bal)
	assert.Equal(t, []string{"Sub.Inner.z", "Sub.x", "y"}, bal.Unknowns)

	// Drop the parent's equation for Sub.x: reported once, at the top-level
	// model, with the subsystem unknown named by its relative path.
	model.Equations = model.Equations[1:]
	s := &structuralScan{indep: DefaultIndepVar}
	s.validateEquationUnknownBalance("M", &model, "/models/M")
	require.Len(t, s.errors, 1)
	se := s.errors[0]
	assert.Equal(t, "/models/M", se.Path)
	assert.Equal(t, []string{"Sub.Inner.z", "Sub.x", "y"}, se.Details["unknowns"])
	assert.Equal(t, 2, se.Details["equations"])
	assert.Equal(t, []string{"Sub.x"}, se.Details["missing_equations_for"])

	// An operator model balances only once composed.
	op := Model{
		Variables: map[string]ModelVariable{"u": {Type: "unknown"}, "w": {Type: "unknown"}},
		Equations: []Equation{{LHS: ExprNode{Op: "D", Args: []any{"_var"}, Wrt: strPtr("t")}, RHS: "u"}},
	}
	_, balanced = computeEquationBalance(&op)
	assert.True(t, balanced)
}

// TestFlattenRefusesAnUnbalancedSystem pins esm-spec §4.9.4 at flatten: the
// composed system's non-`ic` equations are counted against its unknowns, a
// reaction species no equation targets (an inert species or a catalyst) is not
// counted, and a mismatch is `equation_count_mismatch`.
func TestFlattenRefusesAnUnbalancedSystem(t *testing.T) {
	file := &ESMFile{
		Models: map[string]Model{
			"M": {
				Variables: map[string]ModelVariable{"x": {Type: "unknown"}},
				Equations: []Equation{{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: 0.0}},
			},
		},
		ReactionSystems: map[string]ReactionSystem{
			"R": {
				Species:    map[string]Species{"A": {}, "B": {}, "Cat": {}},
				Parameters: map[string]Parameter{"k": {}},
				Reactions: []Reaction{{ID: "r1",
					Substrates: []SubstrateProduct{{Species: "A", Stoichiometry: 1}, {Species: "Cat", Stoichiometry: 1}},
					Products:   []SubstrateProduct{{Species: "B", Stoichiometry: 1}, {Species: "Cat", Stoichiometry: 1}},
					Rate:       "k",
				}},
			},
		},
	}
	_, err := Flatten(file)
	require.NoError(t, err, "the catalyst gets no equation and is not counted")

	m := file.Models["M"]
	m.Variables["y"] = ModelVariable{Type: "unknown"}
	file.Models["M"] = m
	_, err = Flatten(file)
	var coded DiagnosticError
	require.ErrorAs(t, err, &coded)
	assert.Equal(t, ErrorEquationCountMismatch, coded.DiagnosticCode())
	assert.Contains(t, err.Error(), "M.y")
}

// TestCoordinateInInitializationEquation pins esm-spec §4.9.1 clause (iii): a
// coordinate is in scope in any equation that mentions `ic`, on either side,
// not only in an explicit `ic(u) ~ …`. The operand of `ic` still has to name a
// declared variable.
func TestCoordinateInInitializationEquation(t *testing.T) {
	doc := func(eq string) string {
		return `{"esm": "2.6.0", "metadata": {"name": "M", "authors": ["a"]},
			"models": {"M": {"variables": {"u": {"type": "unknown", "units": "1"}},
			"equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0.0}, ` + eq + `]}}}`
	}
	for _, eq := range []string{
		`{"lhs": {"op": "ic", "args": ["u"]}, "rhs": {"op": "*", "args": [2, "lon"]}}`,
		`{"lhs": {"op": "*", "args": [{"op": "ic", "args": ["u"]}, 2]}, "rhs": {"op": "*", "args": [2, "lon"]}}`,
		`{"lhs": {"op": "+", "args": [{"op": "ic", "args": ["u"]}, "lon"]}, "rhs": 0.0}`,
	} {
		result := ValidateText(doc(eq))
		assert.True(t, result.IsValid, "%s: %+v", eq, result.StructuralErrors)
	}
	undeclared := ValidateText(doc(`{"lhs": {"op": "ic", "args": ["nope"]}, "rhs": "lon"}`))
	assert.True(t, hasReservedError(undeclared.StructuralErrors, ErrorUndefinedVariable,
		"/models/M/equations/1/lhs"), "%+v", undeclared.StructuralErrors)
}

// TestArrayDefaultWithoutShapeIsRejected pins esm-spec §6.3: inline array data
// is only a SHAPED variable's value, so on a variable with no `shape` it has
// nothing to fill and the declaration is a hard `array_default_without_shape`
// error at the offending `default`. The fixture covers a top-level parameter
// and an unknown inside an inline subsystem, plus a shaped control that carries
// the same data legally.
func TestArrayDefaultWithoutShapeIsRejected(t *testing.T) {
	esmFile, err := LoadPath("../../../../tests/invalid/array_default_without_shape.esm")
	assert.NoError(t, err)

	result := ValidateStructuralWithCodes(esmFile)

	found := map[string]any{}
	for _, se := range result.StructuralErrors {
		if se.Code == ErrorArrayDefaultWithoutShape {
			found[se.Path] = se.Details["variable_type"]
		}
	}
	assert.Equal(t, map[string]any{
		"/models/Decay/variables/k/default":                  "parameter",
		"/models/Decay/subsystems/Inner/variables/x/default": "unknown",
	}, found, "got %+v", result.StructuralErrors)
}

// TestInlineArrayShapeMismatchNeedsLoadTimeExtents pins when validate() decides
// `inline_array_shape_mismatch` (esm-spec §6.3): an interval sized by a
// metaparameter a data source's `extent` binds folds to that metaparameter's
// default, but its real extent is the record count delivered at build, so a
// 2-entry default on it is the build's to refuse. With no `extent` binding the
// same document is refused here.
func TestInlineArrayShapeMismatchNeedsLoadTimeExtents(t *testing.T) {
	const document = `{"esm": "2.4.0", "metadata": {"name": "ExtentSized", "authors": ["a"]},
		"metaparameters": {"N_REC": {"type": "integer", "default": 3}},
		"index_sets": {"rec": {"kind": "interval", "size": "N_REC"}},
		%s
		"models": {"M": {"variables": {"w": {"type": "parameter", "units": "1",
			"shape": ["rec"], "default": [1.0, 2.0]}}, "equations": []}}}`
	const source = `"data_sources": {"S": {"kind": "points",
		"source": {"url_template": "file://./records.csv"},
		"extent": {"metaparameter": "N_REC"}}},`
	mismatches := func(doc string) []string {
		file, err := LoadString(doc)
		require.NoError(t, err)
		var paths []string
		for _, se := range ValidateStructuralWithCodes(file).StructuralErrors {
			if se.Code == ErrorInlineArrayShapeMismatch {
				paths = append(paths, se.Path)
			}
		}
		return paths
	}
	assert.Empty(t, mismatches(strings.Replace(document, "%s", source, 1)))
	assert.Equal(t, []string{"/models/M/variables/w/default"}, mismatches(strings.Replace(document, "%s", "", 1)))
}

// TestCouplingExpressionBareCoordinateRefused pins esm-spec §10.3/§10.4 in
// validate as flatten already applies it: a coupling expression may read the
// independent variable bare, but a bare coordinate or index-set name is
// `undefined_variable` at the expression's pointer.
func TestCouplingExpressionBareCoordinateRefused(t *testing.T) {
	raw, err := os.ReadFile("../../../../tests/valid/coupling_transform_time_dependent.esm")
	require.NoError(t, err)
	assert.True(t, ValidateText(string(raw)).IsValid)
	var document map[string]any
	require.NoError(t, json.Unmarshal(raw, &document))
	sine := document["coupling"].([]any)[0].(map[string]any)["transform"].(map[string]any)["args"].([]any)[1].(map[string]any)
	sine["args"] = []any{"lon"}
	edited, err := json.Marshal(document)
	require.NoError(t, err)
	bare := string(edited)
	require.NotEqual(t, string(raw), bare)
	result := ValidateText(bare)
	assert.False(t, result.IsValid)
	assert.True(t, hasReservedError(result.StructuralErrors, ErrorUndefinedVariable, "/coupling/0/transform"),
		"want undefined_variable @ /coupling/0/transform, got %+v", result.StructuralErrors)
}
