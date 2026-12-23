//! The solver plumbing and the run vocabulary around the array runtime.
//!
//! The one Rust interpreter is [`crate::simulate_array`] — its tape under
//! `native` / `xla` and its per-cell oracle under `interpreter` (API_SPEC
//! §5.8). This module holds what every solve of it shares: the public option
//! and result vocabulary ([`Alg`], [`SolveOptions`], [`Solution`]), the
//! [`SimulateError`] surface, esm-spec §6.6.2 caller-key canonicalization,
//! and the routing that builds the runtime from a document. The segment loop
//! and the diffsol step loop live beside the runtime, in
//! `simulate_array::session`.
//!
//! ## Scope
//!
//! - **ODE only.** A system still carrying a spatial independent variable
//!   holds an undiscretized operator and is refused with
//!   [`CompileError::UnsupportedDimensionalityError`].
//! - **No event handling.** Models with non-empty `continuous_events` /
//!   `discrete_events` return [`CompileError::UnsupportedConstruct`]
//!   (esm-spec §9.6.6 `unsupported_construct`).
//! - **Both targets.** diffsol's Faer backend is pure Rust and cross-compiles to
//!   wasm32 (spike S1), so this module is compiled for the browser too.
//!
//! ## Usage
//!
//! The public entry point is the EsmProblem/`solve` surface in
//! [`crate::problem`] (`esm-libraries-spec.md` §2.5):
//!
//! ```no_run
//! use earthsci_ast::{ProblemOptions, SolveOptions, esm_problem, load_string, solve};
//!
//! let file = load_string(r#"{"esm": "2.0.0","metadata":{},"models":{}}"#).unwrap();
//! let prob = esm_problem(&file, (0.0, 1.0), ProblemOptions::default()).unwrap();
//! let _ = solve(&prob, &SolveOptions::default());
//! ```
//!
//! ## Module layout
//!
//! `errors` (the [`SimulateError`] surface), `api` (the public option and
//! result vocabulary), `driver` (the routing from a document into
//! [`crate::simulate_array`]), `override_keys` (esm-spec §6.6.2 caller-key
//! canonicalization), and `lhs` (the observed-unknown report hosts build a run
//! UI from). Every item is re-exported here, so `crate::simulate::*` paths
//! resolve unchanged.

use crate::flatten::FlattenedSystem;
use crate::types::EsmFile;
use std::collections::{HashMap, HashSet};
use thiserror::Error;

mod api;
mod driver;
mod errors;
mod lhs;
pub(crate) mod output_times;
pub(crate) mod override_keys;

pub use api::*;
pub use driver::*;
pub use errors::*;
pub use lhs::*;
pub(crate) use override_keys::*;

// ============================================================================
// Inline unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::problem::{EsmProblem, ProblemOptions, esm_problem, solve};

    /// Build `json` into an [`EsmProblem`] over `[0, 1]` with the parameter
    /// overrides `p` — the one route every document takes.
    fn problem_of(json: &str, p: HashMap<String, f64>) -> Result<EsmProblem, SimulateError> {
        let file = crate::parse::load_string(json).expect("parse fixture");
        esm_problem(
            &file,
            (0.0, 1.0),
            ProblemOptions {
                p,
                ..Default::default()
            },
        )
    }

    fn solution_with_rows(names: &[&str], namespace: Option<&str>) -> Solution {
        Solution {
            time: vec![0.0],
            state: names.iter().map(|_| vec![0.0]).collect(),
            state_variable_names: names.iter().map(|n| n.to_string()).collect(),
            retcode: ReturnCode::Success,
            metadata: SolutionMetadata {
                integrator_precision: None,
                namespace: namespace.map(str::to_string),
                ..Default::default()
            },
        }
    }

    #[test]
    fn a_qualified_name_reaches_a_bare_row_only_through_its_own_namespace() {
        let sol = solution_with_rows(&["x", "North.u"], Some("M"));
        assert_eq!(sol.index_of("x"), Some(0));
        assert_eq!(sol.index_of("M.x"), Some(0));
        assert_eq!(sol.index_of("M.North.u"), Some(1));
        // Another model's `x`, a typo, or a bare row with no recorded
        // namespace is not this row.
        assert_eq!(sol.index_of("Other.x"), None);
        assert_eq!(sol.index_of("Typo.x"), None);
        let unnamed = solution_with_rows(&["x"], None);
        assert_eq!(unnamed.index_of("M.x"), None);
    }

    /// A cycle among the unknowns bare-LHS equations define must be rejected at
    /// construction (esm-0kt, esm-spec §4.9.6), with a diagnostic naming the
    /// variables on it.
    #[test]
    fn algebraic_cycle_rejected() {
        // Two algebraic states a, b form a cycle: a = b + 1, b = a * 2.
        // dx/dt = a is a non-cyclic ODE that anchors the system.
        let json = r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "TestFixture"
              },
              "models": {
                "M": {
                  "variables": {
                    "x": {
                      "type": "unknown",
                      "default": 0.0
                    },
                    "a": {
                      "type": "unknown",
                      "default": 1.0
                    },
                    "b": {
                      "type": "unknown",
                      "default": 1.0
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "x"
                        ],
                        "wrt": "t"
                      },
                      "rhs": "a"
                    },
                    {
                      "lhs": "a",
                      "rhs": {
                        "op": "+",
                        "args": [
                          "b",
                          1.0
                        ]
                      }
                    },
                    {
                      "lhs": "b",
                      "rhs": {
                        "op": "*",
                        "args": [
                          "a",
                          2.0
                        ]
                      }
                    }
                  ]
                }
              }
            }
            "#;
        let err = problem_of(json, HashMap::new()).expect_err("cycle must be rejected");
        let SimulateError::Compile(CompileError::ObservedCycle { cycle }) = &err else {
            panic!("expected an observed cycle, got: {err:?}");
        };
        assert!(
            cycle.iter().any(|v| v.ends_with('a')) && cycle.iter().any(|v| v.ends_with('b')),
            "the cycle should name both vars: {cycle:?}"
        );
    }

    /// Algebraic states whose `default` does not satisfy the constraint at
    /// t=0 must be reconciled before integration starts (esm-0kt).
    /// Flatten a fixture and report its algebraic states, sorted for comparison.
    fn algebraic_names_of(json: &str) -> Vec<String> {
        let file = crate::parse::load_string(json).expect("parse fixture");
        let flat = crate::flatten(&file).expect("flatten fixture");
        let mut names = algebraic_state_names(&flat);
        names.sort();
        names
    }

    #[test]
    fn a_bare_lhs_state_is_algebraic_and_a_derivative_one_is_not() {
        let names = algebraic_names_of(
            r#"
                {
                  "esm": "2.0.0",
                  "metadata": {
                    "name": "TestFixture"
                  },
                  "models": {
                    "M": {
                      "variables": {
                        "D": {
                          "type": "unknown",
                          "default": 1.0
                        },
                        "G": {
                          "type": "unknown"
                        },
                        "k": {
                          "type": "parameter",
                          "default": 1.0
                        }
                      },
                      "equations": [
                        {
                          "lhs": {
                            "op": "D",
                            "args": [
                              "D"
                            ],
                            "wrt": "t"
                          },
                          "rhs": {
                            "op": "*",
                            "args": [
                              {
                                "op": "-",
                                "args": [
                                  "k"
                                ]
                              },
                              "G"
                            ]
                          }
                        },
                        {
                          "lhs": "G",
                          "rhs": "D"
                        }
                      ]
                    }
                  }
                }
                "#,
        );
        // Namespaced, as every caller needs it — the name that indexes `ic`.
        assert_eq!(names, vec!["M.G".to_string()]);
    }

    #[test]
    fn a_state_with_both_equations_is_refused_at_build() {
        // esm-spec §4.9.4 counts an equation against the unknowns whichever form
        // its LHS takes, so `D(x) ~ k` beside `x ~ k * 2` is one more equation
        // than this model has unknowns to bind, and `validate` reports it as
        // `equation_count_mismatch`.
        //
        // This used to tie-break in favour of the derivative (esm-y3n), on the
        // grounds that reporting `x` as algebraic would hide a genuinely
        // settable initial condition from a Run UI. A refused document has no
        // run, so there is no UI to mislead — while integrating the derivative
        // alone answers a question the file does not ask, and says nothing
        // about the constraint it dropped to do so.
        let file = crate::parse::load_string(
            r#"
                {
                  "esm": "2.0.0",
                  "metadata": {
                    "name": "TestFixture"
                  },
                  "models": {
                    "M": {
                      "variables": {
                        "x": {
                          "type": "unknown",
                          "default": 1.0
                        },
                        "k": {
                          "type": "parameter",
                          "default": 1.0
                        }
                      },
                      "equations": [
                        {
                          "lhs": {
                            "op": "D",
                            "args": [
                              "x"
                            ],
                            "wrt": "t"
                          },
                          "rhs": "k"
                        },
                        {
                          "lhs": "x",
                          "rhs": {
                            "op": "*",
                            "args": [
                              "k",
                              2.0
                            ]
                          }
                        }
                      ]
                    }
                  }
                }
                "#,
        )
        .expect("parse fixture");
        let err = crate::problem::esm_problem(&file, (0.0, 1.0), Default::default())
            .expect_err("a doubly-defined unknown must not build");
        let msg = err.to_string();
        assert!(
            msg.contains(crate::diagnostic::codes::EQUATION_COUNT_MISMATCH),
            "{msg}"
        );
        // The unknown and BOTH competing equations are named, so the author can
        // see which two definitions to choose between.
        assert!(msg.contains("'x'"), "{msg}");
        assert!(msg.contains("(dif x)/(dif t) = k"), "{msg}");
        assert!(msg.contains("x = k dot 2"), "{msg}");
        // The flatten that feeds the array runtime refuses too, not just
        // `esm_problem`, and reports the doubly-defined unknown rather than
        // the count it unbalances (esm-spec §4.9.4).
        let flattened = crate::flatten(&file)
            .err()
            .map(|e| e.to_string())
            .expect("the flatten must refuse, not build");
        assert!(
            flattened.contains(crate::diagnostic::codes::EQUATION_COUNT_MISMATCH),
            "{flattened}"
        );
        assert!(flattened.contains("'M.x'"), "{flattened}");
        // Both equations, in the flattened names the canonical text quotes.
        assert!(
            flattened.contains(r#"(dif M"."x)/(dif t) = M"."k"#),
            "{flattened}"
        );
        assert!(flattened.contains(r#"M"."x = M"."k dot 2"#), "{flattened}");

        // The array compiler's flattened entry refuses the same two
        // definitions: add the competing equation after flattening.
        let mut balanced = file.clone();
        balanced.models.as_mut().unwrap()["M"].equations.truncate(1);
        let mut flat = crate::flatten(&balanced).expect("flatten balanced fixture");
        flat.equations.push(
            serde_json::from_value(serde_json::json!({
                "lhs": "M.x",
                "rhs": {"op": "*", "args": ["M.k", 2.0]}
            }))
            .expect("namespaced competing equation"),
        );
        let route = crate::simulate_array::ArrayCompiled::from_flattened(&flat)
            .err()
            .map(|e| e.to_string())
            .expect("the route must refuse, not build");
        assert!(
            route.contains(crate::diagnostic::codes::EQUATION_COUNT_MISMATCH),
            "{route}"
        );
        // …and `validate` refuses the same document, which is what makes this a
        // property of the file rather than of the evaluator.
        let report = crate::validate(&file);
        assert!(!report.is_valid, "validate accepted it");
        assert!(
            report.structural_errors.iter().any(|e| {
                matches!(
                    e.code,
                    crate::validate::StructuralErrorCode::EquationCountMismatch
                )
            }),
            "{:?}",
            report.structural_errors
        );
    }

    #[test]
    fn a_bare_lhs_observed_unknown_is_reported() {
        // esm 1.0.0 unified the two declarations this test used to tell apart.
        // `obs` is defined by a bare-variable-LHS equation, which IS what makes
        // an unknown observed (esm-spec §6.3.1) — the same property that made
        // `G` an "algebraic state" before. Both are eliminable and neither may
        // be offered an IC field, so both are reported.
        let names = algebraic_names_of(
            r#"
                {
                  "esm": "2.0.0",
                  "metadata": {
                    "name": "TestFixture"
                  },
                  "models": {
                    "M": {
                      "variables": {
                        "x": {
                          "type": "unknown",
                          "default": 1.0
                        },
                        "obs": {
                          "type": "unknown"
                        },
                        "k": {
                          "type": "parameter",
                          "default": 1.0
                        }
                      },
                      "equations": [
                        {
                          "lhs": {
                            "op": "D",
                            "args": [
                              "x"
                            ],
                            "wrt": "t"
                          },
                          "rhs": "k"
                        },
                        {
                          "lhs": "obs",
                          "rhs": "x"
                        }
                      ]
                    }
                  }
                }
                "#,
        );
        assert_eq!(names, vec!["M.obs".to_string()]);
    }

    #[test]
    fn an_observed_unknown_needs_no_default() {
        // The same shape as `an_observed_unknowns_default_is_ignored`, except G
        // declares NO default at all — as `NOx = NO + NO2` does in real
        // chemistry, where the sum is defined by its parts and there is nothing
        // sensible to seed it with. The model is perfectly well posed, and a
        // demand for G's initial condition would say otherwise.
        let json = r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "TestFixture"
              },
              "models": {
                "M": {
                  "variables": {
                    "D": {
                      "type": "unknown",
                      "default": 1.0
                    },
                    "G": {
                      "type": "unknown"
                    },
                    "k": {
                      "type": "parameter",
                      "default": 1.0
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "D"
                        ],
                        "wrt": "t"
                      },
                      "rhs": {
                        "op": "*",
                        "args": [
                          {
                            "op": "-",
                            "args": [
                              "k"
                            ]
                          },
                          "G"
                        ]
                      }
                    },
                    {
                      "lhs": "G",
                      "rhs": "D"
                    }
                  ]
                }
              }
            }
            "#;
        let prob = problem_of(json, HashMap::new()).expect("build succeeds");
        let opts = SolveOptions {
            saveat: Some(vec![0.0, 1.0]),
            ..Default::default()
        };
        let sol = solve(&prob, &opts)
            .expect("a defaultless OBSERVED unknown must not block a simulation");

        // `G` is DEFINED by `G = D`, so esm 1.0.0 makes it an observed unknown:
        // it is eliminated rather than integrated, and has no state slot and no
        // initial condition to supply. `D` is the only thing solved for. (The
        // solution still reports `G`, as an observed row after the states.)
        assert!(
            !prob.state_variable_names().iter().any(|n| n.ends_with("G")),
            "an observed unknown is eliminated, not integrated: {:?}",
            prob.state_variable_names()
        );
        assert!(
            sol.state_variable_names.iter().any(|n| n.ends_with("D")),
            "{:?}",
            sol.state_variable_names
        );
        assert!(
            prob.observed_variable_names()
                .iter()
                .any(|n| n.ends_with("G")),
            "G must be reported as an observed: {:?}",
            prob.observed_variable_names()
        );
    }

    /// The other half of the rule: a DIFFERENTIAL state with no way to start
    /// still has to be refused. Relaxing that would silently begin every such
    /// model at zero.
    #[test]
    fn a_defaultless_differential_state_is_still_refused() {
        let json = r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "TestFixture"
              },
              "models": {
                "M": {
                  "variables": {
                    "D": {
                      "type": "unknown"
                    },
                    "k": {
                      "type": "parameter",
                      "default": 1.0
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "D"
                        ],
                        "wrt": "t"
                      },
                      "rhs": {
                        "op": "*",
                        "args": [
                          {
                            "op": "-",
                            "args": [
                              "k"
                            ]
                          },
                          "D"
                        ]
                      }
                    }
                  ]
                }
              }
            }
            "#;
        // Refused at construction, naming the state (esm-spec §11.4).
        let err = problem_of(json, HashMap::new())
            .and_then(|prob| solve(&prob, &SolveOptions::default()))
            .expect_err("a differential state with no initial value must be refused");
        assert!(
            matches!(
                &err,
                SimulateError::Compile(CompileError::MissingInitialValue { slot, .. }) if slot == "D"
            ),
            "expected MissingInitialValue for D, got {err:?}"
        );
    }

    #[test]
    fn an_observed_unknowns_default_is_ignored() {
        // dD/dt = -k*G,  G = D  (so D evolves as exp(-k*t), G tracks D).
        // G's default is deliberately wrong (99.0). Under esm 1.0.0 the
        // bare-LHS equation makes G an OBSERVED unknown: it is eliminated
        // rather than integrated, so the wrong default cannot reach the
        // trajectory at all — a stronger guarantee than the 0.x reconciliation
        // pass, which wrote the default into a state slot and then overwrote
        // it before the first step.
        let json = r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "TestFixture"
              },
              "models": {
                "M": {
                  "variables": {
                    "D": {
                      "type": "unknown",
                      "default": 1.0
                    },
                    "G": {
                      "type": "unknown",
                      "default": 99.0
                    },
                    "k": {
                      "type": "parameter",
                      "default": 1.0
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "D"
                        ],
                        "wrt": "t"
                      },
                      "rhs": {
                        "op": "*",
                        "args": [
                          {
                            "op": "-",
                            "args": [
                              "k"
                            ]
                          },
                          "G"
                        ]
                      }
                    },
                    {
                      "lhs": "G",
                      "rhs": "D"
                    }
                  ]
                }
              }
            }
            "#;
        let prob = problem_of(json, HashMap::new()).expect("build succeeds");
        // Explicit tolerances, not the defaults. The assertion below pins
        // D(1) to exp(-1) within 1e-6, which is a statement about the RHS
        // seeing the right G — not about how tightly the production default
        // integrates. `DEFAULT_RELTOL`/`DEFAULT_ABSTOL` are Julia's `1e-4`/
        // `1e-6` and leave ~4.6e-6 of truncation error over this interval,
        // which is larger than the thing being measured.
        let opts = SolveOptions {
            abstol: Some(1e-12),
            reltol: Some(1e-10),
            saveat: Some(vec![0.0, 1.0]),
            ..Default::default()
        };
        let sol = solve(&prob, &opts).expect("simulate succeeds");

        let d_idx = sol
            .state_variable_names
            .iter()
            .position(|n| n.ends_with("D"))
            .expect("D in solution");
        assert!(
            !prob.state_variable_names().iter().any(|n| n.ends_with("G")),
            "G is observed, so it is eliminated rather than integrated: {:?}",
            prob.state_variable_names()
        );

        assert!(
            (sol.state[d_idx][0] - 1.0).abs() < 1e-12,
            "D(0) should be 1.0, got {}",
            sol.state[d_idx][0]
        );
        // The bogus G default (99.0) never reaches the RHS: had it done so,
        // dD/dt would have started at -99 and D(1) would be nowhere near
        // exp(-1).
        let expected = (-1.0_f64).exp();
        assert!(
            (sol.state[d_idx][1] - expected).abs() < 1e-6,
            "D(1) ≈ exp(-1), got {}",
            sol.state[d_idx][1]
        );
    }
}
