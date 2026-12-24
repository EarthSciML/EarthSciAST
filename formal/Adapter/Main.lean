import Adapter.Determinism
import Adapter.Templates
import Adapter.Static
import Adapter.Units
import Adapter.Doc
import Adapter.Expressions
import Adapter.CanonicalExpr
import Adapter.Rewrite
import Adapter.Conservation
import Adapter.Flatten

/-! The `esm-lean` adapter: `esm-lean <mode> <args>…`. Each mode reads the same
fixture files the binding adapters read and prints the same result JSON. -/

def usage : String :=
  "usage: esm-lean <mode> <args>…\n" ++
  "modes:\n" ++
  "  templates <document.esm> [model [case.json]] evaluate the apply_operator equations of a document\n" ++
  "  rewrite-templates [--expanded|--emitted] <document.esm> <component> lower its expression roots\n" ++
  "  rewrite-templates [--expanded|--emitted] --document <document.esm> lower the whole document\n" ++
  "  certify conservation <document.esm> [component] resolve local mounts and compute exact reaction conservation laws\n" ++
  "  flatten <document.esm>       flatten a supported scalar document\n" ++
  "  static-assertions <doc.esm> <model> evaluate requested static assertions (JSON on stdin)\n" ++
  "  static-assertions-jsonl <model> evaluate static assertions for a stream of ESM documents\n" ++
  "  recurrences                report the recurrences of the ESM documents in a JSON array on stdin\n" ++
  "  units <unit_verdicts.json> resolve every unit string in a unit-registry golden\n" ++
  "  expressions <fixture.json> … parse and emit bare expressions for property-corpus conformance\n" ++
  "  canon <doc.esm>              print a document in canonical form (compact JSON)\n" ++
  "  canonical-json <expr.json>   emit the RFC §5.4 canonical expression\n" ++
  "  print-md <doc.esm>           print a document as Markdown\n" ++
  "  parse-md <doc.md>            read a Markdown document, print its canonical JSON\n" ++
  "  print-typ <doc.esm>          print a document as Typst\n" ++
  "  parse-typ <doc.typ>          read a Typst document, print its canonical JSON\n" ++
  "  doc-round-trip <doc.esm> <output-stem> check both source formats and write the rendered files\n" ++
  "  determinism --manifest <manifest.json> --output <result.json> run the exact relational producers\n"

def main (args : List String) : IO UInt32 := do
  match args with
  | "determinism" :: rest => Adapter.Determinism.main rest
  | "templates" :: rest => Adapter.Templates.main rest
  | "rewrite-templates" :: rest => Adapter.Rewrite.main rest
  | "certify" :: "conservation" :: rest => Adapter.Conservation.main rest
  | "flatten" :: rest => Adapter.Flatten.main rest
  | "static-assertions" :: rest => Adapter.Static.main rest
  | "static-assertions-jsonl" :: rest => Adapter.Static.batch rest
  | "recurrences" :: rest => Adapter.Static.recurrences rest
  | "units" :: rest => Adapter.Units.main rest
  | "expressions" :: rest => Adapter.Expressions.main rest
  | "doc-round-trip" :: rest => Adapter.Doc.roundTrip rest
  | m :: rest =>
    if m == "canonical-json" then Adapter.CanonicalExpr.main rest
    else if m ∈ ["canon", "print-md", "parse-md", "print-typ", "parse-typ"] then Adapter.Doc.main m rest
    else do IO.eprint usage; return 2
  | [] => IO.eprint usage; return 2
