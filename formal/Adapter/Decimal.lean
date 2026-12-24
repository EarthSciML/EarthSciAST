import Esm.Float64.Shortest

/-! Shared binary64 rendering for the document and expression adapters. -/

namespace Adapter.Doc

export Esm.F64.Decimal (toBinary64 scale10 pow10Le natDigits shortest)

end Adapter.Doc
