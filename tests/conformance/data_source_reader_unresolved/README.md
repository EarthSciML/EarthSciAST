# `data_source_reader_unresolved`: a source with no reader is refused, not skipped

Normative: esm-spec §8.1.1 and the §9.6.6 row for `data_source_reader_unresolved`.

`providers_from_document` builds a provider for each parameter that reads a
data source, using the reader the source names in `metadata.esio_format`. A
source the call builds that names no reader and has no inferable format is refused with
`data_source_reader_unresolved`, and the message names the source. The call
builds a source when the caller names it in `loaders`, or, when the caller
names no loaders, when a parameter reads it. Skipping such a source would leave
its consumers on their declared `default`, which a consumer cannot tell from
data.

| Case | Fixture | `loaders` | Expected |
|---|---|---|---|
| `consumed_source_no_loaders_named` | `consumed_source_without_reader.esm` | none | refused, naming `Wind` |
| `reaction_system_source_no_loaders_named` | `reaction_system_source_without_reader.esm` | none | refused, naming `Wind` |
| `consumed_source_named` | `consumed_source_without_reader.esm` | `["Wind"]` | refused, naming `Wind` |
| `unread_source_named` | `unread_source_without_reader.esm` | `["Wind"]` | refused, naming `Wind` |
| `unread_source_no_loaders_named` | `unread_source_without_reader.esm` | none | no providers |

No case reads a file: each refusal comes before any read, and the last case
has nothing to read.

Consumed by `pkg/EarthSciAST.jl/test/data_source_reader_unresolved_conformance_test.jl`,
`pkg/earthsci-ast-py/tests/test_data_source_reader_unresolved_conformance.py` and
`pkg/earthsci-ast-rs/tests/data_source_reader_unresolved_conformance.rs`. Go and
TypeScript build no providers and only register the code.
