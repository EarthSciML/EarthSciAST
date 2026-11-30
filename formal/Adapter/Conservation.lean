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
  let some systems := properties.lookup "reaction_systems"
    | throw "document has no reaction systems"
  let systems ← fields systems "reaction_systems"
  match name, systems with
  | some name, _ =>
    let some component := systems.lookup name | throw s!"unknown reaction system '{name}'"
    pure (name, component)
  | none, [entry] => pure entry
  | none, [] => throw "document has no reaction systems"
  | none, _ => throw "document has more than one reaction system, specify a component"

/-- Submit a concrete equality to the kernel. The proof is reflexivity, which
has the required type only if the exact checker reduces to true. -/
private def checkInKernel (species : Nat) (columns : Array (List (Fin species × ℚ)))
    (basis : Array (Array ℚ)) : IO Unit := do
  let bin ← IO.appDir
  let build := bin.parent.getD bin
  let sysroot ← match ← IO.getEnv "LEAN_SYSROOT" with
    | some root => pure root
    | none =>
      let project := build.parent.bind System.FilePath.parent
      let root ← IO.Process.run { cmd := "lean", args := #["--print-prefix"], cwd := project }
      pure root.trimAscii.copy
  Lean.initSearchPath sysroot [build / "lib/lean"]
  let environment ← Lean.importModules #[{ module := `Esm.Reactions.CertificateChecker }] {}
  let boolean := Lean.mkConst ``Bool
  let truth := Lean.mkConst ``Bool.true
  let proof := Lean.mkApp2 (Lean.mkConst ``Eq.refl [1]) boolean truth
  -- Each kernel declaration checks one vector over one block of columns.
  -- Reuse the imported environment and let each declaration's reduction
  -- state go before the next block, independently of mechanism size.
  let blockSize := 32
  let blocks := max 1 ((columns.size + blockSize - 1) / blockSize)
  for weights in basis do
    let vector := Lean.toExpr #[weights]
    for block in [0:blocks] do
      let start := block * blockSize
      let entries := columns.extract start (start + blockSize)
      let check := Lean.mkAppN (Lean.mkConst ``checkSparseBasis)
        #[Lean.toExpr species, Lean.toExpr entries, vector]
      let statement := Lean.mkApp3 (Lean.mkConst ``Eq [1]) boolean check truth
      let declaration := Lean.Declaration.thmDecl {
        name := `conservationCertificate
        levelParams := []
        type := statement
        value := proof
      }
      match environment.addDeclCore 0 10000 declaration none with
      | .ok _ => pure ()
      | .error _ => throw (IO.userError "Lean kernel rejected the generated conservation certificate")

private def certify (file : System.FilePath) (component : Option String) : IO Unit := do
  let authored ← IO.ofExcept (OrderedJson.parse (← IO.FS.readFile file))
  let resolved ← SubsystemMounts.resolve file authored (fun document _ => .ok document)
  let document ← match resolved with
    | .ok document => pure document
    | .error error => throw (IO.userError s!"{error.code}: {error.detail}")
  let (name, value) ← IO.ofExcept (selectSystem document component)
  let system ← IO.ofExcept (readSystem value)
  let matrix := tendencyMatrix (fun (j : Fin system.reactions.size) => system.reactions[j])
    system.reservoir
  let basis := leftKernelBasis matrix
  let columns := Array.ofFn (sparseColumn matrix)
  checkInKernel system.species.size columns basis
  IO.println (Lean.Json.mkObj [
    ("component", .str name),
    ("species", .arr (system.species.map Lean.Json.str)),
    ("basis", .arr (basis.map fun row => .arr (row.map fun weight => .str (toString weight))))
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
