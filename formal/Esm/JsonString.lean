import Lean.Data.Json

namespace Esm.JsonString

/-- Compact UTF-8 JSON string spelling of every byte comparison. -/
def quote (s : String) : String :=
  (s.foldl (fun acc c =>
    match c with
    | '\t' => acc ++ "\\t"
    | '\x08' => acc ++ "\\b"
    | '\x0c' => acc ++ "\\f"
    | _ => Lean.Json.escape (String.singleton c) acc) "\"").push '"'

end Esm.JsonString
