import Esm.Expr.Core

/-! Binary32 as a scalar type of the evaluator: every operation rounds once to
binary32 (esm-spec §11.3.1). A JSON number denotes a binary64 value, and that
value rounds where it enters the evaluation. -/

namespace Esm.Expr

open Esm.Closed

instance : Scalar Float32 where
  nan := (0.0 : Float32) / 0.0
  add := (· + ·)
  sub := (· - ·)
  mul := (· * ·)
  div := (· / ·)
  le := fun a b => a ≤ b
  lt := fun a b => a < b
  isNaN := Float32.isNaN
  ltExtrema := fun a b => decide (a < b) || (a.toBits == 0x80000000 && b.toBits == 0)

instance : Lits Float32 where
  ofDec m e := (Esm.F64.Decimal.toFloat m e).toFloat32
  toInt? x := Lits.toInt? x.toFloat
  infinitySign x := Lits.infinitySign x.toFloat

instance : Elem Float32 where
  floor := Float32.floor
  ceil := Float32.ceil
  exp := Float32.exp
  log := Float32.log
  log10 := Float32.log10
  pow := Float32.pow
  tan := Float32.tan
  abs := Float32.abs
  neg := fun x => -x
  sqrt := Float32.sqrt
  sin := Float32.sin
  cos := Float32.cos
  atan2 := Float32.atan2

/-- A value with every number converted. An array in the middle of its sweep is
only bound while the sweep runs, in one precision, and converts to one with no
published cell. -/
def Val.mapNumbers {α β : Type} (f : α → β) : Val α → Val β
  | .num v => .num (f v)
  | .arr1 v => .arr1 (v.map f)
  | .arr2 v => .arr2 (v.map (·.map f))
  | .arr3 v => .arr3 (v.map (·.map (·.map f)))
  | .shaped dims cells => .shaped dims (cells.map (Val.mapNumbers f))
  | .inf neg => .inf neg
  | .raggedSet rank offsets values => .raggedSet rank offsets values
  | .sweep dims _ => .sweep dims fun _ => none

end Esm.Expr
