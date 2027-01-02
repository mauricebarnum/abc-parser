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

//! Corpus regression and `--fix` invariant tests for `abc-lint`.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use abc_lint::LintOptions;
use abc_lint::LintReport;
use abc_lint::fix_document;
use abc_lint::lint_source;
use abc_parser::Document;
use abc_parser::DocumentItem;
use abc_parser::ErrorKind;
use abc_parser::IntoOwnedAst;
use abc_parser::ParseError;
use abc_parser::ParserOptions;
use abc_parser::SimpleSpan;
use abc_parser::ToAbc;
use abc_parser::parse_with_options;
use corpus_harness::DEFAULT_MAX_REPORTED_FAILURES;
use corpus_harness::IgnoreList;
use corpus_harness::PipelineOptions;
use corpus_harness::PipelineSummary;
use corpus_harness::context_diff;
use corpus_harness::format_failure_report;
use corpus_harness::load_env_settings;
use corpus_harness::parse_bool_env;
use corpus_harness::run_file_pipeline;

const INPUTS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/corpus");
const LINT_CORPUS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");
const EXPECTED_DIR: &str = "expected";
const CHECK_MESSAGES_ENV: &str = "ABC_CORPUS_CHECK_MESSAGES";

/// Configuration for one `abc-lint` corpus snapshot verification run.
struct LintCorpusConfig<'a> {
    inputs_dir: &'a Path,
    expected_dir: &'a Path,
    actual_dir: &'a Path,
    ignore_list: &'a IgnoreList,
    filter: Option<&'a str>,
    workers: usize,
    update: bool,
    check_messages: bool,
}

/// Strips quoted diagnostic message text from `ERROR`/`WARNING` lines for
/// structural comparison of `(level, kind, span)`.
fn structural_signature(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    for line in log.lines() {
        if line.starts_with("ERROR ") || line.starts_with("WARNING ") {
            let mut parts = line.splitn(4, ' ');
            let level = parts.next().unwrap_or("");
            let kind = parts.next().unwrap_or("");
            let span = parts.next().unwrap_or("");
            let _ = writeln!(out, "{level} {kind} {span}");
        } else {
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

/// Formats one file's expected/actual log text from a [`LintReport`].
fn format_file_log(relative_path: &str, report: &LintReport) -> String {
    let mut log = String::new();
    let _ = writeln!(log, "FILE {relative_path}");
    let output_state = if report.output.is_some() {
        "present"
    } else {
        "absent"
    };
    let _ = writeln!(log, "OUTPUT {output_state}");
    for error in &report.errors {
        let _ = writeln!(
            log,
            "ERROR {:?} {}..{} {:?}",
            error.kind, error.span.start, error.span.end, error.message
        );
    }
    for warning in &report.warnings {
        let _ = writeln!(
            log,
            "WARNING {:?} {}..{} {:?}",
            warning.kind, warning.span.start, warning.span.end, warning.message
        );
    }
    log
}

/// Returns the `.log` path corresponding to `relative_path` beneath `root`.
fn log_path_for(root: &Path, relative_path: &str) -> PathBuf {
    root.join(format!("{relative_path}.log"))
}

/// Writes `actual` and compares against `expected_dir/<relative_path>.log`.
fn verify_rendered_log(
    config: &LintCorpusConfig<'_>,
    relative_path: &str,
    actual: &str,
) -> Result<(), String> {
    let expected_path = log_path_for(config.expected_dir, relative_path);
    let actual_path = log_path_for(config.actual_dir, relative_path);

    if let Some(parent) = actual_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    fs::write(&actual_path, actual).map_err(|error| {
        format!(
            "could not write actual log {}: {error}",
            actual_path.display()
        )
    })?;

    if config.update {
        if let Some(parent) = expected_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        fs::write(&expected_path, actual).map_err(|error| {
            format!(
                "could not update expected log {}: {error}",
                expected_path.display()
            )
        })?;
        return Ok(());
    }

    let expected = fs::read_to_string(&expected_path).map_err(|error| {
        format!(
            "could not read expected log {}: {error}\nactual output written to {}",
            expected_path.display(),
            actual_path.display()
        )
    })?;

    let matches = if config.check_messages {
        actual == expected
    } else {
        structural_signature(actual) == structural_signature(&expected)
    };
    if matches {
        return Ok(());
    }

    let mode = if config.check_messages {
        "exact"
    } else {
        "structural"
    };
    let diff = context_diff(&expected, actual);
    Err(format!(
        "corpus output for {relative_path} does not match expected log ({mode} mode)\nexpected: {}\nactual:   {}\n\n{diff}",
        expected_path.display(),
        actual_path.display()
    ))
}

/// Runs the concurrent `abc-lint` corpus snapshot verification pipeline.
fn run_lint_corpus(config: &LintCorpusConfig<'_>) -> Result<PipelineSummary, String> {
    let options = PipelineOptions {
        inputs_dir: config.inputs_dir,
        ignore_list: config.ignore_list,
        filter: config.filter,
        workers: config.workers,
        max_reported_failures: DEFAULT_MAX_REPORTED_FAILURES,
    };

    run_file_pipeline(&options, |relative_path, source| {
        let report = lint_source(source, LintOptions::max_warnings())
            .map_err(|error| format!("{relative_path}: lint_source failed: {error}"))?;
        if report.output.is_none() {
            return Err(format!(
                "{relative_path}: strict parse failed to recover (produced no document; {} error(s))",
                report.errors.len()
            ));
        }
        let log = format_file_log(relative_path, &report);
        verify_rendered_log(config, relative_path, &log)
    })
}

/// Returns `true` if `span` overlaps any error in `errors` other than `MissingReference`.
fn span_overlaps_unfixable_error(
    span: SimpleSpan<usize>,
    errors: &[ParseError<SimpleSpan<usize>>],
) -> bool {
    errors.iter().any(|error| {
        error.kind != ErrorKind::MissingReference
            && error.span.start <= span.end
            && error.span.end >= span.start
    })
}

/// Checks `fix_document` validity and idempotency across all fixable items of a file.
fn verify_fix_file(relative_path: &str, source: &str) -> Result<(), String> {
    let parsed = parse_with_options(source, ParserOptions::new().strict(true));
    let Some(doc) = parsed.output else {
        return Err(format!(
            "{relative_path}: strict parse failed to recover (produced no document; {} error(s))",
            parsed.errors.len()
        ));
    };

    let header_clean = doc
        .header
        .iter()
        .all(|line| !span_overlaps_unfixable_error(line.span, &parsed.errors));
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
    let mut has_tune = false;
    for item in doc.items {
        if span_overlaps_unfixable_error(item.span, &parsed.errors) {
            continue;
        }
        if matches!(item.value, DocumentItem::Tune(_)) {
            has_tune = true;
        }
        items.push(
            item.into_owned(source)
                .map_err(|error| format!("{relative_path}: {error}"))?,
        );
    }

    if header.is_empty() && !has_tune {
        return Ok(());
    }

    let mut document = Document { header, items };
    fix_document(&mut document)
        .map_err(|error| format!("{relative_path}: fix_document failed: {error}"))?;
    let fixed = document.to_abc();

    let reparsed = parse_with_options(fixed.as_str(), ParserOptions::new().strict(true));
    if !reparsed.is_valid() {
        return Err(format!(
            "{relative_path}: fixed output failed strict ABC 2.1 validation: {:?}",
            reparsed.errors
        ));
    }
    let mut second_doc = reparsed
        .output
        .ok_or_else(|| format!("{relative_path}: reparsing fixed output produced no document"))?
        .into_owned(fixed.as_str())
        .map_err(|error| format!("{relative_path}: failed resolving fixed AST: {error}"))?;
    fix_document(&mut second_doc)
        .map_err(|error| format!("{relative_path}: second fix_document pass failed: {error}"))?;
    let fixed_twice = second_doc.to_abc();
    if fixed_twice != fixed {
        return Err(format!(
            "{relative_path}: fix_document is not idempotent (pass 1 len {}, pass 2 len {})",
            fixed.len(),
            fixed_twice.len()
        ));
    }
    Ok(())
}

#[test]
fn corpus_matches_expected_output() {
    let inputs_dir = Path::new(INPUTS_DIR);
    let lint_corpus_dir = Path::new(LINT_CORPUS_DIR);
    let expected_dir = lint_corpus_dir.join(EXPECTED_DIR);
    let actual_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("abc-lint-corpus-actual");
    let settings = load_env_settings(lint_corpus_dir).unwrap_or_else(|error| panic!("{error}"));
    let check_messages_raw = env::var(CHECK_MESSAGES_ENV).ok();
    let check_messages = parse_bool_env(CHECK_MESSAGES_ENV, check_messages_raw.as_deref())
        .unwrap_or_else(|error| panic!("{error}"));

    let config = LintCorpusConfig {
        inputs_dir,
        expected_dir: &expected_dir,
        actual_dir: &actual_dir,
        ignore_list: &settings.ignore_list,
        filter: settings.filter.as_deref(),
        workers: settings.workers,
        update: settings.update,
        check_messages,
    };

    let summary = run_lint_corpus(&config).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        summary.total_failures == 0,
        "{}",
        format_failure_report(&summary)
    );
}

#[test]
fn corpus_fix_document_is_valid_and_idempotent() {
    let inputs_dir = Path::new(INPUTS_DIR);
    let lint_corpus_dir = Path::new(LINT_CORPUS_DIR);
    let settings = load_env_settings(lint_corpus_dir).unwrap_or_else(|error| panic!("{error}"));

    let options = PipelineOptions {
        inputs_dir,
        ignore_list: &settings.ignore_list,
        filter: settings.filter.as_deref(),
        workers: settings.workers,
        max_reported_failures: DEFAULT_MAX_REPORTED_FAILURES,
    };

    let summary =
        run_file_pipeline(&options, verify_fix_file).unwrap_or_else(|error| panic!("{error}"));

    assert!(
        summary.total_failures == 0,
        "{}",
        format_failure_report(&summary)
    );
}

#[cfg(test)]
mod unit_tests {
    use std::fmt::Write as _;
    use std::fs;
    use std::path::Path;
    use std::path::PathBuf;
    use std::time::SystemTime;
    use std::time::UNIX_EPOCH;

    use abc_lint::LintOptions;
    use abc_lint::lint_source;
    use corpus_harness::DEFAULT_IGNORE_FILE;
    use corpus_harness::IgnoreConfig;
    use corpus_harness::IgnoreList;
    use corpus_harness::load_ignore_list;

    use super::LintCorpusConfig;
    use super::format_file_log;
    use super::run_lint_corpus;
    use super::structural_signature;

    /// Creates a unique temporary directory under `CARGO_TARGET_TMPDIR`.
    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("corpus-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Formats the baseline log directly via `lint_source`.
    fn single_threaded_log(relative_path: &str, source: &str) -> String {
        let report = lint_source(source, LintOptions::max_warnings()).unwrap();
        format_file_log(relative_path, &report)
    }

    #[test]
    fn structural_mode_ignores_message_wording_but_catches_kind_and_span_changes() {
        let dir = temp_dir("structural-mode");
        let inputs = dir.join("inputs");
        let expected = dir.join("expected");
        let actual = dir.join("actual");
        fs::create_dir_all(&inputs).unwrap();
        fs::create_dir_all(&expected).unwrap();

        let source = "X:1\nM:nope\nK:C\nCDEF |\n";
        fs::write(inputs.join("bad.abc"), source).unwrap();
        let real_log = single_threaded_log("bad.abc", source);

        // Reword only the quoted message while keeping level, kind, and span identical.
        let reworded = real_log
            .lines()
            .map(|line| {
                if line.starts_with("ERROR ") {
                    let prefix = line.splitn(4, ' ').take(3).collect::<Vec<_>>().join(" ");
                    format!("{prefix} \"reworded explanatory message\"")
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        assert_eq!(
            structural_signature(&real_log),
            structural_signature(&reworded)
        );
        fs::write(expected.join("bad.abc.log"), &reworded).unwrap();

        // Structural mode (default) must pass.
        let structural = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &IgnoreList::default(),
            filter: None,
            workers: 2,
            update: false,
            check_messages: false,
        })
        .unwrap();
        assert_eq!(structural.total_failures, 0, "{:?}", structural.failures);

        // Exact message mode must fail and emit a context diff.
        let exact = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &IgnoreList::default(),
            filter: None,
            workers: 2,
            update: false,
            check_messages: true,
        })
        .unwrap();
        assert_eq!(exact.total_failures, 1);
        assert!(exact.failures[0].1.contains("reworded explanatory message"));

        // Changing a span must fail even in structural mode.
        let shifted_span = reworded.replace("8..9", "8..10");
        assert_ne!(shifted_span, reworded);
        fs::write(expected.join("bad.abc.log"), &shifted_span).unwrap();
        let structural_fail = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &IgnoreList::default(),
            filter: None,
            workers: 2,
            update: false,
            check_messages: false,
        })
        .unwrap();
        assert_eq!(structural_fail.total_failures, 1);
        assert!(structural_fail.failures[0].1.contains("structural mode"));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ignore_config_can_disable_or_override_ignore_file() {
        let dir = temp_dir("ignore-config");
        let inputs = dir.join("inputs");
        let expected = dir.join("expected");
        let actual = dir.join("actual");
        fs::create_dir_all(&inputs).unwrap();
        fs::create_dir_all(&expected).unwrap();
        fs::write(inputs.join("a.abc"), "X:1\nT:A\nK:C\nCDEF |\n").unwrap();
        fs::write(inputs.join("b.abc"), "X:1\nT:B\nK:C\nCDEF |\n").unwrap();
        fs::write(expected.join("a.abc.log"), "FILE a.abc\nOUTPUT present\n").unwrap();
        fs::write(expected.join("b.abc.log"), "FILE b.abc\nOUTPUT present\n").unwrap();
        fs::write(dir.join(DEFAULT_IGNORE_FILE), "a.abc\n").unwrap();
        let custom = dir.join("custom_ignore.txt");
        fs::write(&custom, "b.abc\n").unwrap();

        let default_list = load_ignore_list(&dir, &IgnoreConfig::Default).unwrap();
        let default_summary = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &default_list,
            filter: None,
            workers: 2,
            update: false,
            check_messages: false,
        })
        .unwrap();
        assert_eq!(default_summary.files_checked, 1);
        assert_eq!(default_summary.files_ignored, 1);
        assert_eq!(default_summary.total_failures, 0);

        let disabled_list = load_ignore_list(&dir, &IgnoreConfig::Disabled).unwrap();
        let disabled_summary = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &disabled_list,
            filter: None,
            workers: 2,
            update: false,
            check_messages: false,
        })
        .unwrap();
        assert_eq!(disabled_summary.files_checked, 2);
        assert_eq!(disabled_summary.files_ignored, 0);
        assert_eq!(disabled_summary.total_failures, 0);

        let custom_list = load_ignore_list(&dir, &IgnoreConfig::File(custom)).unwrap();
        let custom_summary = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &custom_list,
            filter: None,
            workers: 2,
            update: false,
            check_messages: false,
        })
        .unwrap();
        assert_eq!(custom_summary.files_checked, 1);
        assert_eq!(custom_summary.files_ignored, 1);
        assert_eq!(custom_summary.total_failures, 0);

        let missing = dir.join("does_not_exist.txt");
        assert!(load_ignore_list(&dir, &IgnoreConfig::File(missing)).is_err());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mismatch_emits_context_diff() {
        let dir = temp_dir("diff");
        let inputs = dir.join("inputs");
        let expected = dir.join("expected");
        let actual = dir.join("actual");
        fs::create_dir_all(inputs.join("sub")).unwrap();
        fs::create_dir_all(expected.join("sub")).unwrap();
        fs::write(inputs.join("sub/tune.abc"), "X:1\nT:Tune\nK:C\nCDEF |\n").unwrap();
        fs::write(
            expected.join("sub/tune.abc.log"),
            "FILE sub/tune.abc\nOUTPUT absent\n",
        )
        .unwrap();

        let summary = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &IgnoreList::default(),
            filter: None,
            workers: 2,
            update: false,
            check_messages: false,
        })
        .unwrap();
        assert_eq!(summary.total_failures, 1);
        let (_, err) = &summary.failures[0];
        assert!(err.contains("*** expected"), "{err}");
        assert!(err.contains("--- actual"), "{err}");
        assert!(err.contains("OUTPUT absent"), "{err}");
        assert!(err.contains("OUTPUT present"), "{err}");
        assert!(actual.join("sub/tune.abc.log").exists());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multi_worker_pipeline_matches_single_threaded_output() {
        let dir = temp_dir("multi-worker");
        let inputs = dir.join("inputs");
        let expected = dir.join("expected");
        let actual = dir.join("actual");
        fs::create_dir_all(&inputs).unwrap();
        fs::create_dir_all(&expected).unwrap();

        let mut many_tunes = String::from("M:3/4\nL:1/8\n\n");
        for index in 1..=25 {
            let _ = write!(
                many_tunes,
                "X:{index}\nT:Tune {index}\nK:C\nCDEF | CDEFGA |\n\n"
            );
        }
        let free_text = "Free text paragraph\n\nX:1\nM:4/4\nT:Order\nL:1/8\nK:C\n+trill+CDEF |\n";

        fs::write(inputs.join("many.abc"), &many_tunes).unwrap();
        fs::write(inputs.join("free_text.abc"), free_text).unwrap();
        fs::write(
            expected.join("many.abc.log"),
            single_threaded_log("many.abc", &many_tunes),
        )
        .unwrap();
        fs::write(
            expected.join("free_text.abc.log"),
            single_threaded_log("free_text.abc", free_text),
        )
        .unwrap();

        let summary = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &IgnoreList::default(),
            filter: None,
            workers: 4,
            update: false,
            check_messages: true,
        })
        .unwrap();
        assert_eq!(summary.files_checked, 2);
        assert_eq!(summary.total_failures, 0, "{:?}", summary.failures);

        let actual_free = fs::read_to_string(actual.join("free_text.abc.log")).unwrap();
        assert!(
            actual_free.contains("WARNING FreeTextOutsideTune"),
            "{actual_free}"
        );

        let filtered = run_lint_corpus(&LintCorpusConfig {
            inputs_dir: &inputs,
            expected_dir: &expected,
            actual_dir: &actual,
            ignore_list: &IgnoreList::default(),
            filter: Some("free_text"),
            workers: 2,
            update: false,
            check_messages: true,
        })
        .unwrap();
        assert_eq!(filtered.files_checked, 1);
        assert_eq!(filtered.total_failures, 0);

        fs::remove_dir_all(&dir).unwrap();
    }
}
