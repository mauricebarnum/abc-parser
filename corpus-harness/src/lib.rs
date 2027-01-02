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

//! Shared corpus discovery, ignore lists, concurrent whole-file runner, and
//! context diff utilities for workspace integration tests.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::thread;

use similar::DiffOp;
use similar::TextDiff;

/// Default filename for a crate's corpus ignore list.
pub const DEFAULT_IGNORE_FILE: &str = "ignore.txt";
/// Environment variable that disables ignore-list filtering when truthy.
pub const NO_IGNORE_ENV: &str = "ABC_CORPUS_NO_IGNORE";
/// Environment variable selecting an alternate ignore-list file path.
pub const IGNORE_FILE_ENV: &str = "ABC_CORPUS_IGNORE_FILE";
/// Environment variable filtering corpus inputs by relative-path substring.
pub const FILTER_ENV: &str = "ABC_CORPUS_FILTER";
/// Environment variable overriding the worker thread count.
pub const JOBS_ENV: &str = "ABC_CORPUS_JOBS";
/// Environment variable enabling golden snapshot regeneration when truthy.
pub const UPDATE_ENV: &str = "ABC_CORPUS_UPDATE";
/// Default cap on detailed failure diffs retained in one pipeline run.
pub const DEFAULT_MAX_REPORTED_FAILURES: usize = 20;

const CONTEXT_LINES: usize = 3;

/// Controls which ignore list file, if any, is applied to a corpus run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IgnoreConfig {
    /// Use `<crate_corpus_dir>/ignore.txt` if it exists.
    Default,
    /// Ignore any ignore list file and include every `.abc` file.
    Disabled,
    /// Use the specified ignore list file; fail if it does not exist.
    File(PathBuf),
}

/// Parsed ignore patterns loaded from an ignore list file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IgnoreList {
    entries: BTreeSet<String>,
}

impl IgnoreList {
    /// Parses ignore entries, trimming whitespace and skipping blanks and `#` comments.
    pub fn parse(contents: &str) -> Self {
        let entries = contents
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(normalize_separators)
            .collect();
        Self { entries }
    }

    /// Returns `true` if `relative_path` or its file name is listed in this ignore list.
    pub fn matches(&self, relative_path: &str) -> bool {
        let normalized = normalize_separators(relative_path);
        if self.entries.contains(&normalized) {
            return true;
        }
        Path::new(&normalized)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|file_name| self.entries.contains(file_name))
    }
}

/// Corpus runner settings parsed from environment variables.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnvSettings {
    /// Active ignore list.
    pub ignore_list: IgnoreList,
    /// Optional relative-path substring filter.
    pub filter: Option<String>,
    /// Number of worker threads.
    pub workers: usize,
    /// Whether snapshot update mode is enabled.
    pub update: bool,
}

/// Configuration for one concurrent whole-file corpus run.
pub struct PipelineOptions<'a> {
    /// Root directory containing `.abc` corpus inputs.
    pub inputs_dir: &'a Path,
    /// Ignore list excluding matching relative paths or file names.
    pub ignore_list: &'a IgnoreList,
    /// Optional relative-path substring filter.
    pub filter: Option<&'a str>,
    /// Worker thread count (clamped to at least 1).
    pub workers: usize,
    /// Maximum number of per-file failure messages retained in [`PipelineSummary`].
    pub max_reported_failures: usize,
}

/// Summary produced after completing a corpus pipeline run.
#[derive(Debug)]
pub struct PipelineSummary {
    /// Total number of non-ignored files verified.
    pub files_checked: usize,
    /// Total number of files excluded by the ignore list.
    pub files_ignored: usize,
    /// Up to `max_reported_failures` `(relative_path, failure_message)` pairs, sorted by path.
    pub failures: Vec<(String, String)>,
    /// Total number of failing files (may exceed `failures.len()`).
    pub total_failures: usize,
}

/// Replaces Windows path separators with `/` for portable comparisons.
pub fn normalize_separators(path: &str) -> String {
    path.replace('\\', "/")
}

/// Parses a boolean-like environment variable value.
pub fn parse_bool_env(name: &str, value: Option<&str>) -> Result<bool, String> {
    match value.map(str::trim) {
        None | Some("") => Ok(false),
        Some(raw) => {
            if raw.eq_ignore_ascii_case("1")
                || raw.eq_ignore_ascii_case("true")
                || raw.eq_ignore_ascii_case("yes")
            {
                Ok(true)
            } else if raw.eq_ignore_ascii_case("0")
                || raw.eq_ignore_ascii_case("false")
                || raw.eq_ignore_ascii_case("no")
            {
                Ok(false)
            } else {
                Err(format!(
                    "invalid value {raw:?} for {name}; expected 1/true/yes or 0/false/no"
                ))
            }
        }
    }
}

/// Parses an optional positive worker count environment variable.
pub fn parse_jobs_env(value: Option<&str>) -> Result<usize, String> {
    match value.map(str::trim) {
        None | Some("") => Ok(thread::available_parallelism().map_or(1, NonZeroUsize::get)),
        Some(raw) => {
            let parsed = raw.parse::<usize>().map_err(|error| {
                format!("invalid value {raw:?} for {JOBS_ENV}; expected positive integer: {error}")
            })?;
            if parsed == 0 {
                return Err(format!(
                    "invalid value {raw:?} for {JOBS_ENV}; must be at least 1"
                ));
            }
            Ok(parsed)
        }
    }
}

/// Resolves ignore list configuration from raw environment variable values.
pub fn parse_ignore_config(
    no_ignore: Option<&str>,
    ignore_file: Option<&str>,
) -> Result<IgnoreConfig, String> {
    let disabled = parse_bool_env(NO_IGNORE_ENV, no_ignore)?;
    let custom_file = ignore_file
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    match (disabled, custom_file) {
        (true, Some(_)) => Err(format!(
            "{NO_IGNORE_ENV} and {IGNORE_FILE_ENV} cannot both be set"
        )),
        (true, None) => Ok(IgnoreConfig::Disabled),
        (false, Some(path)) => Ok(IgnoreConfig::File(path)),
        (false, None) => Ok(IgnoreConfig::Default),
    }
}

/// Loads the ignore list selected by `config`.
pub fn load_ignore_list(
    crate_corpus_dir: &Path,
    config: &IgnoreConfig,
) -> Result<IgnoreList, String> {
    match config {
        IgnoreConfig::Disabled => Ok(IgnoreList::default()),
        IgnoreConfig::Default => {
            let path = crate_corpus_dir.join(DEFAULT_IGNORE_FILE);
            if !path.exists() {
                return Ok(IgnoreList::default());
            }
            let contents = fs::read_to_string(&path).map_err(|error| {
                format!("could not read ignore file {}: {error}", path.display())
            })?;
            Ok(IgnoreList::parse(&contents))
        }
        IgnoreConfig::File(path) => {
            let contents = fs::read_to_string(path).map_err(|error| {
                format!("could not read ignore file {}: {error}", path.display())
            })?;
            Ok(IgnoreList::parse(&contents))
        }
    }
}

/// Reads all standard `ABC_CORPUS_*` environment variables and loads the ignore list.
pub fn load_env_settings(crate_corpus_dir: &Path) -> Result<EnvSettings, String> {
    let no_ignore = env::var(NO_IGNORE_ENV).ok();
    let ignore_file = env::var(IGNORE_FILE_ENV).ok();
    let ignore_config = parse_ignore_config(no_ignore.as_deref(), ignore_file.as_deref())?;
    let ignore_list = load_ignore_list(crate_corpus_dir, &ignore_config)?;
    let filter = env::var(FILTER_ENV).ok();
    let jobs_raw = env::var(JOBS_ENV).ok();
    let workers = parse_jobs_env(jobs_raw.as_deref())?;
    let update_raw = env::var(UPDATE_ENV).ok();
    let update = parse_bool_env(UPDATE_ENV, update_raw.as_deref())?;

    Ok(EnvSettings {
        ignore_list,
        filter,
        workers,
        update,
    })
}

/// Collects all `.abc` files beneath `inputs_dir` in sorted relative-path order,
/// applying `ignore_list` and `filter`.
pub fn collect_abc_inputs(
    inputs_dir: &Path,
    ignore_list: &IgnoreList,
    filter: Option<&str>,
) -> Result<(Vec<String>, usize), String> {
    let mut files = Vec::new();
    let mut ignored = 0_usize;
    let normalized_filter = filter
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(normalize_separators);
    collect_abc_recursive(
        inputs_dir,
        inputs_dir,
        ignore_list,
        normalized_filter.as_deref(),
        &mut files,
        &mut ignored,
    )?;
    files.sort();
    Ok((files, ignored))
}

fn collect_abc_recursive(
    root: &Path,
    current: &Path,
    ignore_list: &IgnoreList,
    filter: Option<&str>,
    files: &mut Vec<String>,
    ignored: &mut usize,
) -> Result<(), String> {
    let entries = fs::read_dir(current)
        .map_err(|error| format!("could not read directory {}: {error}", current.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("could not read entry in {}: {error}", current.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("could not stat {}: {error}", path.display()))?;
        if file_type.is_dir() {
            collect_abc_recursive(root, &path, ignore_list, filter, files, ignored)?;
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("abc"))
        {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| format!("could not compute relative path: {error}"))?;
            let relative_str = normalize_separators(
                relative
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 path in corpus: {}", path.display()))?,
            );
            if let Some(needle) = filter
                && !relative_str.contains(needle)
            {
                continue;
            }
            if ignore_list.matches(&relative_str) {
                *ignored += 1;
            } else {
                files.push(relative_str);
            }
        }
    }
    Ok(())
}

/// Produces a POSIX-style context diff between `expected` and `actual`.
///
/// Returns an empty string when the inputs are identical.
pub fn context_diff(expected: &str, actual: &str) -> String {
    let diff = TextDiff::from_lines(expected, actual);
    let groups = diff.grouped_ops(CONTEXT_LINES);
    if groups.is_empty() {
        return String::new();
    }

    let mut out = String::from("*** expected\n--- actual\n");

    for group in groups {
        let old_range = group[0].old_range().start..group[group.len() - 1].old_range().end;
        let new_range = group[0].new_range().start..group[group.len() - 1].new_range().end;
        let has_old_changes = group
            .iter()
            .any(|op| matches!(op, DiffOp::Delete { .. } | DiffOp::Replace { .. }));
        let has_new_changes = group
            .iter()
            .any(|op| matches!(op, DiffOp::Insert { .. } | DiffOp::Replace { .. }));

        out.push_str("***************\n");
        let _ = writeln!(out, "*** {} ****", format_hunk_range(&old_range));
        if has_old_changes {
            for op in &group {
                match *op {
                    DiffOp::Equal { old_index, len, .. } => {
                        write_diff_lines(&mut out, "  ", old_index..old_index + len, |idx| {
                            diff.old_slice(idx)
                        });
                    }
                    DiffOp::Delete {
                        old_index, old_len, ..
                    } => {
                        write_diff_lines(&mut out, "- ", old_index..old_index + old_len, |idx| {
                            diff.old_slice(idx)
                        });
                    }
                    DiffOp::Replace {
                        old_index, old_len, ..
                    } => {
                        write_diff_lines(&mut out, "! ", old_index..old_index + old_len, |idx| {
                            diff.old_slice(idx)
                        });
                    }
                    DiffOp::Insert { .. } => {}
                }
            }
        }

        let _ = writeln!(out, "--- {} ----", format_hunk_range(&new_range));
        if has_new_changes {
            for op in &group {
                match *op {
                    DiffOp::Equal { new_index, len, .. } => {
                        write_diff_lines(&mut out, "  ", new_index..new_index + len, |idx| {
                            diff.new_slice(idx)
                        });
                    }
                    DiffOp::Insert {
                        new_index, new_len, ..
                    } => {
                        write_diff_lines(&mut out, "+ ", new_index..new_index + new_len, |idx| {
                            diff.new_slice(idx)
                        });
                    }
                    DiffOp::Replace {
                        new_index, new_len, ..
                    } => {
                        write_diff_lines(&mut out, "! ", new_index..new_index + new_len, |idx| {
                            diff.new_slice(idx)
                        });
                    }
                    DiffOp::Delete { .. } => {}
                }
            }
        }
    }

    out
}

fn format_hunk_range(range: &Range<usize>) -> String {
    if range.is_empty() {
        range.start.to_string()
    } else if range.start + 1 == range.end {
        (range.start + 1).to_string()
    } else {
        format!("{},{}", range.start + 1, range.end)
    }
}

fn write_diff_lines<'a, F>(out: &mut String, prefix: &str, range: Range<usize>, mut line_at: F)
where
    F: FnMut(usize) -> Option<&'a str>,
{
    for index in range {
        if let Some(line) = line_at(index) {
            out.push_str(prefix);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push('\n');
            }
        }
    }
}

/// Formats a failure report from a [`PipelineSummary`].
pub fn format_failure_report(summary: &PipelineSummary) -> String {
    let mut out = format!(
        "{} of {} corpus file(s) failed ({} ignored):\n",
        summary.total_failures, summary.files_checked, summary.files_ignored
    );
    for (_, detail) in &summary.failures {
        let _ = write!(out, "\n{detail}\n");
    }
    if summary.total_failures > summary.failures.len() {
        let omitted = summary.total_failures - summary.failures.len();
        let _ = writeln!(
            out,
            "\n... and {omitted} additional failing file(s) omitted"
        );
    }
    out
}

/// Runs a concurrent worker pool where each `.abc` file is processed as one work item.
///
/// Files are scheduled in descending byte-size order so multi-tune files start
/// first and minimize multi-core tail latency, while failures are reported in
/// deterministic sorted path order.
///
/// # Panics
///
/// Panics if spawning a worker thread fails or if a worker closure panics.
pub fn run_file_pipeline<FileFn>(
    options: &PipelineOptions<'_>,
    process_file: FileFn,
) -> Result<PipelineSummary, String>
where
    FileFn: Fn(&str, &str) -> Result<(), String> + Send + Sync,
{
    let (mut files, files_ignored) =
        collect_abc_inputs(options.inputs_dir, options.ignore_list, options.filter)?;
    files.sort_by_cached_key(|relative_path| {
        let byte_len = fs::metadata(options.inputs_dir.join(relative_path))
            .map_or(0, |metadata| metadata.len());
        Reverse(byte_len)
    });

    let files_checked = files.len();
    if files_checked == 0 {
        return Ok(PipelineSummary {
            files_checked: 0,
            files_ignored,
            failures: Vec::new(),
            total_failures: 0,
        });
    }

    let worker_count = options.workers.clamp(1, files_checked);
    let next_index = AtomicUsize::new(0);
    let inputs_dir = options.inputs_dir;
    let process_ref = &process_file;
    let files_ref = &files;
    let next_ref = &next_index;

    let mut all_failures = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for worker_index in 0..worker_count {
            handles.push(
                thread::Builder::new()
                    .name(format!("corpus-worker-{worker_index}"))
                    .spawn_scoped(scope, move || {
                        let mut local_failures = Vec::new();
                        loop {
                            let index = next_ref.fetch_add(1, Ordering::Relaxed);
                            let Some(relative_path) = files_ref.get(index) else {
                                break;
                            };
                            let full_path = inputs_dir.join(relative_path);
                            let outcome = match fs::read_to_string(&full_path) {
                                Ok(source) => process_ref(relative_path, &source),
                                Err(error) => {
                                    Err(format!("could not read {relative_path}: {error}"))
                                }
                            };
                            if let Err(message) = outcome {
                                local_failures.push((relative_path.clone(), message));
                            }
                        }
                        local_failures
                    })
                    .expect("spawn corpus worker thread"),
            );
        }

        let mut merged = Vec::new();
        for handle in handles {
            merged.extend(handle.join().expect("corpus worker panicked"));
        }
        merged
    });

    all_failures.sort_by(|(left, _), (right, _)| left.cmp(right));
    let total_failures = all_failures.len();
    all_failures.truncate(options.max_reported_failures);

    Ok(PipelineSummary {
        files_checked,
        files_ignored,
        failures: all_failures,
        total_failures,
    })
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::time::SystemTime;
    use std::time::UNIX_EPOCH;

    use super::IgnoreConfig;
    use super::IgnoreList;
    use super::PipelineOptions;
    use super::context_diff;
    use super::parse_ignore_config;
    use super::parse_jobs_env;
    use super::run_file_pipeline;

    #[test]
    fn ignore_list_excludes_matching_file_names_and_relative_paths() {
        let ignore = IgnoreList::parse(
            "
            # skip noisy files
            broken.abc

            subdir/only_here.abc
            ",
        );
        assert!(ignore.matches("broken.abc"));
        assert!(ignore.matches("nested/broken.abc"));
        assert!(ignore.matches("subdir/only_here.abc"));
        assert!(!ignore.matches("other/only_here.abc"));
        assert!(!ignore.matches("valid.abc"));
    }

    #[test]
    fn ignore_and_jobs_env_parsing_handles_valid_and_invalid_values() {
        assert_eq!(
            parse_ignore_config(None, None).unwrap(),
            IgnoreConfig::Default
        );
        assert_eq!(
            parse_ignore_config(Some("0"), None).unwrap(),
            IgnoreConfig::Default
        );
        assert_eq!(
            parse_ignore_config(Some("1"), None).unwrap(),
            IgnoreConfig::Disabled
        );
        assert_eq!(
            parse_ignore_config(Some("true"), None).unwrap(),
            IgnoreConfig::Disabled
        );
        assert_eq!(
            parse_ignore_config(None, Some("alt.txt")).unwrap(),
            IgnoreConfig::File(PathBuf::from("alt.txt"))
        );
        assert!(parse_ignore_config(Some("1"), Some("alt.txt")).is_err());
        assert!(parse_ignore_config(Some("maybe"), None).is_err());

        assert!(parse_jobs_env(None).unwrap() >= 1);
        assert_eq!(parse_jobs_env(Some("4")).unwrap(), 4);
        assert!(parse_jobs_env(Some("0")).is_err());
        assert!(parse_jobs_env(Some("abc")).is_err());
    }

    #[test]
    fn context_diff_formats_single_and_multi_hunk_changes() {
        assert_eq!(context_diff("a\nb\n", "a\nb\n"), "");

        let expected = "a\nb\nc\nd\ne\n";
        let actual = "a\nb\nX\nd\ne\n";
        let diff = context_diff(expected, actual);
        assert!(diff.contains("*** expected\n--- actual\n***************\n"));
        assert!(diff.contains("! c\n"), "{diff}");
        assert!(diff.contains("! X\n"), "{diff}");

        let added = context_diff("a\nb\n", "a\nnew\nb\n");
        assert!(added.contains("+ new\n"), "{added}");

        let deleted = context_diff("a\nold\nb\n", "a\nb\n");
        assert!(deleted.contains("- old\n"), "{deleted}");

        // Distant changes should emit two separate hunks instead of dumping the middle.
        let mut big_expected = String::new();
        let mut big_actual = String::new();
        for i in 1..=20 {
            let exp_line = if i == 2 {
                "OLD_TOP\n".to_owned()
            } else if i == 19 {
                "OLD_BOT\n".to_owned()
            } else {
                format!("line {i}\n")
            };
            let act_line = if i == 2 {
                "NEW_TOP\n".to_owned()
            } else if i == 19 {
                "NEW_BOT\n".to_owned()
            } else {
                format!("line {i}\n")
            };
            big_expected.push_str(&exp_line);
            big_actual.push_str(&act_line);
        }
        let multi = context_diff(&big_expected, &big_actual);
        assert_eq!(multi.matches("***************\n").count(), 2, "{multi}");
        assert!(!multi.contains("line 10\n"), "{multi}");
    }

    #[test]
    fn file_pipeline_sorts_and_caps_failures_across_workers() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "corpus-harness-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("c.abc"), "bad 3\n").unwrap();
        fs::write(dir.join("a.abc"), "bad 1 larger content\n").unwrap();
        fs::write(dir.join("b.abc"), "ok\n").unwrap();
        fs::write(dir.join("ignored.abc"), "bad ignored\n").unwrap();

        let ignore = IgnoreList::parse("ignored.abc\n");
        let summary = run_file_pipeline(
            &PipelineOptions {
                inputs_dir: &dir,
                ignore_list: &ignore,
                filter: None,
                workers: 2,
                max_reported_failures: 1,
            },
            |rel, src| {
                if src.starts_with("bad") {
                    Err(format!("{rel} failed"))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap();

        assert_eq!(summary.files_checked, 3);
        assert_eq!(summary.files_ignored, 1);
        assert_eq!(summary.total_failures, 2);
        assert_eq!(summary.failures.len(), 1);
        assert_eq!(summary.failures[0].0, "a.abc");

        fs::remove_dir_all(&dir).unwrap();
    }
}
