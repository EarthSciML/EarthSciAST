# `data_source_reader_unresolved`: a source with no reader is refused, not skipped

Normative: esm-spec §8.1.1 and the §9.6.6 row for `data_source_reader_unresolved`.

`providers_from_document` builds a provider for each parameter that reads a
data source, using the reader the source names in `metadata.esio_format`, or,
when it names none, the reader inferred from the extension of its
`url_template` (`.nc` netcdf, `.tif`/`.tiff` geotiff, `.csv` csv; esm-spec
§8.1.1 gives the exact rule). A source the call builds that has neither is
refused with `data_source_reader_unresolved`, and the message names the
source. The call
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
| `reader_inferred_from_extension` | `reader_inferred_from_extension.esm` | none | the provider `Forcing.k` (`.nc`) |
| `reader_not_inferred_from_extension` | `reader_not_inferred_from_extension.esm` | none | refused, naming `Wind` (`.csv.gz`) |
| `reader_not_inferred_from_unbound_extension` | `extension_placeholder.esm` | none | refused, naming `Wind` (`{ext}`) |
| `reader_inferred_after_mount_binding` | `mount_extension.esm` | none | the provider `Forcing.k` after the mount binds `ext` to `nc` |

The `*_without_reader.esm` fixtures have locations with no extension. No case
reads a file: each refusal comes before any read, building a provider reads
nothing, and `unread_source_no_loaders_named` has nothing to read.

The manifest's `inference` table pins the extension rule itself. Each entry
gives a source's `metadata` (absent means none) and `url_template`, and the
`reader` the binding's reader-resolution function returns, `null` for none.
It covers case, the query string and fragment, placeholders, double
extensions, and an explicit `esio_format` winning over the extension.

Consumed by `pkg/EarthSciAST.jl/test/data_source_reader_unresolved_conformance_test.jl`
(`EarthSciAST.reader_format`),
`pkg/earthsci-ast-py/tests/test_data_source_reader_unresolved_conformance.py`
(`earthsci_ast.data_sources.esio_provider.reader_format`) and
`pkg/earthsci-ast-rs/tests/data_source_reader_unresolved_conformance.rs`
(`earthsci_ast::esio_provider::reader_format`). Go and TypeScript build no
providers, have no reader-resolution function, and only register the code.
