import Adapter.OrderedJson
import Adapter.SubsystemMounts
import Esm.Reactions.Conservation
import Lean.ToExpr
import Lean.Util.Path

/-! Certify conservation in the mass-action tendency of one reaction component.
The document reader keeps the authored species order and canonical decimal
numbers. The calculation and certificate use exact rationals. -/

namespace Adapter.Conservation

open Esm.Document Esm.Reactions

private def rational : JNum → ℚ
  | .int value => value
  | .dec negative digits exponent =>
    let power := exponent + 1 - (digits.length : Int)
    let value := (JNum.digitsVal digits : ℚ) * 10 ^ power.toNat / 10 ^ (-power).toNat
    if negative then -value else value

private def fields (value : Json) (description : String) :
    Except String (List (String × Json)) :=
  match value with
  | .obj entries => pure entries
  | _ => throw s!"{description} must be an object"

private def readSide (species : Array String) (side : String) (value : Json) :
    Except String (List (Term (Fin species.size))) := do
  if let .null := value then return []
  let .arr terms := value | throw s!"{side} must be an array or null"
  terms.mapM fun term => do
    let properties ← fields term side
    let some (.str name) := properties.lookup "species" | throw s!"{side} term is missing its species"
    let some index := species.findFinIdx? (· == name) | throw s!"{side}: unknown species '{name}'"
    let some (.num coefficient) := properties.lookup "stoichiometry" |
      throw s!"{side}: expected a numeric stoichiometry for '{name}'"
    let value := rational coefficient
    if positive : 0 < value then return ⟨index, value, positive⟩
    else throw s!"{side}: stoichiometry for '{name}' must be positive"

private def readReaction (species : Array String) (index : Nat) (value : Json) :
    Except String (Reaction (Fin species.size)) := do
  let description := s!"reaction {index + 1}"
  let properties ← fields value description
  let some substrates := properties.lookup "substrates" | throw s!"{description}: missing substrates"
  let some products := properties.lookup "products" | throw s!"{description}: missing products"
  return ⟨← readSide species (description ++ " substrates") substrates,
    ← readSide species (description ++ " products") products⟩

private structure ReactionSystem where
  species : Array String
  reservoir : Fin species.size → Bool
  reactions : Array (Reaction (Fin species.size))

private def readSystem (component : Json) : Except String ReactionSystem := do
  let properties ← fields component "reaction system"
  let some species := properties.lookup "species" | throw "reaction system has no species object"
  let declarations ← fields species "species"
  let species := (declarations.map Prod.fst).toArray
  let reservoirs ← declarations.toArray.mapM fun (name, spec) => do
    let properties ← fields spec s!"species '{name}'"
    match properties.lookup "constant" with
    | none => pure false
    | some (.bool constant) => pure constant
    | some _ => throw s!"species '{name}': constant must be boolean"
  let some (.arr reactions) := properties.lookup "reactions"
    | throw "reaction system must have a reactions array"
  let reactions ← reactions.toArray.mapIdxM (readReaction species)
  return { species, reservoir := fun i => reservoirs[i.val]!, reactions }

private def selectSystem (document : Json) (name : Option String) :
    Except String (String × Json) := do
  let properties ← fields document "document"
  let systems ← match properties.lookup "reaction_systems" with
    | some systems => fields systems "reaction_systems"
    | none => pure []
  match name, systems with
  | some name, _ =>
    -- A dotted name is a component path (§4.6): its first segment is a
    -- top-level model or reaction system, each later one a `subsystems` key,
    -- so a reaction system mounted below a model can be certified too.
    let tops := match properties.lookup "models" with
      | some (.obj models) => models ++ systems
      | _ => systems
    let first :: rest := name.splitOn "." | throw s!"unknown reaction system '{name}'"
    let some top := tops.lookup first | throw s!"unknown reaction system '{name}'"
    let component ← rest.foldlM (init := top) fun component key => do
      let some (.obj children) := (← fields component s!"component '{name}'").lookup "subsystems"
        | throw s!"unknown reaction system '{name}'"
      let some child := children.lookup key | throw s!"unknown reaction system '{name}'"
      pure child
    pure (name, component)
  | none, [entry] => pure entry
  | none, [] => throw "document has no reaction systems"
  | none, _ => throw "document has more than one reaction system, specify a component"

/-- Submit a concrete equality to the kernel. The proof is reflexivity, which
has the required type only if the exact checker reduces to true. -/
private def requireKernelCheck (environment : Lean.Environment) (check : Lean.Expr) : IO Unit := do
  let boolean := Lean.mkConst ``Bool
  let truth := Lean.mkConst ``Bool.true
  let declaration := Lean.Declaration.thmDecl {
    name := `conservationCertificate
    levelParams := []
    type := Lean.mkApp3 (Lean.mkConst ``Eq [1]) boolean check truth
    value := Lean.mkApp2 (Lean.mkConst ``Eq.refl [1]) boolean truth
  }
  match environment.addDeclCore 0 10000 declaration none with
  | .ok _ => pure ()
  | .error _ => throw (IO.userError "Lean kernel rejected the generated conservation certificate")

private def certificateEnvironment : IO Lean.Environment := do
  let bin ← IO.appDir
  let build := bin.parent.getD bin
  let sysroot ← match ← IO.getEnv "LEAN_SYSROOT" with
    | some root => pure root
    | none =>
      let project := build.parent.bind System.FilePath.parent
      let root ← IO.Process.run { cmd := "lean", args := #["--print-prefix"], cwd := project }
      pure root.trimAscii.copy
  Lean.initSearchPath sysroot [build / "lib/lean"]
  Lean.importModules #[{ module := `Esm.Reactions.CertificateChecker }] {}

private def certificateBlockSize : Nat := 32

private def checkColumnBlocks (environment : Lean.Environment)
    (checks : Array (ℚ × List (ℚ × ℚ))) : IO Unit := do
  -- Reuse the imported environment and discard each block's reduction
  -- state before the next one, independently of mechanism size.
  let checks := nontrivialDotChecks checks
  let blockSize := certificateBlockSize
  let blocks := (checks.size + blockSize - 1) / blockSize
  for block in [0:blocks] do
    let start := block * blockSize
    let entries := checks.extract start (start + blockSize)
    requireKernelCheck environment (Lean.mkApp (Lean.mkConst ``checkWeightedDots) (Lean.toExpr entries))

private def checkUnitRows {width : Nat} (environment : Lean.Environment)
    (columns : Array (Nat × List (Fin width × ℚ))) (rows : Array (Array ℚ)) : IO Unit := do
  for row in [0:rows.size] do
    checkColumnBlocks environment (prepareUnitRow row columns rows[row]!)

private def checkInKernel {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) (candidate : BasisCertificate species reactions) :
    IO Unit := do
  unless candidate.basis.size == candidate.free.size && candidate.inverse.size == candidate.pivot.size do
    throw (IO.userError "conservation certificate dimensions do not match its coordinates")
  let environment ← certificateEnvironment
  let ordered := orderedSpeciesCoordinates candidate.free candidate.pivot
  let cover := Lean.mkApp2 (Lean.mkConst ``checkOrderedSpecies) (Lean.toExpr species) (Lean.toExpr ordered)
  requireKernelCheck environment cover
  checkUnitRows environment (freeCoordinateColumns (fun i => candidate.free[i])) candidate.basis
  checkUnitRows environment (pivotMinorColumns matrix (fun i => candidate.pivot[i]) candidate.reaction)
    candidate.inverse
  let columns := Array.ofFn (sparseColumn matrix)
  for weights in candidate.basis do
    unless weights.size == species do
      throw (IO.userError "conservation vector dimension does not match declared species")
    checkColumnBlocks environment (prepareConservationRow columns weights)

private def certify (file : System.FilePath) (component : Option String) : IO Unit := do
  let authored ← IO.ofExcept (OrderedJson.parse (← IO.FS.readFile file))
  let resolved ← SubsystemMounts.resolve file authored
  let document ← match resolved with
    | .ok document => pure document
    | .error error => throw (IO.userError s!"{error.code}: {error.detail}")
  let (name, value) ← IO.ofExcept (selectSystem document component)
  let system ← IO.ofExcept (readSystem value)
  let matrix := tendencyMatrix (fun (j : Fin system.reactions.size) => system.reactions[j])
    system.reservoir
  let some candidate := generateBasisCertificate matrix
    | throw (IO.userError "could not generate a conservation certificate")
  checkInKernel matrix candidate
  IO.println (Lean.Json.mkObj [
    ("component", .str name),
    ("species", .arr (system.species.map Lean.Json.str)),
    ("reaction_count", Lean.toJson system.reactions.size),
    ("basis", .arr (candidate.basis.map fun row => .arr (row.map fun weight => .str (toString weight))))
  ]).compress

def main (args : List String) : IO UInt32 := do
  let (file, component) ← match args with
    | [file] => pure (file, none)
    | [file, name] => pure (file, some name)
    | _ =>
      IO.eprintln "usage: esm-lean certify conservation <file.esm> [component]"
      return 2
  try
    certify file component
    return 0
  catch error =>
    IO.eprintln s!"{file}: {error}"
    return 1

end Adapter.Conservation
