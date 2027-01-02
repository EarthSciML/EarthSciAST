An ESM document can be written as a Markdown (`.md`) or Typst (`.typ`) source
file as well as `.esm` JSON. This chapter specifies those source formats: the
notation tables, the LaTeX and Typst math grammars, the value codecs (JSON, the
strict YAML subset, Typst dictionaries) and the unit spellings. It is not a
description of a Lean model; it *is* the Lean model, `formal/` in the
EarthSciAST repository, rendered page by page.

The `Esm.Document` modules, with `Esm.Units.Canonical` and `Esm.Units.Typeset`
for the unit spellings, are the authority for these formats: `esm-spec.md` only
points here, and a change to the notation is a change to the modules first.
`Esm.Units.Registry`, `Esm.Units.Grammar` and `Esm.Units.Core` likewise define the
unit symbols and the unit-string grammar (`esm-spec.md` §4.8.1 and §4.8.2 point to
them). The remaining `Esm.Units` modules model dimensional analysis, which
`esm-spec.md` §4.8.3 onward still defines. Every proof
is checked by Lean in EarthSciAST's CI (the `formal` workflow; `formal/README.md`
explains how to build it locally).
