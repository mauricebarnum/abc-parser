# Shared Test Corpus

This directory holds static ABC corpus datasets shared across workspace crates.
Corpus runners scan `.abc` files recursively in sorted order and ignore
non-`.abc` files such as `README.md`.

## Layout

- `local/` — Small locally authored fixture files (`invalid_syntax.abc`,
  `valid_simple.abc`, `warnings_showcase.abc`).

Per-crate expected outputs and ignore lists live inside each crate's test
directory (for example, `abc-parser/tests/corpus/` and
`abc-lint/tests/corpus/`).
