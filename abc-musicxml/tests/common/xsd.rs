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

//! Offline `MusicXML` 4.0 XSD schema validator backed by `oxixml-schema`.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use oxixml_schema::ResolvedSchema;
use oxixml_schema::Schema;
use oxixml_schema::SchemaError;
use oxixml_schema::SchemaResolver;
use oxixml_schema::SchemaSet;

const SCHEMA_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../testdata/schemas/musicxml-4"
);

/// Local offline resolver mapping `MusicXML` W3C `schemaLocation` URLs to vendored `.xsd` files.
#[derive(Debug)]
struct MusicXmlSchemaResolver {
    schema_dir: PathBuf,
}

impl SchemaResolver for MusicXmlSchemaResolver {
    fn resolve(
        &mut self,
        location: &str,
        _base: Option<&str>,
    ) -> Result<Option<ResolvedSchema>, SchemaError> {
        let file_name = location.rsplit('/').next().unwrap_or(location);
        let path = self.schema_dir.join(file_name);
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path).map_err(|error| {
            SchemaError::new(
                "io-error",
                format!("could not read vendored schema {}: {error}", path.display()),
            )
        })?;
        Ok(Some(ResolvedSchema {
            uri: path.display().to_string(),
            text,
        }))
    }
}

fn compile_schema(file_name: &str) -> Schema {
    let schema_dir = Path::new(SCHEMA_DIR);
    let path = schema_dir.join(file_name);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("could not read schema {}: {error}", path.display()));
    let mut set = SchemaSet::new().with_resolver(Box::new(MusicXmlSchemaResolver {
        schema_dir: schema_dir.to_path_buf(),
    }));
    let uri = path.display().to_string();
    set.add_document(Some(&uri), &text)
        .unwrap_or_else(|error| panic!("failed to parse schema {file_name}: {error}"));
    set.compile()
        .unwrap_or_else(|error| panic!("failed to compile schema {file_name}: {error}"))
}

thread_local! {
    static MUSICXML_SCHEMA: Schema = compile_schema("musicxml.xsd");
    static OPUS_SCHEMA: Schema = compile_schema("opus.xsd");
    static CONTAINER_SCHEMA: Schema = compile_schema("container.xsd");
}

/// Strips a `<!DOCTYPE ...>` declaration before XSD validation.
///
/// `MusicXML` 4.0 documents emitted with `with_doctype(true)` carry an external
/// DTD declaration (`<!DOCTYPE score-partwise PUBLIC ...>`). Strip that
/// declaration before feeding the document to the offline XML/XSD parser.
#[allow(dead_code)]
pub fn strip_doctype(xml: &str) -> Cow<'_, str> {
    let Some(start) = xml.find("<!DOCTYPE") else {
        return Cow::Borrowed(xml);
    };
    let rest = &xml[start..];
    let Some(end_offset) = rest.find('>') else {
        return Cow::Borrowed(xml);
    };
    let mut out = String::with_capacity(xml.len());
    out.push_str(&xml[..start]);
    out.push_str(&rest[end_offset + 1..]);
    Cow::Owned(out)
}

/// Validates `xml` against `schema`, returning detailed violations on failure.
fn check_against_schema(schema: &Schema, schema_name: &str, xml: &str) -> Result<(), String> {
    let stripped = strip_doctype(xml);
    roxmltree::Document::parse(&stripped)
        .map_err(|error| format!("XML well-formedness error ({schema_name}): {error}"))?;
    let outcome = schema.validate_str(&stripped);
    if outcome.valid {
        return Ok(());
    }
    let mut message = format!(
        "XSD validation against {schema_name} failed ({} error(s)):",
        outcome.errors.len()
    );
    for error in outcome.errors.iter().take(10) {
        let _ = write!(message, "\n  - [{code}] {error}", code = error.code());
    }
    Err(message)
}

/// Checks that `xml` is well-formed and conforms to `MusicXML` 4.0 `musicxml.xsd`.
#[allow(dead_code)]
pub fn check_musicxml(xml: &str) -> Result<(), String> {
    MUSICXML_SCHEMA.with(|schema| check_against_schema(schema, "musicxml.xsd", xml))
}

/// Checks that `xml` is well-formed and conforms to `MusicXML` 4.0 `opus.xsd`.
#[allow(dead_code)]
pub fn check_opus(xml: &str) -> Result<(), String> {
    OPUS_SCHEMA.with(|schema| check_against_schema(schema, "opus.xsd", xml))
}

/// Checks that `xml` is well-formed and conforms to `MusicXML` 4.0 `container.xsd`.
#[allow(dead_code)]
pub fn check_container(xml: &str) -> Result<(), String> {
    CONTAINER_SCHEMA.with(|schema| check_against_schema(schema, "container.xsd", xml))
}

/// Asserts that `xml` is well-formed and conforms to `MusicXML` 4.0 `musicxml.xsd`.
#[allow(dead_code)]
pub fn assert_valid_musicxml(xml: &str) {
    if let Err(error) = check_musicxml(xml) {
        panic!("{error}");
    }
}

/// Asserts that `xml` is well-formed and conforms to `MusicXML` 4.0 `opus.xsd`.
#[allow(dead_code)]
pub fn assert_valid_opus(xml: &str) {
    if let Err(error) = check_opus(xml) {
        panic!("{error}");
    }
}

/// Asserts that `xml` is well-formed and conforms to `MusicXML` 4.0 `container.xsd`.
#[allow(dead_code)]
pub fn assert_valid_container(xml: &str) {
    if let Err(error) = check_container(xml) {
        panic!("{error}");
    }
}
