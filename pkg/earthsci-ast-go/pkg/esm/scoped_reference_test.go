package esm

import (
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
)

func TestResolveScopedReference(t *testing.T) {
	// Create a test ESM file with models and subsystems
	file := &ESMFile{
		Models: map[string]Model{
			"MainModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "parameter"},
				},
				Subsystems: map[string]any{
					"SubsystemA": map[string]any{
						"variables": map[string]any{
							"temp":     map[string]any{"type": "unknown"},
							"pressure": map[string]any{"type": "parameter"},
						},
						"subsystems": map[string]any{
							"NestedSub": map[string]any{
								"variables": map[string]any{
									"depth": map[string]any{"type": "unknown"},
								},
							},
						},
					},
				},
			},
		},
		ReactionSystems: map[string]ReactionSystem{
			"ChemSystem": {
				Species: map[string]Species{
					"CO2": {},
					"H2O": {},
				},
				Parameters: map[string]Parameter{
					"rate_const": {},
				},
				Subsystems: map[string]any{
					"FastReactions": map[string]any{
						"species": map[string]any{
							"OH": map[string]any{},
						},
						"parameters": map[string]any{
							"k_fast": map[string]any{},
						},
					},
				},
			},
		},
	}

	tests := []struct {
		name          string
		scopedRef     string
		currentSystem string
		expectedVar   string
		expectedFound bool
	}{
		{
			name:          "Direct variable in model",
			scopedRef:     "x",
			currentSystem: "MainModel",
			expectedVar:   "x",
			expectedFound: true,
		},
		{
			name:          "Scoped reference to model subsystem",
			scopedRef:     "MainModel.SubsystemA.temp",
			currentSystem: "",
			expectedVar:   "temp",
			expectedFound: true,
		},
		{
			name:          "Nested scoped reference",
			scopedRef:     "MainModel.SubsystemA.NestedSub.depth",
			currentSystem: "",
			expectedVar:   "depth",
			expectedFound: true,
		},
		{
			name:          "Scoped reference to reaction system species",
			scopedRef:     "ChemSystem.CO2",
			currentSystem: "",
			expectedVar:   "CO2",
			expectedFound: true,
		},
		{
			name:          "Scoped reference to reaction system parameter",
			scopedRef:     "ChemSystem.rate_const",
			currentSystem: "",
			expectedVar:   "rate_const",
			expectedFound: true,
		},
		{
			name:          "Scoped reference to reaction system subsystem",
			scopedRef:     "ChemSystem.FastReactions.OH",
			currentSystem: "",
			expectedVar:   "OH",
			expectedFound: true,
		},
		{
			name:          "Invalid scoped reference",
			scopedRef:     "NonExistentModel.var",
			currentSystem: "",
			expectedVar:   "NonExistentModel.var",
			expectedFound: false,
		},
		{
			name:          "Invalid variable in valid system",
			scopedRef:     "MainModel.nonexistent_var",
			currentSystem: "",
			expectedVar:   "nonexistent_var",
			expectedFound: false,
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			resolvedVar, found := resolveScopedReference(tt.scopedRef, file, tt.currentSystem)
			assert.Equal(t, tt.expectedFound, found, "Expected found to be %v", tt.expectedFound)
			if tt.expectedFound {
				assert.Equal(t, tt.expectedVar, resolvedVar, "Expected resolved variable to be %s", tt.expectedVar)
			}
		})
	}
}

func TestValidationWithScopedReferences(t *testing.T) {
	// Create a test ESM file with scoped references in equations
	file := &ESMFile{
		ESM: "1.0",
		Metadata: Metadata{
			Name: "Test Model",
		},
		Models: map[string]Model{
			"MainModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"y": {Type: "parameter"},
				},
				Equations: []Equation{
					{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: stringPtr("t")},
						RHS: "SubsystemA.temp", // Scoped reference
					},
				},
				Subsystems: map[string]any{
					"SubsystemA": map[string]any{
						"variables": map[string]any{
							// A parameter: a subsystem unknown counts toward
							// MainModel's equation balance (esm-spec §4.9.4).
							"temp": map[string]any{"type": "parameter"},
						},
					},
				},
			},
		},
	}

	// Test validation
	result := ValidateStructural(file)

	// Validation should pass because the scoped reference should be resolved
	assert.True(t, result.Valid, "Validation should pass with resolved scoped references")
	if !result.Valid {
		for _, msg := range result.Messages {
			t.Logf("Validation message: %s", msg.Message)
		}
	}
}

func TestSubstitutionWithScopedReferences(t *testing.T) {
	// Create a test ESM file
	file := &ESMFile{
		Models: map[string]Model{
			"MainModel": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
				},
				Subsystems: map[string]any{
					"SubsystemA": map[string]any{
						"variables": map[string]any{
							"temp": map[string]any{"type": "unknown"},
						},
					},
				},
			},
		},
	}

	// Test expression with scoped reference
	expr := ExprNode{
		Op:   "+",
		Args: []any{"x", "SubsystemA.temp"},
	}

	// Bindings map
	bindings := map[string]Expression{
		"temp": float64(25.0), // Binding for resolved variable
		"x":    float64(10.0),
	}

	// Perform substitution with scoped reference support
	result, err := SubstituteWithContext(expr, bindings, file, "MainModel")
	assert.NoError(t, err)

	// Verify the result
	resultNode, ok := result.(ExprNode)
	assert.True(t, ok, "Result should be an ExprNode")
	assert.Equal(t, "+", resultNode.Op)
	assert.Equal(t, float64(10.0), resultNode.Args[0])

	// The scoped reference should be resolved and substituted
	assert.Equal(t, float64(25.0), resultNode.Args[1])
}

func TestResolveScopedReferenceDeepMiss(t *testing.T) {
	const depth = 28
	var child any = map[string]any{"variables": map[string]any{"x": map[string]any{"type": "parameter"}}}
	for i := 1; i < depth; i++ {
		child = map[string]any{"subsystems": map[string]any{"Sub": child}}
	}
	file := &ESMFile{Models: map[string]Model{
		"Root": {Subsystems: map[string]any{"Sub": child}},
	}}
	path := strings.Repeat("Sub.", depth)
	name, ok := resolveScopedReference("Root."+path+"x", file, "")
	assert.True(t, ok)
	assert.Equal(t, "x", name)

	name, ok = resolveScopedReference("Root."+path+"missing", file, "")
	assert.False(t, ok)
	assert.Equal(t, path+"missing", name)
}
