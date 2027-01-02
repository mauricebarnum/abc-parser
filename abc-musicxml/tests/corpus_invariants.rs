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

//! Corpus-wide `MusicXML` 4.0 XSD, semantic, and provenance invariant tests
//! across `testdata/corpus/`, plus curated golden `.musicxml` snapshot checks.

#[path = "common/xsd.rs"]
mod xsd;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread;

use abc_musicxml::AnnotationLevel;
use abc_musicxml::MusicXmlOptions;
use abc_musicxml::SourceMap;
use abc_musicxml::decode_xml_comment;
use abc_musicxml::document_to_musicxml;
use abc_musicxml::extract_tune_identity;
use abc_musicxml::tune_to_musicxml;
use abc_parser::DocumentItem;
use abc_parser::IntoOwnedAst;
use abc_parser::SimpleSpan;
use abc_parser::parse;
use corpus_harness::DEFAULT_MAX_REPORTED_FAILURES;
use corpus_harness::PipelineSummary;
use corpus_harness::collect_abc_inputs;
use corpus_harness::context_diff;
use corpus_harness::format_failure_report;
use corpus_harness::load_env_settings;
use corpus_harness::normalize_separators;

const INPUTS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/corpus");
const MUSICXML_CORPUS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");
const EXPECTED_DIR: &str = "expected";

/// Curated golden tune specification `(corpus_relative_path, x_ref, snapshot_stem)`.
const CURATED_GOLDENS: &[(&str, u32, &str)] = &[
    ("local/valid_simple.abc", 1, "local_valid_simple"),
    ("local/warnings_showcase.abc", 1, "local_warnings_showcase"),
    (
        "nottingham_database/ashover.abc",
        3,
        "nottingham_ashover_x3_black_boy",
    ),
    (
        "nottingham_database/ashover.abc",
        9,
        "nottingham_ashover_x9_chaco_waltz",
    ),
    (
        "nottingham_database/ashover.abc",
        28,
        "nottingham_ashover_x28_one_more_dance",
    ),
    (
        "nottingham_database/hpps.abc",
        5,
        "nottingham_hpps_x5_blue_bell_polka",
    ),
    (
        "nottingham_database/jigs.abc",
        71,
        "nottingham_jigs_x71_debbies_jig",
    ),
    (
        "nottingham_database/jigs.abc",
        111,
        "nottingham_jigs_x111_goat_on_the_hill",
    ),
    (
        "nottingham_database/morris.abc",
        2,
        "nottingham_morris_x2_abram_circle",
    ),
    (
        "nottingham_database/playford.abc",
        12,
        "nottingham_playford_x12_rufty_tufty",
    ),
    (
        "nottingham_database/reelsA-C.abc",
        71,
        "nottingham_reels_ac_x71_ocarolans_concerto",
    ),
    (
        "nottingham_database/reelsD-G.abc",
        80,
        "nottingham_reels_dg_x80_green_meadow",
    ),
    (
        "nottingham_database/slip.abc",
        3,
        "nottingham_slip_x3_gingerhogs_no2",
    ),
    (
        "nottingham_database/waltzes.abc",
        1,
        "nottingham_waltzes_x1_alnwick_castle",
    ),
    (
        "nottingham_database/xmas.abc",
        1,
        "nottingham_xmas_x1_boars_head",
    ),
];

/// Removes Level 1 (`<!-- <source_name>:... -->`) and Level 2 (`<!-- @... -->`)
/// provenance comment lines from `verbose_xml`.
fn strip_provenance_comment_lines(verbose_xml: &str, source_name: &str) -> String {
    let line_prefix = format!("<!-- {source_name}:");
    let mut out = String::with_capacity(verbose_xml.len());
    for line in verbose_xml.split_inclusive('\n') {
        let trimmed = line.trim();
        let is_provenance = trimmed.ends_with(" -->")
            && (trimmed.starts_with(&line_prefix) || trimmed.starts_with("<!-- @"));
        if !is_provenance {
            out.push_str(line);
        }
    }
    out
}

const fn is_valid_xml_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000D}'
            | '\u{0020}'..='\u{D7FF}'
            | '\u{E000}'..='\u{FFFD}'
            | '\u{10000}'..='\u{10FFFF}'
    )
}

fn filter_valid_xml_chars(text: &str) -> String {
    text.chars().filter(|&ch| is_valid_xml_char(ch)).collect()
}

/// Parses a `[start..end]` byte span inside a verbose provenance comment.
fn parse_byte_span(token: &str) -> Option<(usize, usize)> {
    let inner = token.strip_prefix('[')?.strip_suffix(']')?;
    let (start_str, end_str) = inner.split_once("..")?;
    let start = start_str.parse::<usize>().ok()?;
    let end = end_str.parse::<usize>().ok()?;
    Some((start, end))
}

/// Verifies `musicxml.xsd` conformance, semantic XML invariants, and provenance
/// comment round-trips on one lowered `AnnotationLevel::Verbose` document.
fn verify_verbose_xml_invariants(
    label: &str,
    source_name: &str,
    source_map: &SourceMap<'_>,
    verbose_xml: &str,
) -> Result<(), String> {
    xsd::check_musicxml(verbose_xml).map_err(|error| format!("{label}: {error}"))?;

    let stripped = xsd::strip_doctype(verbose_xml);
    let doc = roxmltree::Document::parse(&stripped)
        .map_err(|error| format!("{label}: roxmltree parse failed: {error}"))?;

    let root = doc.root_element();
    if root.tag_name().name() != "score-partwise" {
        return Err(format!(
            "{label}: unexpected root element <{}>",
            root.tag_name().name()
        ));
    }
    if root.attribute("version") != Some("4.0") {
        return Err(format!(
            "{label}: expected version=\"4.0\", found {:?}",
            root.attribute("version")
        ));
    }

    let mut declared_parts = BTreeSet::new();
    let Some(part_list) = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "part-list")
    else {
        return Err(format!("{label}: missing <part-list>"));
    };
    for score_part in part_list
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "score-part")
    {
        let id = score_part.attribute("id").unwrap_or("");
        if id.is_empty() {
            return Err(format!("{label}: <score-part> has missing/empty id"));
        }
        if !declared_parts.insert(id) {
            return Err(format!("{label}: duplicate <score-part id={id:?}>"));
        }
    }
    if declared_parts.is_empty() {
        return Err(format!(
            "{label}: <part-list> declared zero <score-part> elements"
        ));
    }

    let mut body_parts = BTreeSet::new();
    for part in root
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "part")
    {
        let id = part.attribute("id").unwrap_or("");
        if !declared_parts.contains(id) {
            return Err(format!(
                "{label}: <part id={id:?}> not declared in <part-list>"
            ));
        }
        if !body_parts.insert(id) {
            return Err(format!("{label}: duplicate <part id={id:?}>"));
        }
    }
    if body_parts != declared_parts {
        return Err(format!(
            "{label}: part IDs mismatch: declared={declared_parts:?}, body={body_parts:?}"
        ));
    }

    let line_prefix = format!("{source_name}:");
    for node in doc.descendants() {
        if node.is_element() {
            let tag = node.tag_name().name();
            if tag == "divisions" || tag == "duration" {
                let text = node.text().unwrap_or("").trim();
                let value = text.parse::<u64>().map_err(|error| {
                    format!("{label}: non-integer <{tag}>{text}</{tag}>: {error}")
                })?;
                if value == 0 {
                    return Err(format!("{label}: non-positive <{tag}>{text}</{tag}>"));
                }
            }
        } else if node.is_comment() {
            let raw_comment = node.text().unwrap_or("");
            let body = raw_comment
                .strip_prefix(' ')
                .and_then(|rest| rest.strip_suffix(' '))
                .unwrap_or(raw_comment);

            if let Some(after_name) = body.strip_prefix(&line_prefix) {
                verify_line_comment(label, source_map, after_name)?;
            } else if body.starts_with('@') {
                verify_verbose_comment(label, source_map, body)?;
            }
        }
    }

    Ok(())
}

fn verify_line_comment(
    label: &str,
    source_map: &SourceMap<'_>,
    after_name: &str,
) -> Result<(), String> {
    let (line_str, payload) = if let Some((num, rest)) = after_name.split_once(": ") {
        (num, Some(rest))
    } else if let Some(num) = after_name.strip_suffix(':') {
        (num, None)
    } else {
        return Err(format!(
            "{label}: malformed Level 1 provenance comment after source name: {after_name:?}"
        ));
    };

    let line_num = line_str
        .parse::<usize>()
        .map_err(|error| format!("{label}: invalid line number {line_str:?}: {error}"))?;
    if line_num == 0 || line_num > source_map.line_count() {
        return Err(format!(
            "{label}: Level 1 line number {line_num} out of bounds (lines={})",
            source_map.line_count()
        ));
    }

    let expected_raw = filter_valid_xml_chars(source_map.line_text(line_num - 1));
    match payload {
        Some(encoded) => {
            let decoded = decode_xml_comment(encoded);
            if decoded != expected_raw {
                return Err(format!(
                    "{label}: Level 1 comment round-trip mismatch at line {line_num}: decoded={decoded:?}, expected={expected_raw:?}"
                ));
            }
        }
        None => {
            if !expected_raw.is_empty() {
                return Err(format!(
                    "{label}: empty Level 1 comment at line {line_num} for non-empty line {expected_raw:?}"
                ));
            }
        }
    }

    Ok(())
}

fn verify_verbose_comment(
    label: &str,
    source_map: &SourceMap<'_>,
    body: &str,
) -> Result<(), String> {
    let (header_part, snippet_part) = match body.find("]: ") {
        Some(index) => (&body[..=index], Some(&body[index + 3..])),
        None => (body, None),
    };

    let mut primary_span = None;
    for segment in header_part.split(" + ") {
        let Some((_, span_token)) = segment.split_once(' ') else {
            return Err(format!(
                "{label}: malformed Level 2 provenance segment: {segment:?}"
            ));
        };
        let Some((start, end)) = parse_byte_span(span_token) else {
            return Err(format!(
                "{label}: invalid byte span {span_token:?} in Level 2 comment {body:?}"
            ));
        };
        let source = source_map.source();
        if start > end || end > source.len() {
            return Err(format!(
                "{label}: out-of-bounds Level 2 span {start}..{end} (len={})",
                source.len()
            ));
        }
        if !source.is_char_boundary(start) || !source.is_char_boundary(end) {
            return Err(format!(
                "{label}: non-UTF-8-boundary Level 2 span {start}..{end}"
            ));
        }
        if primary_span.is_none() {
            primary_span = Some((start, end));
        }
    }

    if let (Some((start, end)), Some(encoded_snippet)) = (primary_span, snippet_part) {
        let expected_snippet =
            filter_valid_xml_chars(source_map.slice(SimpleSpan::from(start..end)));
        let decoded = decode_xml_comment(encoded_snippet);
        if decoded != expected_snippet {
            return Err(format!(
                "{label}: Level 2 snippet round-trip mismatch for {start}..{end}: decoded={decoded:?}, expected={expected_snippet:?}"
            ));
        }
    }

    Ok(())
}

/// One lowered tune queued for concurrent XSD, DOM, and provenance validation.
struct TuneVerifyWork<'a> {
    relative_path: &'a str,
    tune_index: usize,
    source_map: Arc<SourceMap<'a>>,
    verbose_xml: String,
    none_xml: String,
}

/// Validates XSD conformance, semantic XML invariants, and Verbose/None equivalence for one tune.
fn verify_lowered_tune(work: &TuneVerifyWork<'_>) -> Result<(), String> {
    let label = format!("{} (tune#{})", work.relative_path, work.tune_index);
    verify_verbose_xml_invariants(
        &label,
        work.relative_path,
        &work.source_map,
        &work.verbose_xml,
    )?;
    let stripped_verbose = strip_provenance_comment_lines(&work.verbose_xml, work.relative_path);
    if stripped_verbose != work.none_xml {
        return Err(format!(
            "{label}: stripping provenance comments from Verbose output did not match None output"
        ));
    }
    Ok(())
}

/// Parses a complete `.abc` file, requires recovery, lowers every tune, and enqueues XSD validation work.
fn parse_and_enqueue_file<'a>(
    relative_path: &'a str,
    source: &'a str,
    work_tx: &mpsc::SyncSender<TuneVerifyWork<'a>>,
) -> Result<(), String> {
    let report = parse(source);
    let Some(document) = report.output else {
        return Err(format!(
            "{relative_path}: parse failed to recover (produced no document; {} error(s))",
            report.errors.len()
        ));
    };
    let owned = document
        .into_owned(source)
        .map_err(|error| format!("{relative_path}: {error}"))?;
    if owned.tunes().next().is_none() {
        return Ok(());
    }

    let verbose_options = MusicXmlOptions::new()
        .with_source_name(relative_path)
        .with_annotation_level(AnnotationLevel::Verbose)
        .with_recover(true);
    let verbose_outputs = document_to_musicxml(&owned, Some(source), &verbose_options)
        .map_err(|error| format!("{relative_path} (Verbose): lowering failed: {error}"))?;

    let none_options = MusicXmlOptions::new()
        .with_source_name(relative_path)
        .with_annotation_level(AnnotationLevel::None)
        .with_recover(true);
    let none_outputs = document_to_musicxml(&owned, Some(source), &none_options)
        .map_err(|error| format!("{relative_path} (None): lowering failed: {error}"))?;

    let source_map = Arc::new(SourceMap::new(source, relative_path));
    for (tune_index, (verbose_out, none_out)) in
        verbose_outputs.into_iter().zip(none_outputs).enumerate()
    {
        work_tx
            .send(TuneVerifyWork {
                relative_path,
                tune_index,
                source_map: Arc::clone(&source_map),
                verbose_xml: verbose_out.xml,
                none_xml: none_out.xml,
            })
            .expect("XSD worker channel closed unexpectedly");
    }

    Ok(())
}

#[test]
fn corpus_musicxml_xsd_semantic_and_provenance_invariants() {
    let inputs_dir = Path::new(INPUTS_DIR);
    let corpus_dir = Path::new(MUSICXML_CORPUS_DIR);
    let settings = load_env_settings(corpus_dir).unwrap_or_else(|error| panic!("{error}"));
    let (files, files_ignored) = collect_abc_inputs(
        inputs_dir,
        &settings.ignore_list,
        settings.filter.as_deref(),
    )
    .unwrap_or_else(|error| panic!("{error}"));

    let loaded_files: Vec<(String, Result<String, String>)> = files
        .into_iter()
        .map(|relative_path| {
            let full_path = inputs_dir.join(&relative_path);
            let source = fs::read_to_string(&full_path)
                .map_err(|error| format!("could not read {relative_path}: {error}"));
            (relative_path, source)
        })
        .collect();

    let workers = settings.workers.max(1);
    let mut failures_by_file = BTreeMap::<String, String>::new();

    thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<TuneVerifyWork<'_>>((workers * 4).max(4));
        let shared_rx = Arc::new(Mutex::new(work_rx));
        let mut handles = Vec::with_capacity(workers);

        for worker_index in 0..workers {
            let rx = Arc::clone(&shared_rx);
            handles.push(
                thread::Builder::new()
                    .name(format!("musicxml-xsd-{worker_index}"))
                    .spawn_scoped(scope, move || {
                        let mut local_failures = Vec::new();
                        loop {
                            let item = rx.lock().expect("XSD work queue mutex poisoned").recv();
                            let Ok(work) = item else {
                                break;
                            };
                            if let Err(message) = verify_lowered_tune(&work) {
                                local_failures.push((work.relative_path.to_owned(), message));
                            }
                        }
                        local_failures
                    })
                    .expect("spawn musicxml XSD worker thread"),
            );
        }
        drop(shared_rx);

        for (relative_path, read_result) in &loaded_files {
            let outcome = match read_result {
                Ok(source) => parse_and_enqueue_file(relative_path, source, &work_tx),
                Err(message) => Err(message.clone()),
            };
            if let Err(message) = outcome {
                failures_by_file
                    .entry(relative_path.clone())
                    .or_insert(message);
            }
        }
        drop(work_tx);

        for handle in handles {
            for (relative_path, message) in handle.join().expect("musicxml XSD worker panicked") {
                failures_by_file.entry(relative_path).or_insert(message);
            }
        }
    });

    let total_failures = failures_by_file.len();
    let failures = failures_by_file
        .into_iter()
        .take(DEFAULT_MAX_REPORTED_FAILURES)
        .collect();
    let summary = PipelineSummary {
        files_checked: loaded_files.len(),
        files_ignored,
        failures,
        total_failures,
    };

    assert!(
        summary.total_failures == 0,
        "{}",
        format_failure_report(&summary)
    );
}

/// Normalizes the build-specific `<software>abc-musicxml ...</software>` tag
/// so curated golden `.musicxml` files stay stable across commits and versions.
fn normalize_software_tag(xml: &str) -> String {
    const OPEN: &str = "<software>abc-musicxml ";
    const CLOSE: &str = "</software>";
    let Some(start) = xml.find(OPEN) else {
        return xml.to_owned();
    };
    let rest = &xml[start + OPEN.len()..];
    let Some(end_offset) = rest.find(CLOSE) else {
        return xml.to_owned();
    };
    let mut out = String::with_capacity(xml.len());
    out.push_str(&xml[..start + OPEN.len()]);
    out.push_str("VERSION");
    out.push_str(&rest[end_offset..]);
    out
}

fn load_and_lower_curated_tune(
    inputs_dir: &Path,
    relative_path: &str,
    target_x: u32,
    snapshot_stem: &str,
) -> String {
    let input_path = inputs_dir.join(relative_path);
    let source = fs::read_to_string(&input_path).unwrap_or_else(|error| {
        panic!(
            "could not read curated corpus file {}: {error}",
            input_path.display()
        )
    });
    let report = parse(source.as_str());
    let document = report.output.unwrap_or_else(|| {
        panic!(
            "{relative_path} failed to recover while loading X:{target_x}: {:?}",
            report.errors
        )
    });
    let owned = document
        .into_owned(source.as_str())
        .unwrap_or_else(|error| panic!("{relative_path}: into_owned failed: {error}"));
    let file_header = owned.header;
    let tune = owned
        .items
        .into_iter()
        .find_map(|item| match item.value {
            DocumentItem::Tune(tune) if extract_tune_identity(&tune).0 == Some(target_x) => {
                Some(tune)
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("{relative_path} did not resolve tune X:{target_x} for {snapshot_stem}")
        });

    let options = MusicXmlOptions::new()
        .with_source_name(relative_path)
        .with_annotation_level(AnnotationLevel::None)
        .with_recover(true);
    let output = tune_to_musicxml(&tune, &file_header, Some(&source), &options)
        .unwrap_or_else(|error| panic!("{snapshot_stem}: lowering failed: {error}"));
    xsd::assert_valid_musicxml(&output.xml);
    normalize_software_tag(&output.xml)
}

#[test]
fn corpus_curated_golden_musicxml() {
    let inputs_dir = Path::new(INPUTS_DIR);
    let corpus_dir = Path::new(MUSICXML_CORPUS_DIR);
    let expected_dir = corpus_dir.join(EXPECTED_DIR);
    let actual_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("corpus-musicxml-actual");
    let settings = load_env_settings(corpus_dir).unwrap_or_else(|error| panic!("{error}"));

    let filter = settings
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(normalize_separators);

    fs::create_dir_all(&actual_dir).unwrap_or_else(|error| {
        panic!("could not create {}: {error}", actual_dir.display());
    });
    if settings.update {
        fs::create_dir_all(&expected_dir).unwrap_or_else(|error| {
            panic!("could not create {}: {error}", expected_dir.display());
        });
    }

    let mut failures = Vec::new();
    for &(relative_path, target_x, snapshot_stem) in CURATED_GOLDENS {
        if let Some(needle) = filter.as_deref()
            && !relative_path.contains(needle)
            && !snapshot_stem.contains(needle)
        {
            continue;
        }

        let actual_xml =
            load_and_lower_curated_tune(inputs_dir, relative_path, target_x, snapshot_stem);

        let file_name = format!("{snapshot_stem}.musicxml");
        let expected_path = expected_dir.join(&file_name);
        let actual_path = actual_dir.join(&file_name);
        fs::write(&actual_path, &actual_xml).unwrap_or_else(|error| {
            panic!("could not write {}: {error}", actual_path.display());
        });

        if settings.update {
            fs::write(&expected_path, &actual_xml).unwrap_or_else(|error| {
                panic!("could not update {}: {error}", expected_path.display());
            });
            continue;
        }

        match fs::read_to_string(&expected_path) {
            Ok(expected) if expected == actual_xml => {}
            Ok(expected) => {
                let diff = context_diff(&expected, &actual_xml);
                failures.push(format!(
                    "curated MusicXML golden mismatch for {snapshot_stem} ({relative_path} X:{target_x})\nexpected: {}\nactual:   {}\n\n{diff}",
                    expected_path.display(),
                    actual_path.display()
                ));
            }
            Err(error) => {
                failures.push(format!(
                    "could not read expected golden {}: {error}\nactual output written to {}",
                    expected_path.display(),
                    actual_path.display()
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} curated golden(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}
