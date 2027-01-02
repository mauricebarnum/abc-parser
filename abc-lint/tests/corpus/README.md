# `abc-lint` Corpus Expectations

Per-file expected logs and ignore list for `abc-lint/tests/corpus.rs`.
Shared ABC corpus files live at the workspace root in `testdata/corpus/`.

## Layout

- `expected/<relative-input-path>.log` — Expected output presence, errors, and
  warnings (`kind`, `span`, `message`) logged by `abc_lint` with maximum
  warnings (`LintOptions::max_warnings()`) for each `.abc` file under
  `testdata/corpus/`.
- `ignore.txt` — Optional default ignore list. Blank lines and `#` comments
  are ignored. An entry without `/` matches a file name anywhere under
  `testdata/corpus/`; an entry containing `/` matches the normalized relative
  path (e.g. `local/invalid_syntax.abc`).

## Running

`abc-lint/tests/corpus.rs` uses the shared `corpus-harness` concurrent
whole-file runner to execute two corpus tests:

1. `corpus_matches_expected_output` — By default compares output presence and
   diagnostic structure (`ERROR`/`WARNING`, `ErrorKind`, `span`) so cosmetic
   message rewordings do not cause false-positive failures. Set
   `ABC_CORPUS_CHECK_MESSAGES=1` for exact byte-for-byte comparison including
   diagnostic message text.
2. `corpus_fix_document_is_valid_and_idempotent` — Verifies that `fix_document`
   produces valid strict ABC 2.1 output and is idempotent on every fixable
   tune across the corpus.

```bash
# Run all corpus tests across all available cores
cargo nextest run -p abc-lint --test corpus

# Strict byte-for-byte comparison including diagnostic message wording
ABC_CORPUS_CHECK_MESSAGES=1 cargo nextest run -p abc-lint --test corpus

# Run a single input file or subdirectory via substring filter
ABC_CORPUS_FILTER=valid_simple cargo nextest run -p abc-lint --test corpus
ABC_CORPUS_FILTER=local/ cargo nextest run -p abc-lint --test corpus
```

On mismatch, the actual log for that input is written to
`target/tmp/abc-lint-corpus-actual/<relative-input-path>.log` and the test
fails with a context diff between expected and actual.

## Options

- Ignore the ignore list file:

  ```bash
  ABC_CORPUS_NO_IGNORE=1 cargo nextest run -p abc-lint --test corpus
  ```

- Use a different ignore list file:

  ```bash
  ABC_CORPUS_IGNORE_FILE=/path/to/ignore.txt cargo nextest run -p abc-lint --test corpus
  ```

- Override worker thread count (defaults to available CPU parallelism):

  ```bash
  ABC_CORPUS_JOBS=4 cargo nextest run -p abc-lint --test corpus
  ```

- Filter inputs by relative-path substring:

  ```bash
  ABC_CORPUS_FILTER=local/ cargo nextest run -p abc-lint --test corpus
  ```

- Require exact diagnostic message matching:

  ```bash
  ABC_CORPUS_CHECK_MESSAGES=1 cargo nextest run -p abc-lint --test corpus
  ```

- Regenerate expected logs (all inputs or a filtered subset):

  ```bash
  ABC_CORPUS_UPDATE=1 cargo nextest run -p abc-lint --test corpus
  ABC_CORPUS_UPDATE=1 ABC_CORPUS_FILTER=valid_simple cargo nextest run -p abc-lint --test corpus
  ```

`ABC_CORPUS_NO_IGNORE` and `ABC_CORPUS_IGNORE_FILE` are mutually exclusive.
