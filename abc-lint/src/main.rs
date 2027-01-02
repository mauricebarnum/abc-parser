// Copyright 2026 Maurice S. Barnum
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Validates ABC 2.1 input and optionally emits deterministic fixes.

use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use abc_lint::FreeTextMode;
use abc_lint::LintOptions;
use abc_lint::fix_document;
use abc_lint::lint_source;
use abc_parser::DiagnosticRenderer;
use abc_parser::ErrorKind;
use abc_parser::ParserOptions;
use abc_parser::ToAbc;
use abc_parser::build_info::BuildInfo;
use abc_parser::build_info::check_version_and_exit_for;
use abc_parser::build_info::input_name;
use abc_parser::build_info::read_source;
use abc_parser::build_info_from_env;
use abc_parser::parse_with_options;
use clap::Parser;

const BUILD_INFO: BuildInfo = build_info_from_env!();

/// Command-line arguments for validating and fixing an ABC document.
#[derive(Clone, Debug, Eq, Parser, PartialEq)]
#[command(
    name = "abc-lint",
    about = "Validate an ABC 2.1 document",
    long_about = "Validate an ABC 2.1 document and optionally emit deterministic fixes."
)]
struct Arguments {
    /// ABC input file, or - to read standard input.
    input: PathBuf,
    /// Emit a canonical document with unambiguous fixes applied.
    #[arg(long)]
    fix: bool,
    /// Write fixed output to this file instead of standard output.
    #[arg(long, value_name = "FILE", requires = "fix")]
    out: Option<PathBuf>,
    /// How to handle free text blocks outside any tune. `accept` (default)
    /// is silent. `warn` emits a warning for each block and exits non-zero
    /// if any are present. Free text is allowed by ABC 2.1 §2.2.3.
    #[arg(long, value_enum, default_value_t = FreeTextMode::Accept)]
    free_text: FreeTextMode,
    /// Print version information (combine with --verbose for detailed build info).
    #[arg(short = 'V', long)]
    version: bool,
    /// Emit verbose output (shows detailed build info when combined with --version).
    #[arg(short = 'v', long)]
    verbose: bool,
}

/// Parses arguments, validates the input, and optionally writes fixed ABC.
fn main() -> ExitCode {
    if let Some(exit_code) = check_version_and_exit_for(&BUILD_INFO, "abc-lint") {
        return exit_code;
    }
    match run(&Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("abc-lint: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the lint command with fully parsed arguments.
fn run(arguments: &Arguments) -> Result<(), String> {
    let source = read_source(&arguments.input)?;
    let input_name = input_name(&arguments.input);
    let mut report = lint_source(&source, LintOptions::new().free_text(arguments.free_text))?;
    let mut diagnostic_renderer = DiagnosticRenderer::new(source.as_str());
    for warning in &report.warnings {
        eprintln!(
            "abc-lint: warning: {input_name}:{}",
            diagnostic_renderer.render_warning(warning)
        );
    }
    let has_unfixable_errors = report
        .errors
        .iter()
        .any(|error| !arguments.fix || error.kind != ErrorKind::MissingReference);
    if has_unfixable_errors {
        let diagnostics = report
            .errors
            .iter()
            .map(|error| format!("{input_name}:{}", diagnostic_renderer.render_error(error)))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!("input is not valid ABC 2.1:\n{diagnostics}"));
    }
    let free_text_warning_count = report
        .warnings
        .iter()
        .filter(|warning| warning.kind == ErrorKind::FreeTextOutsideTune)
        .count();
    if matches!(arguments.free_text, FreeTextMode::Warn) && free_text_warning_count > 0 {
        return Err(format!(
            "input contains {free_text_warning_count} free text block{}; --free-text warn forbids them",
            if free_text_warning_count == 1 {
                ""
            } else {
                "s"
            }
        ));
    }
    if !arguments.fix {
        return Ok(());
    }

    let mut document = report
        .output
        .take()
        .ok_or_else(|| "parser did not produce a document".to_owned())?;
    fix_document(&mut document)?;
    let fixed = document.to_abc();
    validate_fixed_output(&fixed)?;
    write_output(fixed, arguments.out.as_deref())
}

/// Writes fixed ABC to the selected file or standard output.
fn write_output(mut source: String, path: Option<&Path>) -> Result<(), String> {
    if !source.ends_with('\n') {
        source.push('\n');
    }
    if let Some(path) = path {
        fs::write(path, &source)
            .map_err(|error| format!("could not write {}: {error}", path.display()))
    } else {
        io::stdout()
            .write_all(source.as_bytes())
            .map_err(|error| format!("could not write standard output: {error}"))
    }
}

/// Ensures the fixed document remains valid ABC 2.1.
fn validate_fixed_output(source: &str) -> Result<(), String> {
    let report = parse_with_options(source, ParserOptions::new().strict(true));
    if report.is_valid() {
        return Ok(());
    }
    let mut renderer = DiagnosticRenderer::new(source);
    let diagnostics = report
        .errors
        .iter()
        .map(|error| renderer.render_error(error))
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "fixed output unexpectedly failed validation:\n{diagnostics}"
    ))
}
