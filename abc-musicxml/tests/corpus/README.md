# `abc-musicxml` Corpus Tests

This directory holds the `abc-musicxml`-specific configuration and curated golden
`.musicxml` snapshots used by `abc-musicxml/tests/corpus_invariants.rs`:

- `ignore.txt`: optional ignore list (relative paths or file names under
  `testdata/corpus/`).
- `expected/*.musicxml`: curated MusicXML 4.0 golden snapshots drawn from
  `testdata/corpus/local/` and `testdata/corpus/nottingham_database/`.

## Test Suites

- `corpus_musicxml_xsd_semantic_and_provenance_invariants`:
  Lowers every tune across `testdata/corpus/` under both
  `AnnotationLevel::Verbose` and `AnnotationLevel::None`, validating every
  output against the vendored W3C MusicXML 4.0 `musicxml.xsd` schema via
  `oxixml-schema`, checking `<part-list>`/`<part>` and positive
  `<divisions>`/`<duration>` invariants, verifying lossless `decode_xml_comment`
  provenance round-trips, and asserting that stripping provenance comments from
  `Verbose` matches `None` byte-for-byte.
- `corpus_curated_golden_musicxml`:
  Compares 15 representative tunes from `local/` and `nottingham_database/`
  against checked-in `.musicxml` snapshots in `expected/`, emitting a context
  diff on any mismatch.

## Environment Variables

- `ABC_CORPUS_FILTER=<substring>`: restrict invariant or golden runs to matching
  paths or snapshot names.
- `ABC_CORPUS_JOBS=<n>`: override the worker thread count for the invariant
  pipeline.
- `ABC_CORPUS_NO_IGNORE=1`: ignore `ignore.txt`.
- `ABC_CORPUS_IGNORE_FILE=<path>`: use an alternate ignore list file.
- `ABC_CORPUS_UPDATE=1`: regenerate `expected/*.musicxml` for curated goldens:

  ```sh
  ABC_CORPUS_UPDATE=1 cargo nextest run -p abc-musicxml --test corpus_invariants corpus_curated_golden_musicxml
  ```
