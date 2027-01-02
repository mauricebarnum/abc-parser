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

//! Zero-baseline invariant tests for `abc-parser` across `testdata/corpus/`.

use std::path::Path;

use abc_parser::Document;
use abc_parser::DocumentItem;
use abc_parser::IntoOwnedAst;
use abc_parser::ParseError;
use abc_parser::ParserOptions;
use abc_parser::SimpleSpan;
use abc_parser::ToAbc;
use abc_parser::parse;
use abc_parser::parse_with_options;
use corpus_harness::DEFAULT_MAX_REPORTED_FAILURES;
use corpus_harness::PipelineOptions;
use corpus_harness::format_failure_report;
use corpus_harness::load_env_settings;
use corpus_harness::run_file_pipeline;

const INPUTS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/corpus");
const PARSER_CORPUS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");

/// Verifies that `span` lies within `source` on valid UTF-8 char boundaries.
fn check_span(
    relative_path: &str,
    mode_name: &str,
    label: &str,
    span: SimpleSpan<usize>,
    source: &str,
) -> Result<(), String> {
    if span.start > span.end || span.end > source.len() {
        return Err(format!(
            "{relative_path}: out-of-bounds {mode_name} {label} span {}..{} (len={})",
            span.start,
            span.end,
            source.len()
        ));
    }
    if !source.is_char_boundary(span.start) || !source.is_char_boundary(span.end) {
        return Err(format!(
            "{relative_path}: non-UTF-8-boundary {mode_name} {label} span {}..{}",
            span.start, span.end
        ));
    }
    Ok(())
}

/// Returns `true` if `span` overlaps any error span in `errors`.
fn span_overlaps_any_error(
    span: SimpleSpan<usize>,
    errors: &[ParseError<SimpleSpan<usize>>],
) -> bool {
    errors
        .iter()
        .any(|error| error.span.start <= span.end && error.span.end >= span.start)
}

/// Checks parse recovery, span bounds, diagnostic ordering, and AST resolution for one parse mode.
fn check_parse_invariants(
    relative_path: &str,
    mode_name: &str,
    source: &str,
    strict: bool,
) -> Result<(), String> {
    let report = if strict {
        parse_with_options(source, ParserOptions::new().strict(true))
    } else {
        parse(source)
    };

    for error in &report.errors {
        check_span(relative_path, mode_name, "error", error.span, source)?;
    }
    if !report.errors.windows(2).all(|pair| {
        (pair[0].span.start, pair[0].span.end) <= (pair[1].span.start, pair[1].span.end)
    }) {
        return Err(format!(
            "{relative_path}: {mode_name} errors are not sorted by span"
        ));
    }

    for warning in &report.warnings {
        check_span(relative_path, mode_name, "warning", warning.span, source)?;
        for related in &warning.related {
            check_span(
                relative_path,
                mode_name,
                "warning related",
                related.span,
                source,
            )?;
        }
    }
    if !report.warnings.windows(2).all(|pair| {
        (pair[0].span.start, pair[0].span.end) <= (pair[1].span.start, pair[1].span.end)
    }) {
        return Err(format!(
            "{relative_path}: {mode_name} warnings are not sorted by span"
        ));
    }

    let Some(document) = report.output else {
        return Err(format!(
            "{relative_path}: {mode_name} parse failed to recover (produced no document; {} error(s))",
            report.errors.len()
        ));
    };

    for line in &document.header {
        check_span(relative_path, mode_name, "header line", line.span, source)?;
    }
    for item in &document.items {
        check_span(relative_path, mode_name, "document item", item.span, source)?;
        if let DocumentItem::Tune(tune) = &item.value {
            for line in &tune.lines {
                check_span(relative_path, mode_name, "tune line", line.span, source)?;
            }
        }
    }
    document
        .into_owned(source)
        .map_err(|error| format!("{relative_path}: {mode_name} into_owned failed: {error}"))?;

    Ok(())
}

/// Checks `ToAbc` re-parse validity and emission idempotency across all error-free items in a file.
fn check_round_trip_file(relative_path: &str, source: &str) -> Result<(), String> {
    let options = ParserOptions::new().strict(true);
    let parsed = parse_with_options(source, options);
    let Some(doc) = parsed.output else {
        return Err(format!(
            "{relative_path}: strict parse failed to recover (produced no document; {} error(s))",
            parsed.errors.len()
        ));
    };

    let header_clean = doc
        .header
        .iter()
        .all(|line| !span_overlaps_any_error(line.span, &parsed.errors));
    let mut header = Vec::new();
    if header_clean {
        for line in doc.header {
            header.push(
                line.into_owned(source)
                    .map_err(|error| format!("{relative_path}: {error}"))?,
            );
        }
    }

    let mut items = Vec::new();
    for item in doc.items {
        if span_overlaps_any_error(item.span, &parsed.errors) {
            continue;
        }
        items.push(
            item.into_owned(source)
                .map_err(|error| format!("{relative_path}: {error}"))?,
        );
    }

    if header.is_empty() && items.is_empty() {
        return Ok(());
    }

    let document = Document { header, items };
    let emitted = document.to_abc();
    let reparsed = parse_with_options(emitted.as_str(), options);
    if !reparsed.is_valid() {
        return Err(format!(
            "{relative_path}: ToAbc output failed strict re-parse: {:?}\n--- emitted ---\n{emitted}",
            reparsed.errors
        ));
    }
    let reparsed_doc = reparsed
        .output
        .ok_or_else(|| format!("{relative_path}: re-parsing ToAbc output produced no document"))?
        .into_owned(emitted.as_str())
        .map_err(|error| format!("{relative_path}: resolving re-parsed AST failed: {error}"))?;
    let emitted_twice = reparsed_doc.to_abc();
    if emitted_twice != emitted {
        return Err(format!(
            "{relative_path}: ToAbc is not idempotent\n--- pass 1 ---\n{emitted}\n--- pass 2 ---\n{emitted_twice}"
        ));
    }
    Ok(())
}

#[test]
fn corpus_parse_recovery_and_span_invariants() {
    let inputs_dir = Path::new(INPUTS_DIR);
    let corpus_dir = Path::new(PARSER_CORPUS_DIR);
    let settings = load_env_settings(corpus_dir).unwrap_or_else(|error| panic!("{error}"));
    let options = PipelineOptions {
        inputs_dir,
        ignore_list: &settings.ignore_list,
        filter: settings.filter.as_deref(),
        workers: settings.workers,
        max_reported_failures: DEFAULT_MAX_REPORTED_FAILURES,
    };

    let summary = run_file_pipeline(&options, |relative_path, source| {
        check_parse_invariants(relative_path, "lenient", source, false)?;
        check_parse_invariants(relative_path, "strict", source, true)
    })
    .unwrap_or_else(|error| panic!("{error}"));

    assert!(
        summary.total_failures == 0,
        "{}",
        format_failure_report(&summary)
    );
}

#[test]
fn corpus_to_abc_round_trip_is_valid_and_idempotent() {
    let inputs_dir = Path::new(INPUTS_DIR);
    let corpus_dir = Path::new(PARSER_CORPUS_DIR);
    let settings = load_env_settings(corpus_dir).unwrap_or_else(|error| panic!("{error}"));
    let options = PipelineOptions {
        inputs_dir,
        ignore_list: &settings.ignore_list,
        filter: settings.filter.as_deref(),
        workers: settings.workers,
        max_reported_failures: DEFAULT_MAX_REPORTED_FAILURES,
    };

    let summary = run_file_pipeline(&options, check_round_trip_file)
        .unwrap_or_else(|error| panic!("{error}"));

    assert!(
        summary.total_failures == 0,
        "{}",
        format_failure_report(&summary)
    );
}
