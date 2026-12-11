import Mathlib.Analysis.SpecialFunctions.ExpDeriv
import Mathlib.Tactic.FinCases
import Mathlib.Tactic.NormNum
import Mathlib.Tactic.Ring

/-! Exact real reference for the four-cell periodic heat fixture
(`tests/conformance/pde_simulation/fixtures/diffusion_1d_periodic_n4.esm`).
The coefficient `α` is diffusivity divided by squared cell width. -/

namespace Esm.Simulation.PeriodicHeat

/-- The periodic second difference, scaled by diffusivity over squared cell width. -/
noncomputable def tendency (α : ℝ) (u : Fin 4 → ℝ) (cell : Fin 4) : ℝ :=
  α * (u (cell + 3) - 2 * u cell + u (cell + 1))

private noncomputable def mean (initial : Fin 4 → ℝ) : ℝ :=
  (initial 0 + initial 1 + initial 2 + initial 3) / 4

private noncomputable def slowMode (initial : Fin 4 → ℝ) (cell : Fin 4) : ℝ :=
  (initial cell - initial (cell + 2)) / 2

private noncomputable def alternatingMode (initial : Fin 4 → ℝ) (cell : Fin 4) : ℝ :=
  (initial cell - initial (cell + 1) + initial (cell + 2) - initial (cell + 3)) / 4

/-- The real trajectory is a constant mean plus modes with rates `-2α` and `-4α`. -/
noncomputable def trajectory (α : ℝ) (initial : Fin 4 → ℝ) (time : ℝ) (cell : Fin 4) : ℝ :=
  mean initial + slowMode initial cell * Real.exp ((-2 * α) * time) +
    alternatingMode initial cell * Real.exp ((-4 * α) * time)

/-- The modal formula reproduces every initial condition and satisfies the
periodic heat stencil at every real time. -/
theorem trajectory_solves (α : ℝ) (initial : Fin 4 → ℝ) :
    trajectory α initial 0 = initial ∧
      ∀ (time : ℝ) (cell : Fin 4),
        HasDerivAt (fun t => trajectory α initial t cell)
          (tendency α (trajectory α initial time) cell) time := by
  constructor
  · funext cell
    fin_cases cell <;>
      norm_num [trajectory, mean, slowMode, alternatingMode, Fin.add_def] <;> ring
  · intro time cell
    have slow := ((hasDerivAt_const_mul (x := time) (-2 * α)).exp).const_mul (slowMode initial cell)
    have alternating :=
      ((hasDerivAt_const_mul (x := time) (-4 * α)).exp).const_mul (alternatingMode initial cell)
    have derivative := ((hasDerivAt_const time (mean initial)).add slow).add alternating
    convert derivative using 1 <;> try rfl
    fin_cases cell <;>
      norm_num [tendency, trajectory, mean, slowMode, alternatingMode, Fin.add_def] <;> ring

end Esm.Simulation.PeriodicHeat
