import Mathlib.Analysis.Real.Sqrt
import Mathlib.Analysis.SpecialFunctions.ExpDeriv
import Mathlib.Tactic.FinCases
import Mathlib.Tactic.LinearCombination
import Mathlib.Tactic.NormNum
import Mathlib.Tactic.Ring

/-! Exact real reference for the eight-cell periodic heat fixture
(`tests/conformance/pde_simulation/fixtures/diffusion_1d_periodic_n8.esm`).
The coefficient `α` is diffusivity divided by squared cell width. -/

namespace Esm.Simulation.PeriodicHeatEight

private noncomputable def neighbors (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  u (cell + 7) + u (cell + 1)

/-- The periodic second difference on eight cells. -/
noncomputable def tendency (α : ℝ) (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  α * (neighbors u cell - 2 * u cell)

private noncomputable def mean (u : Fin 8 → ℝ) : ℝ :=
  (u 0 + u 1 + u 2 + u 3 + u 4 + u 5 + u 6 + u 7) / 8

private noncomputable def quarterMode (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  (u cell - u (cell + 2) + u (cell + 4) - u (cell + 6)) / 4

private noncomputable def alternating (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  (u cell - u (cell + 1) + u (cell + 2) - u (cell + 3) +
    u (cell + 4) - u (cell + 5) + u (cell + 6) - u (cell + 7)) / 8

private noncomputable def oppositeDifference (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  u cell - u (cell + 4)

private noncomputable def neighborDifference (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  u (cell + 1) - u (cell + 3) - u (cell + 5) + u (cell + 7)

private noncomputable def oddMode (frequency : ℝ) (u : Fin 8 → ℝ) (cell : Fin 8) : ℝ :=
  oppositeDifference u cell / 4 + frequency * neighborDifference u cell / 8

private theorem neighbors_quarterMode (u : Fin 8 → ℝ) (cell : Fin 8) :
    neighbors (quarterMode u) cell = 0 := by
  fin_cases cell <;> norm_num [neighbors, quarterMode, Fin.add_def] <;> ring

private theorem neighbors_alternating (u : Fin 8 → ℝ) (cell : Fin 8) :
    neighbors (alternating u) cell = -2 * alternating u cell := by
  fin_cases cell <;> norm_num [neighbors, alternating, Fin.add_def] <;> ring

/-- The odd modes have neighbor-sum eigenvalues `√2` and `-√2`. -/
private theorem neighbors_oddMode (frequency : ℝ) (square : frequency ^ 2 = 2)
    (u : Fin 8 → ℝ) (cell : Fin 8) :
    neighbors (oddMode frequency u) cell = frequency * oddMode frequency u cell := by
  have opposite : neighbors (oppositeDifference u) cell = neighborDifference u cell := by
    fin_cases cell <;> norm_num [neighbors, oppositeDifference, neighborDifference, Fin.add_def] <;>
      ring
  have adjacent : neighbors (neighborDifference u) cell = 2 * oppositeDifference u cell := by
    fin_cases cell <;> norm_num [neighbors, oppositeDifference, neighborDifference, Fin.add_def] <;>
      ring
  simp only [neighbors, oddMode] at *
  linear_combination opposite / 4 + frequency * adjacent / 8 -
    neighborDifference u cell / 8 * square

/-- The five real mode families of the eight-cell periodic heat trajectory. -/
noncomputable def trajectory (α : ℝ) (initial : Fin 8 → ℝ) (time : ℝ) (cell : Fin 8) : ℝ :=
  mean initial +
    oddMode (Real.sqrt 2) initial cell * Real.exp (((Real.sqrt 2 - 2) * α) * time) +
    quarterMode initial cell * Real.exp ((-2 * α) * time) +
    oddMode (-Real.sqrt 2) initial cell * Real.exp (((-Real.sqrt 2 - 2) * α) * time) +
    alternating initial cell * Real.exp ((-4 * α) * time)

/-- The eight-cell modal formula reproduces every initial field and satisfies
the periodic heat stencil at every real time. -/
theorem trajectory_solves (α : ℝ) (initial : Fin 8 → ℝ) :
    trajectory α initial 0 = initial ∧
      ∀ (time : ℝ) (cell : Fin 8),
        HasDerivAt (fun t => trajectory α initial t cell)
          (tendency α (trajectory α initial time) cell) time := by
  constructor
  · funext cell
    fin_cases cell <;>
      norm_num [trajectory, mean, oddMode, oppositeDifference, neighborDifference,
        quarterMode, alternating, Fin.add_def] <;> ring
  · intro time cell
    have positiveSquare : Real.sqrt 2 ^ 2 = 2 := Real.sq_sqrt (by norm_num)
    have negativeSquare : (-Real.sqrt 2) ^ 2 = 2 := by
      rw [neg_sq, positiveSquare]
    have slowNeighbors := neighbors_oddMode (Real.sqrt 2) positiveSquare initial cell
    have fastNeighbors := neighbors_oddMode (-Real.sqrt 2) negativeSquare initial cell
    have quarterNeighbors := neighbors_quarterMode initial cell
    have alternatingNeighbors := neighbors_alternating initial cell
    have slow :=
      ((hasDerivAt_const_mul (x := time) ((Real.sqrt 2 - 2) * α)).exp).const_mul
        (oddMode (Real.sqrt 2) initial cell)
    have quarter :=
      ((hasDerivAt_const_mul (x := time) (-2 * α)).exp).const_mul (quarterMode initial cell)
    have fast :=
      ((hasDerivAt_const_mul (x := time) ((-Real.sqrt 2 - 2) * α)).exp).const_mul
        (oddMode (-Real.sqrt 2) initial cell)
    have alternatingDerivative :=
      ((hasDerivAt_const_mul (x := time) (-4 * α)).exp).const_mul (alternating initial cell)
    have derivative :=
      ((((hasDerivAt_const time (mean initial)).add slow).add quarter).add fast).add
        alternatingDerivative
    convert derivative using 1 <;> try rfl
    simp only [tendency, trajectory, neighbors] at *
    linear_combination
      α * Real.exp (((Real.sqrt 2 - 2) * α) * time) * slowNeighbors +
      α * Real.exp ((-2 * α) * time) * quarterNeighbors +
      α * Real.exp (((-Real.sqrt 2 - 2) * α) * time) * fastNeighbors +
      α * Real.exp ((-4 * α) * time) * alternatingNeighbors

end Esm.Simulation.PeriodicHeatEight
