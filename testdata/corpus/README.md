# Shared Test Corpus

This directory holds static ABC corpus datasets shared across workspace crates.
Corpus runners scan `.abc` files recursively in sorted order and ignore
non-`.abc` files such as `README.md`, `PROVENANCE.*.md`, and upstream notes.

## Layout

- `local/` — Small locally authored fixture files (`invalid_syntax.abc`,
  `valid_simple.abc`, `warnings_showcase.abc`).
- `nottingham_database/` — Nottingham Music Database (14 `.abc` files / 1,037
  tunes, from `http://ifdo.ca/~seymour/nottingham/nottingham_database.zip`),
  including upstream `NOTES.txt` and `nottingham.html`.
- `PROVENANCE.<dataset>.md` — Download origin, hash, and timestamp recorded
  alongside each imported dataset (e.g., `PROVENANCE.nottingham_database.md`).

Per-crate expected outputs and ignore lists live inside each crate's test
directory (for example, `abc-parser/tests/corpus/` and
`abc-lint/tests/corpus/`).
