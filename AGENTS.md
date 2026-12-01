# Implementation choices

- Target Rust edition 2024
- When updating the workspace MSRV (`[workspace.package].rust-version` in
  `Cargo.toml`), also update the minimum supported Rust version in
  `README.md` in the same commit.
- Use [chumksy](https://docs.rs/chumsky/latest/chumsky/) to implement the core parser
- Treat the checked-in `abc_standard_v2.1.txt` as the normative source for
  ABC grammar, validation, and syntax diagnostics. Read `abc_standard_v2.1.txt`
  for the spec; never read `abc_standard_v2.1.pdf` without an explicit
  request to read it.
- Do not create any `unsafe` public APIs
- Use doc comments (`///`) for public API documentation
- Document the purpose of public structs and key methods
- Add examples for complex functionality
- Follow the Rust API [guidelines](https://rust-lang.github.io/api-guidelines/) where practical, document deviations with motivation
- Prefer to select [blessed](https://blessed.rs/crates) crates when choosing dependencies
- Public API stability & versioning: follow Cargo SemVer conventions for
  `abc-parser`, keeping `[workspace.package].version`,
  `[workspace.dependencies].abc-parser.version` in `Cargo.toml`,
  `Cargo.lock`, and the root `VERSION` file in lockstep:
  - Breaking changes to `abc-parser`'s public API must bump the workspace
    version by one breaking step relative to the base branch (`0.x.y` ->
    `0.(x+1).0` or `1.0.0` while pre-1.0; `X.y.z` -> `(X+1).0.0` at 1.0+).
    Multiple breaking changes on one feature branch require only one bump
    relative to the base branch (breaking subsumes additions). Note
    deliberate breaking changes in commit messages.
  - Non-breaking public API additions to `abc-parser` must bump the
    workspace version by one additive step relative to the base branch
    (`0.x.y` -> `0.x.(y+1)` or `1.0.0` while pre-1.0; `X.y.z` ->
    `X.(y+1).0` at 1.0+).
  - Bug fixes and internal changes without public API changes do not
    require a version bump (optional `+1` patch allowed).
  - Verify with `just semver`.
- Always require explicit user confirmation before committing any change
  that requires a package version update (both breaking and API-addition
  bumps).

# Protected documentation

- Do not modify, reformat, move, summarize, or delete the markers or any
  content from `MAINTAINER-CONTEXT-BEGIN` through
  `MAINTAINER-CONTEXT-END`.
- This content is authored exclusively by the repository owner and must be
  preserved byte-for-byte.

# Coding Style

- **Clippy**: Strict workspace Cargo.toml settings must be followed. Set
  `CARGO_BUILD_WARNINGS=deny` when running Clippy.
- **Imports**: Prefer unmerged `use` statements (one item per line). Do not merge imports (e.g. avoid `use std::{foo, bar};`).
- **Docs**: Terse, idiomatic Rust API guidelines; prefer `const fn` when possible.
- **Formatting**: Run `rustfmt` from the nightly toolchain

# Testing

- Prefer `cargo nextest run` over `cargo test` for running unit and integration
  tests.
- Use `cargo test` only when the task is particularly suited to it, such as
  running documentation tests that Nextest does not support.
- Use `--profile dev-debug` (or `--cargo-profile test-debug` for Nextest)
  when debugger inspection requires full variable information.

# Commit Messages

- Wrap commit-message lines at 72 characters, except for exposition that
  syntactically needs to be longer.
- Include a trailer block in every commit that identifies the actual AI
  contributor, tool, and model used. Do not copy example values when they do
  not describe the commit:

  ```text
  Co-authored-by: <AI contributor name> <AI contributor email>
  AI-Tool: <AI tool used>
  AI-Model: <AI model used>
  ```
