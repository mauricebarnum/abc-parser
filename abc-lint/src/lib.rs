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

//! Library interface for validating ABC 2.1 input and applying deterministic fixes.

use std::collections::BTreeSet;

use abc_parser::BarDurationOptions;
use abc_parser::BarDurationPickupPolicy;
use abc_parser::Decoration;
use abc_parser::Document;
use abc_parser::DocumentItem;
use abc_parser::ErrorKind;
use abc_parser::Field;
use abc_parser::FieldKind;
use abc_parser::FieldValue;
use abc_parser::Fraction;
use abc_parser::IntoOwnedAst;
use abc_parser::Line;
use abc_parser::MusicElement;
use abc_parser::ParseError;
use abc_parser::ParseWarning;
use abc_parser::ParserOptions;
use abc_parser::SimpleSpan;
use abc_parser::Tempo;
use abc_parser::Tune;
use abc_parser::bar_duration_warnings;
use abc_parser::parse_with_options;

/// How free text blocks outside any tune are handled.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, clap::ValueEnum)]
pub enum FreeTextMode {
    /// Accept free text blocks silently (default).
    #[default]
    Accept,
    /// Emit a warning for each free text block.
    Warn,
}

/// Configuration controlling which warnings [`lint_source`] emits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LintOptions {
    /// Policy for free text blocks outside any tune.
    pub free_text: FreeTextMode,
}

impl LintOptions {
    /// Creates default lint options matching the `abc-lint` command defaults.
    pub const fn new() -> Self {
        Self {
            free_text: FreeTextMode::Accept,
        }
    }

    /// Creates lint options with all optional warnings enabled.
    pub const fn max_warnings() -> Self {
        Self {
            free_text: FreeTextMode::Warn,
        }
    }

    /// Sets how free text blocks outside any tune are handled.
    #[must_use]
    pub const fn free_text(mut self, mode: FreeTextMode) -> Self {
        self.free_text = mode;
        self
    }
}

/// Structured result of linting a single ABC source document.
#[derive(Clone, Debug)]
pub struct LintReport {
    /// Parsed and owned document when the parser produced output.
    pub output: Option<Document<SimpleSpan<usize>, String>>,
    /// Parse errors reported under strict ABC 2.1 validation.
    pub errors: Vec<ParseError<SimpleSpan<usize>>>,
    /// All warnings sorted by source span `(start, end)`.
    pub warnings: Vec<ParseWarning<SimpleSpan<usize>>>,
}

/// Active unit-note-length state while traversing one tune.
#[derive(Clone, Copy)]
struct UnitLengthState {
    value: Fraction,
    explicit: bool,
    body_started: bool,
}

/// One position in a tune header while its field blocks are reordered.
enum HeaderToken<S> {
    FieldSlot,
    Other(abc_parser::Spanned<Line<S, String>, S>),
}

/// One field and any physical continuation lines that belong to it.
struct HeaderFieldBlock<S> {
    rank: u8,
    lines: Vec<abc_parser::Spanned<Line<S, String>, S>>,
}

impl Default for UnitLengthState {
    fn default() -> Self {
        Self {
            value: Fraction::EIGHTH,
            explicit: false,
            body_started: false,
        }
    }
}

/// Parses and lints `source` using strict ABC 2.1 rules and the given `options`.
///
/// The returned warnings combine parser warnings, recommended header-order
/// warnings, fixable-syntax warnings, bar-duration warnings, and (when enabled
/// by [`FreeTextMode::Warn`]) free-text warnings, sorted stably by
/// `(span.start, span.end)`.
pub fn lint_source(source: &str, options: LintOptions) -> Result<LintReport, String> {
    let parsed = parse_with_options(source, ParserOptions::new().strict(true));
    let owned_document = parsed
        .output
        .map(|document| document.into_owned(source))
        .transpose()
        .map_err(|error| format!("could not resolve parsed source text: {error}"))?;
    let order_warnings = owned_document
        .as_ref()
        .map(recommended_order_warnings)
        .unwrap_or_default();
    let fixable_warnings = owned_document
        .as_ref()
        .map(fixable_syntax_warnings)
        .unwrap_or_default();
    let bar_duration_warnings = owned_document
        .as_ref()
        .map(|document| {
            bar_duration_warnings(
                document,
                BarDurationOptions::new().pickup_policy(BarDurationPickupPolicy::FirstAndLast),
            )
        })
        .unwrap_or_default();
    let free_text_warnings = if matches!(options.free_text, FreeTextMode::Warn) {
        owned_document
            .as_ref()
            .map(free_text_warnings)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut warnings = parsed
        .warnings
        .into_iter()
        .chain(order_warnings)
        .chain(fixable_warnings)
        .chain(bar_duration_warnings)
        .chain(free_text_warnings)
        .collect::<Vec<_>>();
    warnings.sort_by_key(|warning| (warning.span.start, warning.span.end));

    Ok(LintReport {
        output: owned_document,
        errors: parsed.errors,
        warnings,
    })
}

/// Applies deterministic fixes throughout an owned document.
pub fn fix_document<S>(document: &mut Document<S, String>) -> Result<(), String>
where
    S: Clone,
{
    let mut global_state = UnitLengthState::default();
    fix_lines(&mut document.header, &mut global_state)?;
    let header_len = document.header.len();
    remove_overridden_fields(&mut document.header, header_len);
    let mut used_references = document
        .tunes()
        .flat_map(|tune| &tune.lines)
        .filter_map(|line| match &line.value {
            Line::Field(Field {
                value: FieldValue::Reference(value),
                ..
            }) => Some(*value),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let mut next_reference = 1_u64;
    for tune in document.tunes_mut() {
        let mut tune_state = global_state;
        tune_state.body_started = false;
        let state_at_music = fix_lines(&mut tune.lines, &mut tune_state)?;
        preserve_unit_length_across_early_key(tune, state_at_music);
        let header_end = tune
            .lines
            .iter()
            .position(|line| matches!(line.value, Line::Music(_)))
            .unwrap_or(tune.lines.len());
        remove_overridden_fields(&mut tune.lines, header_end);
        ensure_reference(tune, &mut used_references, &mut next_reference)?;
        reorder_tune_header(tune);
    }
    Ok(())
}

/// Emits one warning per free text block in the document.
fn free_text_warnings<S, T>(document: &Document<S, T>) -> Vec<ParseWarning<S>>
where
    S: Clone,
{
    document
        .items
        .iter()
        .filter_map(|item| match &item.value {
            DocumentItem::FreeText(_) => Some(ParseWarning {
                kind: ErrorKind::FreeTextOutsideTune,
                message: "free text block is not part of any tune".to_owned(),
                span: item.span.clone(),
                related: Vec::new(),
            }),
            _ => None,
        })
        .collect()
}

/// Reports deterministic source changes performed by the fixer for deprecated
/// syntax, missing or empty references, and redundant definitions.
fn fixable_syntax_warnings(
    document: &Document<SimpleSpan<usize>, String>,
) -> Vec<ParseWarning<SimpleSpan<usize>>> {
    let mut warnings = Vec::new();
    collect_line_fix_warnings(&document.header, document.header.len(), &mut warnings);
    for tune in document.tunes() {
        if !tune.lines.iter().any(|line| {
            matches!(
                line.value,
                Line::Field(Field {
                    kind: FieldKind::Reference,
                    ..
                })
            )
        }) && let Some(line) = tune.lines.first()
        {
            warnings.push(ParseWarning {
                kind: ErrorKind::FixableSyntax,
                message: "missing X: field will be assigned a unique reference by --fix".to_owned(),
                span: line.span,
                related: Vec::new(),
            });
        }
        let header_end = tune
            .lines
            .iter()
            .position(|line| matches!(line.value, Line::Music(_)))
            .unwrap_or(tune.lines.len());
        collect_line_fix_warnings(&tune.lines, header_end, &mut warnings);
        warnings.extend(interspersed_continuation_warnings(
            &tune.lines[..header_end],
        ));
        for line in &tune.lines {
            if let Line::Music(elements) = &line.value {
                for element in elements {
                    match &element.value {
                        MusicElement::InlineField(Field { key: 'H', .. }) => {
                            warnings.push(ParseWarning {
                                kind: ErrorKind::FixableSyntax,
                                message: "inline H: field will be removed by --fix".to_owned(),
                                span: element.span,
                                related: Vec::new(),
                            });
                        }
                        MusicElement::Decoration(Decoration {
                            legacy_delimiter: true,
                            ..
                        }) => {
                            warnings.push(ParseWarning {
                                kind: ErrorKind::DeprecatedSyntax,
                                message: "deprecated +name+ decoration will be rewritten as !name!"
                                    .to_owned(),
                                span: element.span,
                                related: Vec::new(),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    warnings
}

/// Reports continuations that reordering will reunite with their field.
fn interspersed_continuation_warnings<S>(
    lines: &[abc_parser::Spanned<Line<S, String>, S>],
) -> Vec<ParseWarning<S>>
where
    S: Clone,
{
    let mut warnings = Vec::new();
    let mut has_field = false;
    let mut has_intervening_line = false;
    for line in lines {
        match &line.value {
            Line::Field(_) => {
                has_field = true;
                has_intervening_line = false;
            }
            Line::FieldContinuation(_) if has_field => {
                if has_intervening_line {
                    warnings.push(ParseWarning {
                        kind: ErrorKind::FixableSyntax,
                        message: "field continuation will move next to its field during --fix"
                            .to_owned(),
                        span: line.span.clone(),
                        related: Vec::new(),
                    });
                }
                has_intervening_line = false;
            }
            Line::Comment(_) | Line::Directive(_) if has_field => {
                has_intervening_line = true;
            }
            _ => {
                has_field = false;
                has_intervening_line = false;
            }
        }
    }
    warnings
}

/// Collects fixer diagnostics for one physical-line region.
fn collect_line_fix_warnings<S>(
    lines: &[abc_parser::Spanned<Line<S, String>, S>],
    field_end: usize,
    warnings: &mut Vec<ParseWarning<S>>,
) where
    S: Clone,
{
    for line in lines {
        if let Line::Field(field) = &line.value {
            match field {
                Field { key: 'H', .. } => warnings.push(ParseWarning {
                    kind: ErrorKind::FixableSyntax,
                    message: "H: field will be removed by --fix".to_owned(),
                    span: line.span.clone(),
                    related: Vec::new(),
                }),
                Field {
                    kind: FieldKind::Reference,
                    value: FieldValue::Empty,
                    ..
                } => warnings.push(ParseWarning {
                    kind: ErrorKind::FixableSyntax,
                    message: "empty X: field will be assigned a unique reference by --fix"
                        .to_owned(),
                    span: line.span.clone(),
                    related: Vec::new(),
                }),
                _ => {}
            }
        }
    }
    warnings.extend(redundant_field_warnings(&lines[..field_end]));
}

/// Reports earlier instruction fields made useless by a later definition.
fn redundant_field_warnings<S>(
    lines: &[abc_parser::Spanned<Line<S, String>, S>],
) -> Vec<ParseWarning<S>>
where
    S: Clone,
{
    let mut seen = BTreeSet::new();
    let mut warnings = Vec::new();
    for line in lines.iter().rev() {
        let Line::Field(field) = &line.value else {
            continue;
        };
        let Some(identity) = overriding_field_identity(field) else {
            continue;
        };
        if !seen.insert(identity) {
            warnings.push(ParseWarning {
                kind: ErrorKind::FixableSyntax,
                message: format!(
                    "earlier {}: field is overridden by a later definition and will be removed by --fix",
                    field.key
                ),
                span: line.span.clone(),
                related: Vec::new(),
            });
        }
    }
    warnings.reverse();
    warnings
}

/// Identifies the effective setting assigned by an instruction field.
fn overriding_field_identity(field: &Field<String>) -> Option<String> {
    match (&field.value, field.key) {
        (_, 'K' | 'L' | 'M' | 'P' | 'Q') => Some(field.key.to_string()),
        (FieldValue::Text(text), 'I') => text
            .split_whitespace()
            .next()
            .map(|name| format!("I:{name}")),
        (FieldValue::Voice(voice), 'V') => Some(format!("V:{}", voice.id)),
        (FieldValue::UserSymbol(symbol), 'U') => Some(format!("U:{}", symbol.symbol)),
        (FieldValue::Macro(definition), 'm') => Some(format!("m:{}", definition.pattern.trim())),
        _ => None,
    }
}

/// Reports tune-header fields that depart from the recommended stable order.
fn recommended_order_warnings<S, T>(document: &Document<S, T>) -> Vec<ParseWarning<S>>
where
    S: Clone,
{
    let mut warnings = Vec::new();
    for tune in document.tunes() {
        let mut preceding_fields = Vec::new();
        for line in &tune.lines {
            let Line::Field(field) = &line.value else {
                if matches!(line.value, Line::Music(_)) {
                    break;
                }
                continue;
            };
            let rank = header_field_rank(field.key);
            if field.key != 'X'
                && let Some((_, preceding_key)) = preceding_fields
                    .iter()
                    .find(|(preceding_rank, _)| *preceding_rank > rank)
            {
                warnings.push(ParseWarning {
                    kind: ErrorKind::InvalidFieldOrder,
                    message: format!(
                        "{}: field should appear before {preceding_key}: field in the recommended tune-header order",
                        field.key,
                    ),
                    span: line.span.clone(),
                    related: Vec::new(),
                });
            }
            preceding_fields.push((rank, field.key));
        }
    }
    warnings
}

/// Removes header instruction fields superseded by later definitions.
fn remove_overridden_fields<S>(
    lines: &mut Vec<abc_parser::Spanned<Line<S, String>, S>>,
    field_end: usize,
) {
    let mut seen = BTreeSet::new();
    let mut redundant = BTreeSet::new();
    for (index, line) in lines[..field_end].iter().enumerate().rev() {
        let Line::Field(field) = &line.value else {
            continue;
        };
        let Some(identity) = overriding_field_identity(field) else {
            continue;
        };
        if !seen.insert(identity) {
            redundant.insert(index);
        }
    }

    let mut retained = Vec::with_capacity(lines.len() - redundant.len());
    let mut discard_continuations = false;
    for (index, line) in std::mem::take(lines).into_iter().enumerate() {
        match &line.value {
            Line::Field(_) => discard_continuations = redundant.contains(&index),
            Line::FieldContinuation(_) if discard_continuations => continue,
            Line::FieldContinuation(_) | Line::Comment(_) | Line::Directive(_) => {}
            _ => discard_continuations = false,
        }
        if !redundant.contains(&index) {
            retained.push(line);
        }
    }
    *lines = retained;
}

/// Fixes and filters physical lines while maintaining unit-length state.
fn fix_lines<S>(
    lines: &mut Vec<abc_parser::Spanned<Line<S, String>, S>>,
    state: &mut UnitLengthState,
) -> Result<UnitLengthState, String> {
    let mut fixed = Vec::with_capacity(lines.len());
    let mut discard_field_continuations = false;
    let mut state_at_music = None;
    for mut line in std::mem::take(lines) {
        match &line.value {
            Line::Field(field) => {
                discard_field_continuations = matches!(field.key, 'E' | 'H');
            }
            Line::FieldContinuation(_) if discard_field_continuations => continue,
            Line::FieldContinuation(_)
            | Line::Comment(_)
            | Line::Directive(_)
            | Line::DeprecatedHistoryContinuation(_) => {}
            _ => discard_field_continuations = false,
        }
        if state_at_music.is_none() && matches!(line.value, Line::Music(_)) {
            state_at_music = Some(*state);
        }
        if fix_line(&mut line.value, state)? {
            fixed.push(line);
        }
    }
    *lines = fixed;
    Ok(state_at_music.unwrap_or(*state))
}

/// Supplies an empty or absent tune reference with a unique increasing value.
fn ensure_reference<S>(
    tune: &mut Tune<S, String>,
    used: &mut BTreeSet<u32>,
    next: &mut u64,
) -> Result<(), String>
where
    S: Clone,
{
    let reference_index = tune.lines.iter().position(|line| {
        matches!(
            line.value,
            Line::Field(Field {
                kind: FieldKind::Reference,
                ..
            })
        )
    });
    if let Some(index) = reference_index {
        if let Line::Field(field) = &mut tune.lines[index].value {
            if let FieldValue::Reference(value) = field.value {
                *next = (*next).max(u64::from(value) + 1);
            } else {
                field.value = FieldValue::Reference(allocate_reference(used, next)?);
            }
        }
        let music_index = tune
            .lines
            .iter()
            .position(|line| matches!(line.value, Line::Music(_)));
        if music_index.is_some_and(|music_index| index > music_index) {
            let reference = tune.lines.remove(index);
            tune.lines.insert(0, reference);
        }
        return Ok(());
    }

    let value = allocate_reference(used, next)?;
    let span = tune
        .lines
        .first()
        .ok_or_else(|| "could not assign X: to an empty tune".to_owned())?
        .span
        .clone();
    tune.lines.insert(
        0,
        abc_parser::Spanned {
            value: Line::Field(Field {
                key: 'X',
                kind: FieldKind::Reference,
                value: FieldValue::Reference(value),
            }),
            span,
        },
    );
    Ok(())
}

/// Allocates the next unused reference number without exceeding `u32`.
fn allocate_reference(used: &mut BTreeSet<u32>, next: &mut u64) -> Result<u32, String> {
    loop {
        let candidate = u32::try_from(*next)
            .map_err(|_| "could not assign another increasing X: reference number".to_owned())?;
        *next += 1;
        if used.insert(candidate) {
            return Ok(candidate);
        }
    }
}

/// Reorders tune-header fields while leaving the music body in source order.
fn reorder_tune_header<S>(tune: &mut Tune<S, String>)
where
    S: Clone,
{
    let header_end = tune
        .lines
        .iter()
        .position(|line| matches!(line.value, Line::Music(_)))
        .unwrap_or(tune.lines.len());
    let header = tune.lines.drain(..header_end).collect::<Vec<_>>();
    let mut tokens = Vec::with_capacity(header.len());
    let mut fields = Vec::<HeaderFieldBlock<S>>::new();
    let mut last_field = None;

    for line in header {
        match &line.value {
            Line::Field(field) => {
                last_field = Some(fields.len());
                fields.push(HeaderFieldBlock {
                    rank: header_field_rank(field.key),
                    lines: vec![line],
                });
                tokens.push(HeaderToken::FieldSlot);
            }
            Line::FieldContinuation(_) => {
                if let Some(index) = last_field {
                    fields[index].lines.push(line);
                } else {
                    tokens.push(HeaderToken::Other(line));
                }
            }
            Line::Comment(_) | Line::Directive(_) => tokens.push(HeaderToken::Other(line)),
            _ => {
                last_field = None;
                tokens.push(HeaderToken::Other(line));
            }
        }
    }

    fields.sort_by_key(|field| field.rank);
    let mut fields = fields.into_iter();
    let mut reordered = Vec::with_capacity(header_end);
    for token in tokens {
        match token {
            HeaderToken::FieldSlot => {
                reordered.extend(
                    fields
                        .next()
                        .expect("every header field has exactly one field slot")
                        .lines,
                );
            }
            HeaderToken::Other(line) => reordered.push(line),
        }
    }
    reordered.append(&mut tune.lines);
    tune.lines = reordered;
}

/// Preserves the unit length when an early key made a later meter body-scoped.
fn preserve_unit_length_across_early_key<S>(
    tune: &mut Tune<S, String>,
    state_at_music: UnitLengthState,
) where
    S: Clone,
{
    let header_end = tune
        .lines
        .iter()
        .position(|line| matches!(line.value, Line::Music(_)))
        .unwrap_or(tune.lines.len());
    let key_index = tune.lines[..header_end].iter().position(|line| {
        matches!(
            line.value,
            Line::Field(Field {
                kind: FieldKind::Key,
                ..
            })
        )
    });
    let Some(key_index) = key_index else {
        return;
    };
    let meter_crosses_key = tune.lines[key_index + 1..header_end].iter().any(|line| {
        matches!(
            line.value,
            Line::Field(Field {
                kind: FieldKind::Meter,
                ..
            })
        )
    });
    if !meter_crosses_key || state_at_music.explicit {
        return;
    }

    let span = tune.lines[key_index].span.clone();
    tune.lines.insert(
        header_end,
        abc_parser::Spanned {
            value: Line::Field(Field {
                key: 'L',
                kind: FieldKind::UnitLength,
                value: FieldValue::UnitLength(state_at_music.value),
            }),
            span,
        },
    );
}

/// Returns the stable, recommended sort rank for one tune-header field.
const fn header_field_rank(key: char) -> u8 {
    match key {
        'X' => 0,
        'T' => 1,
        'C' => 2,
        'A' | 'O' => 3,
        'R' => 4,
        'B' => 5,
        'D' => 6,
        'F' => 7,
        'G' => 8,
        'H' => 9,
        'N' => 10,
        'S' => 11,
        'Z' => 12,
        'I' => 14,
        'm' => 15,
        'U' => 16,
        'P' => 17,
        'V' => 18,
        'M' => 19,
        'L' => 20,
        'Q' => 21,
        'W' => 22,
        'K' => u8::MAX,
        _ => 13,
    }
}

/// Applies fixes to one physical line and returns whether to retain it.
fn fix_line<S>(line: &mut Line<S, String>, state: &mut UnitLengthState) -> Result<bool, String> {
    match line {
        Line::Field(field) => fix_field(field, state),
        Line::DeprecatedHistoryContinuation(_) => Ok(false),
        Line::Music(elements) => {
            state.body_started = true;
            let mut fixed = Vec::with_capacity(elements.len());
            for mut element in std::mem::take(elements) {
                if fix_music_element(&mut element.value, state)? {
                    fixed.push(element);
                }
            }
            *elements = fixed;
            Ok(!elements.is_empty())
        }
        _ => Ok(true),
    }
}

/// Applies fixes to one music element and returns whether to retain it.
fn fix_music_element(
    element: &mut MusicElement<String>,
    state: &mut UnitLengthState,
) -> Result<bool, String> {
    match element {
        MusicElement::InlineField(field) => fix_field(field, state),
        MusicElement::Decoration(Decoration {
            legacy_delimiter, ..
        }) => {
            *legacy_delimiter = false;
            Ok(true)
        }
        _ => Ok(true),
    }
}

/// Applies fixes to one field and returns whether to retain it.
fn fix_field(field: &mut Field<String>, state: &mut UnitLengthState) -> Result<bool, String> {
    match field.key {
        'A' => {
            field.key = 'O';
            field.kind = FieldKind::Origin;
        }
        'E' | 'H' => return Ok(false),
        _ => {}
    }

    match &mut field.value {
        FieldValue::UnitLength(value) => {
            state.value = *value;
            state.explicit = true;
        }
        FieldValue::Meter(meter) if !state.body_started && !state.explicit => {
            state.value = meter.default_unit_length();
        }
        FieldValue::Tempo(tempo) => fix_tempo(tempo, state.value)?,
        _ => {}
    }
    if field.key == 'K' {
        state.body_started = true;
    }
    Ok(true)
}

/// Rewrites a deprecated tempo using the active unit note length.
fn fix_tempo(tempo: &mut Tempo<String>, unit_length: Fraction) -> Result<(), String> {
    let replacement = match tempo {
        Tempo::Deprecated(raw) => Some(Tempo::MetronomeMark {
            prelude: None,
            beats: vec![unit_length],
            bpm: deprecated_tempo_bpm(raw)?,
            postlude: None,
        }),
        _ => None,
    };
    if let Some(replacement) = replacement {
        *tempo = replacement;
    }
    Ok(())
}

/// Extracts the uninterpreted BPM digits from a recognized deprecated tempo.
fn deprecated_tempo_bpm(raw: &str) -> Result<u32, String> {
    let raw = raw.trim();
    let digits = if let Some(after_c) = raw.strip_prefix('C') {
        after_c
            .trim_start()
            .strip_prefix('=')
            .map(str::trim)
            .ok_or_else(|| format!("could not resolve deprecated tempo {raw:?}"))?
    } else {
        raw
    };
    digits
        .parse()
        .map_err(|error| format!("could not resolve deprecated tempo {raw:?}: {error}"))
}

#[cfg(test)]
mod tests {
    use std::thread;

    use abc_parser::ErrorKind;

    use super::FreeTextMode;
    use super::LintOptions;
    use super::LintReport;
    use super::deprecated_tempo_bpm;
    use super::lint_source;

    const fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn public_types_are_send_and_sync() {
        assert_send_sync::<FreeTextMode>();
        assert_send_sync::<LintOptions>();
        assert_send_sync::<LintReport>();
    }

    #[test]
    fn deprecated_tempo_digits_are_checked_only_while_fixing() {
        assert_eq!(deprecated_tempo_bpm("120").unwrap(), 120);
        assert_eq!(deprecated_tempo_bpm("C = 120").unwrap(), 120);
        assert!(deprecated_tempo_bpm("999999999999999999999").is_err());
    }

    #[test]
    fn max_warnings_enables_free_text_warnings() {
        let source = "Some free text\n\nX:1\nT:Test\nK:C\nCDEF |\n";
        let default_report = lint_source(source, LintOptions::new()).unwrap();
        assert!(
            !default_report
                .warnings
                .iter()
                .any(|warning| warning.kind == ErrorKind::FreeTextOutsideTune)
        );
        let max_report = lint_source(source, LintOptions::max_warnings()).unwrap();
        assert!(
            max_report
                .warnings
                .iter()
                .any(|warning| warning.kind == ErrorKind::FreeTextOutsideTune)
        );
    }

    #[test]
    fn lint_source_is_deterministic_across_concurrent_threads() {
        let source = concat!(
            "Free text\n\n",
            "X:1\nM:4/4\nT:First\nL:1/8\nK:C\n+trill+CDEF | CDE |\n\n",
            "X:2\nT:Second\nM:nope\nK:C\nCDEF |\n",
        );
        let baseline = lint_source(source, LintOptions::max_warnings()).unwrap();
        let reports = thread::scope(|scope| {
            let mut handles = Vec::with_capacity(4);
            for _ in 0..4 {
                handles.push(
                    scope.spawn(|| lint_source(source, LintOptions::max_warnings()).unwrap()),
                );
            }
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        for report in reports {
            assert_eq!(report.output.is_some(), baseline.output.is_some());
            assert_eq!(report.errors, baseline.errors);
            assert_eq!(report.warnings, baseline.warnings);
        }
    }
}
