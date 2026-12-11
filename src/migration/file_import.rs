use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use calamine::{Data, DataType, Reader, Xlsx};
use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, NamespaceResolver, ResolveResult};
use serde::Serialize;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;
use zip::ZipArchive;

use crate::accounting::{parse_import_date, parse_import_decimal};
use crate::migration::dependency_input_sha256;

pub const QBO_FILE_PARSER_VERSION: &str = "books.qbo-file-parser.v1";
pub const QBO_FILE_NORMALIZER_VERSION: &str = "books.qbo-file-normalizer.v1";
pub const MAX_QBO_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_ARCHIVE_MEMBERS: usize = 64;
pub const MAX_MEMBER_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_EXPANDED_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_EXPANSION_RATIO: u64 = 100;
pub const MAX_WORKBOOK_SHEETS: usize = 32;
pub const MAX_TABLE_ROWS: usize = 10_000;
pub const MAX_TABLE_COLUMNS: usize = 64;
pub const MAX_CELL_BYTES: usize = 4096;
pub const MAX_MEMBER_NAME_BYTES: usize = 256;
pub const MAX_SNAPSHOT_OBJECTS: usize = 50_000;

const NON_GOAL_TYPES: &[&str] = &[
    "invoice",
    "bill",
    "payment",
    "item",
    "attachment",
    "payroll",
    "recurring_transaction",
    "estimate",
    "purchase_order",
];

#[derive(Debug, Clone, Serialize)]
pub struct ParsedSnapshot {
    pub artifact_kind: String,
    pub canonical_snapshot_sha256: String,
    pub member_count: usize,
    pub object_count: usize,
    pub quarantined_count: usize,
    pub skipped_non_goal_count: usize,
    pub members: Vec<ParsedMember>,
    pub objects: Vec<ParsedObject>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedMember {
    pub member_name: String,
    pub sheet_name: Option<String>,
    pub byte_size: u64,
    pub content_sha256: String,
    pub row_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedObject {
    pub object_type: String,
    pub identity_key: String,
    pub payload_sha256: String,
    pub dedupe_sha256: String,
    pub canonical_payload_json: Value,
    pub parse_status: String,
    pub normalization_status: String,
    pub disposition: String,
    pub disposition_reason: Option<String>,
}

#[derive(Debug, Clone)]
struct MemberInput {
    name: String,
    bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
struct TableInput {
    context: String,
    member_name: String,
    sheet_name: Option<String>,
    rows: Vec<Vec<String>>,
    object_budget: usize,
}

#[derive(Debug)]
struct TableOutcome {
    objects: Vec<ParsedObject>,
    row_count: usize,
    snapshot_cap_exceeded: bool,
}

struct WorksheetLexicalCells {
    numeric_cells: HashMap<(u32, u32), String>,
}

fn snapshot_cap_outcome(row_count: usize) -> TableOutcome {
    TableOutcome {
        objects: Vec::new(),
        row_count,
        snapshot_cap_exceeded: true,
    }
}

pub fn parse_qbo_export(filename: &str, content_type: Option<&str>, bytes: &[u8]) -> Result<ParsedSnapshot, String> {
    if bytes.is_empty() {
        return Err("migration import payload is empty".to_string());
    }
    if bytes.len() > MAX_QBO_UPLOAD_BYTES {
        return Err(format!(
            "migration import payload exceeds {} bytes",
            MAX_QBO_UPLOAD_BYTES
        ));
    }

    let lower_name = filename.to_ascii_lowercase();
    let lower_type = content_type.unwrap_or_default().to_ascii_lowercase();
    let zip_magic = bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06");
    let xlsx = lower_name.ends_with(".xlsx") || lower_type.contains("spreadsheetml.sheet");
    let zip_archive = zip_magic && !xlsx;

    let (artifact_kind, members) = if xlsx {
        let member = MemberInput {
            name: filename.to_string(),
            bytes: bytes.to_vec(),
        };
        ("xlsx".to_string(), vec![member])
    } else if zip_archive || lower_name.ends_with(".zip") {
        (
            "zip_archive".to_string(),
            match read_archive_members(bytes) {
                Ok(members) => members,
                Err(reason) => {
                    return Ok(quarantined_snapshot(
                        "zip_archive",
                        bytes,
                        "malformed_zip_archive",
                        &reason,
                    ));
                }
            },
        )
    } else if lower_name.ends_with(".csv") || lower_type.starts_with("text/") || lower_type.contains("csv") {
        (
            "csv".to_string(),
            vec![MemberInput {
                name: filename.to_string(),
                bytes: bytes.to_vec(),
            }],
        )
    } else {
        return Err("unsupported migration import file type; use ZIP, CSV, or XLSX".to_string());
    };

    let mut objects = Vec::new();
    let mut member_summaries = Vec::new();
    for member in members {
        let member_hash = sha256_hex(&member.bytes);
        let object_budget = MAX_SNAPSHOT_OBJECTS.saturating_sub(objects.len());
        if member.name.to_ascii_lowercase().ends_with(".xlsx") || artifact_kind == "xlsx" {
            let outcome = parse_workbook_member(&member, object_budget);
            if outcome.2 {
                return Ok(quarantined_snapshot(
                    &artifact_kind,
                    bytes,
                    "snapshot_object_cap_exceeded",
                    &format!("snapshot exceeds {MAX_SNAPSHOT_OBJECTS} inventory objects"),
                ));
            }
            member_summaries.extend(outcome.1);
            objects.extend(outcome.0);
        } else {
            let outcome = parse_csv_member(&member, object_budget);
            if outcome.snapshot_cap_exceeded {
                return Ok(quarantined_snapshot(
                    &artifact_kind,
                    bytes,
                    "snapshot_object_cap_exceeded",
                    &format!("snapshot exceeds {MAX_SNAPSHOT_OBJECTS} inventory objects"),
                ));
            }
            member_summaries.push(ParsedMember {
                member_name: member.name.clone(),
                sheet_name: None,
                byte_size: member.bytes.len() as u64,
                content_sha256: member_hash,
                row_count: outcome.row_count,
            });
            objects.extend(outcome.objects);
        }
        if objects.len() > MAX_SNAPSHOT_OBJECTS {
            return Ok(quarantined_snapshot(
                &artifact_kind,
                bytes,
                "snapshot_object_cap_exceeded",
                &format!("snapshot exceeds {MAX_SNAPSHOT_OBJECTS} inventory objects"),
            ));
        }
    }

    deduplicate_and_finalize(&mut objects, bytes, artifact_kind.clone());
    let quarantined_count = objects
        .iter()
        .filter(|object| object.disposition == "quarantined")
        .count();
    let skipped_non_goal_count = objects
        .iter()
        .filter(|object| object.disposition == "skipped_non_goal")
        .count();
    let manifest = json!({
        "artifact_kind": artifact_kind,
        "members": member_summaries.iter().map(|member| json!({
            "member_name": member.member_name,
            "sheet_name": member.sheet_name,
            "byte_size": member.byte_size,
            "content_sha256": member.content_sha256,
            "row_count": member.row_count,
        })).collect::<Vec<_>>(),
        "objects": objects.iter().map(|object| json!({
            "identity_key": object.identity_key,
            "payload_sha256": object.payload_sha256,
            "object_type": object.object_type,
        })).collect::<Vec<_>>(),
        "parser_version": QBO_FILE_PARSER_VERSION,
    });

    Ok(ParsedSnapshot {
        artifact_kind,
        canonical_snapshot_sha256: dependency_input_sha256(&manifest),
        member_count: member_summaries.len(),
        object_count: objects.len(),
        quarantined_count,
        skipped_non_goal_count,
        members: member_summaries,
        objects,
    })
}

fn quarantined_snapshot(artifact_kind: &str, bytes: &[u8], reason: &str, detail: &str) -> ParsedSnapshot {
    let object = quarantined_member_object("source-file", None, reason, detail);
    let mut objects = vec![object];
    deduplicate_and_finalize(&mut objects, bytes, artifact_kind.to_string());
    let manifest = json!({
        "artifact_kind": artifact_kind,
        "members": [],
        "objects": objects.iter().map(|object| json!({
            "identity_key": object.identity_key,
            "payload_sha256": object.payload_sha256,
            "object_type": object.object_type,
        })).collect::<Vec<_>>(),
        "parser_version": QBO_FILE_PARSER_VERSION,
    });
    ParsedSnapshot {
        artifact_kind: artifact_kind.to_string(),
        canonical_snapshot_sha256: dependency_input_sha256(&manifest),
        member_count: 0,
        object_count: 1,
        quarantined_count: 1,
        skipped_non_goal_count: 0,
        members: vec![],
        objects,
    }
}

fn read_archive_members(bytes: &[u8]) -> Result<Vec<MemberInput>, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|error| format!("invalid ZIP archive: {error}"))?;
    if archive.len() > MAX_ARCHIVE_MEMBERS {
        return Ok(vec![archive_level_quarantine_member(
            "archive_member_count_exceeded",
            &format!(
                "ZIP archive has {} members; maximum is {MAX_ARCHIVE_MEMBERS}",
                archive.len()
            ),
        )]);
    }

    let mut members = Vec::new();
    let mut total_uncompressed = 0_u64;
    let mut total_compressed = 0_u64;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|error| format!("invalid ZIP member {index}: {error}"))?;
        if file.is_dir() {
            continue;
        }
        if file.encrypted() {
            return Ok(vec![archive_level_quarantine_member(
                "archive_encrypted_member",
                "encrypted ZIP members are not supported migration evidence",
            )]);
        }
        let name = file
            .name()
            .map_err(|error| format!("invalid ZIP member name: {error}"))?
            .into_owned();
        if name.len() > MAX_MEMBER_NAME_BYTES || name.chars().any(char::is_control) {
            return Ok(vec![archive_level_quarantine_member(
                "archive_member_name_invalid",
                &format!(
                    "ZIP member names must be at most {MAX_MEMBER_NAME_BYTES} bytes and contain no control characters"
                ),
            )]);
        }
        let declared_size = file.size();
        total_compressed = total_compressed.saturating_add(file.compressed_size());
        if declared_size > MAX_MEMBER_BYTES {
            return Ok(vec![archive_level_quarantine_member(
                "archive_member_size_exceeded",
                &format!("ZIP member {name} declares {declared_size} bytes; maximum is {MAX_MEMBER_BYTES}"),
            )]);
        }

        let mut data = Vec::new();
        let read_result = file.by_ref().take(MAX_MEMBER_BYTES + 1).read_to_end(&mut data);
        if read_result.is_err() || data.len() as u64 > MAX_MEMBER_BYTES {
            return Ok(vec![archive_level_quarantine_member(
                "archive_member_size_exceeded",
                &format!("ZIP member {name} exceeds the bounded member size"),
            )]);
        }
        total_uncompressed = total_uncompressed.saturating_add(data.len() as u64);
        if total_uncompressed > MAX_EXPANDED_BYTES {
            return Ok(vec![archive_level_quarantine_member(
                "archive_expanded_size_exceeded",
                &format!("ZIP expanded payload exceeds {MAX_EXPANDED_BYTES} bytes"),
            )]);
        }
        let ratio_cap = total_compressed.saturating_mul(MAX_EXPANSION_RATIO);
        if total_uncompressed > ratio_cap {
            return Ok(vec![archive_level_quarantine_member(
                "archive_expansion_ratio_exceeded",
                &format!("ZIP expansion ratio exceeds {MAX_EXPANSION_RATIO}:1"),
            )]);
        }
        members.push(MemberInput { name, bytes: data });
    }

    let supported = members
        .iter()
        .filter(|member| {
            let lower = member.name.to_ascii_lowercase();
            lower.ends_with(".csv") || lower.ends_with(".xlsx") || member.name == "__archive_quarantine__.txt"
        })
        .count();
    if supported != members.len() {
        return Ok(vec![archive_level_quarantine_member(
            "archive_contains_unsupported_member",
            "ZIP migration archives may contain only CSV or XLSX source files",
        )]);
    }
    Ok(members)
}

fn archive_level_quarantine_member(reason: &str, detail: &str) -> MemberInput {
    MemberInput {
        name: "__archive_quarantine__.txt".to_string(),
        bytes: format!("{reason}: {detail}").into_bytes(),
    }
}

fn parse_csv_member(member: &MemberInput, object_budget: usize) -> TableOutcome {
    if member.name == "__archive_quarantine__.txt" {
        let detail = String::from_utf8_lossy(&member.bytes).to_string();
        let (reason, detail) = detail.split_once(':').unwrap_or(("archive_cap_violation", &detail));
        return TableOutcome {
            objects: vec![quarantined_member_object(
                &member.name,
                None,
                reason,
                detail.trim_start(),
            )],
            row_count: 0,
            snapshot_cap_exceeded: false,
        };
    }
    let text = match std::str::from_utf8(&member.bytes) {
        Ok(text) => text.strip_prefix('\u{feff}').unwrap_or(text),
        Err(_) => {
            return TableOutcome {
                objects: vec![quarantined_member_object(
                    &member.name,
                    None,
                    "encoding_ambiguity",
                    "CSV source is not valid UTF-8",
                )],
                row_count: 0,
                snapshot_cap_exceeded: false,
            };
        }
    };
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(false)
        .from_reader(text.as_bytes());
    let mut rows = Vec::new();
    for record in reader.records() {
        match record {
            Ok(record) => rows.push(record.iter().map(str::to_string).collect()),
            Err(error) => {
                return TableOutcome {
                    objects: vec![quarantined_member_object(
                        &member.name,
                        None,
                        "malformed_csv",
                        &format!("CSV syntax error: {error}"),
                    )],
                    row_count: rows.len(),
                    snapshot_cap_exceeded: false,
                };
            }
        }
        if rows.len() > MAX_TABLE_ROWS + 20 {
            return TableOutcome {
                objects: vec![quarantined_member_object(
                    &member.name,
                    None,
                    "row_cap_exceeded",
                    &format!("CSV source exceeds {MAX_TABLE_ROWS} data rows"),
                )],
                row_count: rows.len(),
                snapshot_cap_exceeded: false,
            };
        }
    }
    process_table(TableInput {
        context: member.name.clone(),
        member_name: member.name.clone(),
        sheet_name: None,
        rows,
        object_budget,
    })
}

fn lexical_error_reason_code(reason: &str) -> &'static str {
    if reason.contains("column coordinate space") {
        "column_cap_exceeded"
    } else if reason.contains("row coordinate space") {
        "row_cap_exceeded"
    } else {
        "workbook_cell_lexemes_invalid"
    }
}

fn parse_workbook_member(member: &MemberInput, object_budget: usize) -> (Vec<ParsedObject>, Vec<ParsedMember>, bool) {
    if let Err(reason) = validate_workbook_archive_bounds(&member.bytes) {
        return (
            vec![quarantined_member_object(
                &member.name,
                None,
                "workbook_cap_violation",
                &reason,
            )],
            vec![ParsedMember {
                member_name: member.name.clone(),
                sheet_name: None,
                byte_size: member.bytes.len() as u64,
                content_sha256: sha256_hex(&member.bytes),
                row_count: 0,
            }],
            false,
        );
    }

    let sheet_paths = match workbook_sheet_paths(&member.bytes) {
        Ok(paths) => paths,
        Err(reason) => {
            let reason_code = lexical_error_reason_code(&reason);
            return (
                vec![quarantined_member_object(
                    &member.name,
                    None,
                    reason_code,
                    &format!("XLSX exact cell lexical extraction failed: {reason}"),
                )],
                vec![],
                false,
            );
        }
    };

    let cursor = Cursor::new(member.bytes.clone());
    let mut workbook = match Xlsx::new(cursor) {
        Ok(workbook) => workbook,
        Err(error) => {
            return (
                vec![quarantined_member_object(
                    &member.name,
                    None,
                    "malformed_xlsx",
                    &format!("XLSX parse error: {error}"),
                )],
                vec![],
                false,
            );
        }
    };
    if workbook
        .sheet_names()
        .iter()
        .any(|name| name.len() > MAX_MEMBER_NAME_BYTES || name.chars().any(char::is_control))
    {
        return (
            vec![quarantined_member_object(
                &member.name,
                None,
                "workbook_sheet_name_invalid",
                &format!(
                    "XLSX sheet names must be at most {MAX_MEMBER_NAME_BYTES} bytes and contain no control characters"
                ),
            )],
            vec![],
            false,
        );
    }
    if workbook.sheet_names().len() > MAX_WORKBOOK_SHEETS {
        return (
            vec![quarantined_member_object(
                &member.name,
                None,
                "workbook_sheet_cap_exceeded",
                &format!(
                    "XLSX workbook has {} sheets; maximum is {MAX_WORKBOOK_SHEETS}",
                    workbook.sheet_names().len()
                ),
            )],
            vec![],
            false,
        );
    }
    let sheet_names = workbook.sheet_names().to_owned();
    if sheet_names != sheet_paths.names {
        return (
            vec![quarantined_member_object(
                &member.name,
                None,
                "workbook_cell_lexemes_invalid",
                "XLSX exact cell lexical extraction failed: workbook metadata inventory does not match the parsed workbook sheets",
            )],
            vec![],
            false,
        );
    }
    let mut objects = Vec::new();
    let mut summaries = Vec::new();
    for sheet_name in sheet_names {
        if objects.len() >= object_budget {
            return (Vec::new(), Vec::new(), true);
        }
        let numeric_lexemes = match sheet_paths.paths.get(&sheet_name) {
            Some(path) => match worksheet_numeric_lexemes(&member.bytes, &sheet_name, path) {
                Ok(lexemes) => lexemes,
                Err(reason) => {
                    return (
                        vec![quarantined_member_object(
                            &member.name,
                            Some(&sheet_name),
                            lexical_error_reason_code(&reason),
                            &format!("XLSX exact cell lexical extraction failed: {reason}"),
                        )],
                        vec![],
                        false,
                    );
                }
            },
            None => {
                return (
                    vec![quarantined_member_object(
                        &member.name,
                        Some(&sheet_name),
                        "workbook_cell_lexemes_invalid",
                        "XLSX exact cell lexical extraction failed: worksheet has no relationship target",
                    )],
                    vec![],
                    false,
                );
            }
        };
        let range = match workbook.worksheet_range(&sheet_name) {
            Ok(range) => range,
            Err(error) => {
                return (
                    vec![quarantined_member_object(
                        &member.name,
                        Some(&sheet_name),
                        "malformed_xlsx",
                        &format!("XLSX worksheet parse error: {error}"),
                    )],
                    vec![],
                    false,
                );
            }
        };
        let formula_range = match workbook.worksheet_formula(&sheet_name) {
            Ok(range) => range,
            Err(error) => {
                return (
                    vec![quarantined_member_object(
                        &member.name,
                        Some(&sheet_name),
                        "malformed_xlsx",
                        &format!("XLSX formula metadata parse error: {error}"),
                    )],
                    vec![],
                    false,
                );
            }
        };
        let rows = match worksheet_rows_with_formula_text(&range, Some(&formula_range), Some(&numeric_lexemes)) {
            Ok(rows) => rows,
            Err(reason) => {
                return (
                    vec![quarantined_member_object(
                        &member.name,
                        Some(&sheet_name),
                        "numeric_lexeme_unavailable",
                        &format!("XLSX exact numeric lexical extraction failed: {reason}"),
                    )],
                    vec![],
                    false,
                );
            }
        };
        let outcome = process_table(TableInput {
            context: format!("{}::{}", member.name, sheet_name),
            member_name: member.name.clone(),
            sheet_name: Some(sheet_name.clone()),
            rows,
            object_budget: object_budget.saturating_sub(objects.len()),
        });
        if outcome.snapshot_cap_exceeded {
            return (Vec::new(), Vec::new(), true);
        }
        summaries.push(ParsedMember {
            member_name: member.name.clone(),
            sheet_name: Some(sheet_name),
            byte_size: member.bytes.len() as u64,
            content_sha256: sha256_hex(&member.bytes),
            row_count: outcome.row_count,
        });
        objects.extend(outcome.objects);
    }
    (objects, summaries, false)
}

fn read_xlsx_part(bytes: &[u8], path: &str) -> Result<Option<Vec<u8>>, String> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|error| format!("invalid workbook ZIP container: {error}"))?;
    let mut file = match archive.by_name(path) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(format!("invalid workbook member {path}: {error}")),
    };
    if file.encrypted() {
        return Err(format!("workbook member {path} is encrypted"));
    }
    if file.size() > MAX_MEMBER_BYTES {
        return Err(format!("workbook member {path} exceeds the member cap"));
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(MAX_MEMBER_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|error| format!("cannot read workbook member {path}: {error}"))?;
    if data.len() as u64 > MAX_MEMBER_BYTES {
        return Err(format!("workbook member {path} exceeds the member cap"));
    }
    Ok(Some(data))
}

fn xml_local_name(name: &str) -> &str {
    match name.rfind(':') {
        Some(index) => &name[index + 1..],
        None => name,
    }
}

fn xml_attribute(start: &BytesStart<'_>, name: &str) -> Result<Option<String>, String> {
    let mut value = None;
    for attribute in start.attributes().with_checks(false) {
        let attribute = attribute.map_err(|error| format!("invalid workbook XML attribute: {error}"))?;
        if attribute.key.as_ref() == name {
            if value.is_some() {
                return Err(format!("workbook XML attribute {name} is duplicated"));
            }
            value = Some(
                attribute
                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map(|value| value.into_owned())
                    .map_err(|error| format!("invalid workbook XML attribute {name}: {error}"))?,
            );
        }
    }
    Ok(value)
}

fn xml_namespaced_attribute(
    resolver: &NamespaceResolver,
    start: &BytesStart<'_>,
    namespace: &str,
    local_name: &str,
) -> Result<Option<String>, String> {
    let mut value = None;
    for attribute in start.attributes().with_checks(false) {
        let attribute = attribute.map_err(|error| format!("invalid workbook XML attribute: {error}"))?;
        let (resolution, attribute_local_name) = resolver.resolve_attribute(attribute.key);
        if attribute_local_name.as_ref() != local_name {
            continue;
        }
        let correctly_namespaced = match resolution {
            ResolveResult::Bound(Namespace(resolved_namespace)) => resolved_namespace == namespace,
            ResolveResult::Unbound | ResolveResult::Unknown(_) => false,
        };
        if !correctly_namespaced {
            return Err(format!(
                "workbook XML attribute {local_name} uses an incorrect namespace"
            ));
        }
        if value.is_some() {
            return Err(format!("workbook XML attribute {local_name} is duplicated"));
        }
        value = Some(
            attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map(|value| value.into_owned())
                .map_err(|error| format!("invalid workbook XML attribute {local_name}: {error}"))?,
        );
    }
    Ok(value)
}

fn workbook_target_path(target: &str, base_dir: &str) -> Result<String, String> {
    let package_path = if let Some(absolute) = target.strip_prefix('/') {
        if absolute.starts_with('/') {
            return Err("workbook relationship target is not a canonical workbook package path".to_string());
        }
        absolute.to_string()
    } else {
        if !base_dir.is_empty() && target.starts_with(base_dir) {
            return Err(
                "workbook relationship target is ambiguously relative to the workbook package root".to_string(),
            );
        }
        format!("{base_dir}{target}")
    };
    let mut parts = Vec::new();
    for segment in package_path.split('/') {
        match segment {
            "" | "." | ".." => {
                return Err("workbook relationship target is not in canonical normalized form".to_string());
            }
            part if part.len() <= 128 && !part.chars().any(char::is_control) && !part.contains('\\') => {
                parts.push(part)
            }
            _ => return Err("workbook relationship target contains an invalid path segment".to_string()),
        }
    }
    let normalized = parts.join("/");
    if normalized != package_path {
        return Err("workbook relationship target escapes the workbook package root".to_string());
    }
    Ok(normalized)
}

const PACKAGE_RELATIONSHIPS_NAMESPACE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE_DOCUMENT_RELATIONSHIPS_NAMESPACE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const WORKSHEET_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const OFFICE_DOCUMENT_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const PACKAGE_CONTENT_TYPES_NAMESPACE: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const SPREADSHEET_WORKBOOK_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
const SPREADSHEET_WORKSHEET_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const PACKAGE_RELATIONSHIPS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-package.relationships+xml";
const SHARED_STRINGS_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
const STYLES_RELATIONSHIP_TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const THEME_RELATIONSHIP_TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme";
const SHARED_STRINGS_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml";
const STYLES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml";
const THEME_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
const MAX_CONTENT_TYPE_ITEMS: usize = 256;

#[derive(Debug)]
struct WorkbookSheetEntry {
    name: String,
    relationship_id: String,
}

#[derive(Debug)]
struct WorkbookRelationship {
    relationship_type: String,
    target: Option<String>,
}

#[derive(Debug)]
struct WorkbookPackageSheets {
    names: Vec<String>,
    paths: HashMap<String, String>,
}

#[derive(Debug)]
struct WorkbookPackageIdentity {
    workbook_path: String,
    relationships_path: String,
    base_dir: String,
}

#[derive(Debug)]
struct WorkbookContentTypes {
    defaults: HashMap<String, String>,
    overrides: HashMap<String, String>,
}

#[derive(Clone, Copy)]
enum ContentTypesScanElement {
    Types,
    Item,
    Other,
}

#[derive(Clone, Copy)]
enum WorkbookScanElement {
    Workbook,
    Sheets,
    Sheet,
    Other,
}

#[derive(Clone, Copy)]
enum RelationshipScanElement {
    Relationships,
    Relationship,
    Other,
}

fn is_package_relationships(resolution: &ResolveResult<'_>) -> bool {
    match resolution {
        ResolveResult::Bound(Namespace(namespace)) => *namespace == PACKAGE_RELATIONSHIPS_NAMESPACE,
        ResolveResult::Unbound | ResolveResult::Unknown(_) => false,
    }
}

fn classify_workbook_element(
    resolution: &ResolveResult<'_>,
    local_name: &str,
    stack: &[WorkbookScanElement],
    root_seen: bool,
    sheets_seen: bool,
) -> Result<WorkbookScanElement, String> {
    if stack.is_empty() {
        if root_seen {
            return Err("markup outside the workbook root element".to_string());
        }
        if local_name != "workbook" {
            return Err("workbook XML root is not a workbook element".to_string());
        }
        if !is_spreadsheetml_main(resolution) {
            return Err("workbook root uses an incorrect namespace".to_string());
        }
        return Ok(WorkbookScanElement::Workbook);
    }
    if local_name == "workbook" {
        return Err("nested workbook markup".to_string());
    }
    if local_name == "sheet" {
        if !matches!(stack.last(), Some(WorkbookScanElement::Sheets)) {
            return Err("workbook sheet markup outside the canonical sheets element".to_string());
        }
        if !is_spreadsheetml_main(resolution) {
            return Err("workbook sheet uses an incorrect namespace".to_string());
        }
        return Ok(WorkbookScanElement::Sheet);
    }
    if local_name == "sheets" {
        if sheets_seen || !matches!(stack.last(), Some(WorkbookScanElement::Workbook)) {
            return Err("workbook sheets markup outside the workbook root".to_string());
        }
        if !is_spreadsheetml_main(resolution) {
            return Err("workbook sheets uses an incorrect namespace".to_string());
        }
        return Ok(WorkbookScanElement::Sheets);
    }
    if matches!(stack.last(), Some(WorkbookScanElement::Sheets)) {
        return Err("unexpected markup inside workbook sheets".to_string());
    }
    if matches!(stack.last(), Some(WorkbookScanElement::Sheet)) {
        return Err("unexpected markup inside workbook sheet".to_string());
    }
    Ok(WorkbookScanElement::Other)
}

fn scan_workbook_sheet(
    resolver: &NamespaceResolver,
    start: &BytesStart<'_>,
    seen_names: &mut HashSet<String>,
    seen_sheet_ids: &mut HashSet<u32>,
    seen_relationship_ids: &mut HashSet<String>,
) -> Result<WorkbookSheetEntry, String> {
    let name = xml_attribute(start, "name")?.ok_or_else(|| "workbook sheet is missing its name".to_string())?;
    if name.is_empty() || name.len() > MAX_MEMBER_NAME_BYTES || name.chars().any(char::is_control) {
        return Err("workbook sheet name is empty, oversized, or contains control characters".to_string());
    }
    if !seen_names.insert(name.clone()) {
        return Err(format!("workbook sheet name {name} is duplicated"));
    }
    let sheet_id = xml_attribute(start, "sheetId")?
        .ok_or_else(|| "workbook sheet is missing its sheet id".to_string())?
        .parse::<u32>()
        .map_err(|_| "workbook sheet id is not an unsigned integer".to_string())?;
    if sheet_id == 0 {
        return Err("workbook sheet id must be positive".to_string());
    }
    if !seen_sheet_ids.insert(sheet_id) {
        return Err(format!("workbook sheet id {sheet_id} is duplicated"));
    }
    let relationship_id = xml_namespaced_attribute(resolver, start, OFFICE_DOCUMENT_RELATIONSHIPS_NAMESPACE, "id")?
        .ok_or_else(|| "workbook sheet is missing its relationship id".to_string())?;
    if relationship_id.is_empty() || relationship_id.chars().any(char::is_whitespace) {
        return Err("workbook sheet relationship id is empty or contains whitespace".to_string());
    }
    if !seen_relationship_ids.insert(relationship_id.clone()) {
        return Err(format!(
            "workbook sheet relationship id {relationship_id} is duplicated"
        ));
    }
    Ok(WorkbookSheetEntry { name, relationship_id })
}

fn workbook_sheet_entries(xml: &str) -> Result<Vec<WorkbookSheetEntry>, String> {
    let mut reader = NsReader::from_str(xml);
    let mut entries = Vec::new();
    let mut seen_names = HashSet::new();
    let mut seen_sheet_ids = HashSet::new();
    let mut seen_relationship_ids = HashSet::new();
    let mut stack = Vec::new();
    let mut root_seen = false;
    let mut sheets_seen = false;
    loop {
        let (resolution, event) = reader
            .read_resolved_event()
            .map_err(|error| format!("invalid workbook XML: {error}"))?;
        match event {
            Event::Start(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_workbook_element(&resolution, local_name, &stack, root_seen, sheets_seen)?;
                if local_name == "sheet" {
                    entries.push(scan_workbook_sheet(
                        reader.resolver(),
                        &start,
                        &mut seen_names,
                        &mut seen_sheet_ids,
                        &mut seen_relationship_ids,
                    )?);
                }
                root_seen |= matches!(element, WorkbookScanElement::Workbook);
                sheets_seen |= matches!(element, WorkbookScanElement::Sheets);
                stack.push(element);
            }
            Event::Empty(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_workbook_element(&resolution, local_name, &stack, root_seen, sheets_seen)?;
                if local_name == "sheet" {
                    entries.push(scan_workbook_sheet(
                        reader.resolver(),
                        &start,
                        &mut seen_names,
                        &mut seen_sheet_ids,
                        &mut seen_relationship_ids,
                    )?);
                }
                root_seen |= matches!(element, WorkbookScanElement::Workbook);
                sheets_seen |= matches!(element, WorkbookScanElement::Sheets);
            }
            Event::Text(text) => {
                if matches!(
                    stack.last(),
                    Some(WorkbookScanElement::Sheets | WorkbookScanElement::Sheet)
                ) && !text.as_ref().trim().is_empty()
                {
                    return Err("unexpected text in workbook sheets inventory".to_string());
                }
            }
            Event::End(_) => {
                if stack.pop().is_none() {
                    return Err("unscoped workbook closing markup".to_string());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("workbook XML has unclosed structural markup".to_string());
    }
    if !root_seen {
        return Err("workbook XML has no workbook root element".to_string());
    }
    if !sheets_seen {
        return Err("workbook XML has no canonical sheets element".to_string());
    }
    if entries.is_empty() {
        return Err("workbook sheets inventory is empty".to_string());
    }
    Ok(entries)
}

fn classify_relationship_element(
    resolution: &ResolveResult<'_>,
    local_name: &str,
    stack: &[RelationshipScanElement],
    root_seen: bool,
) -> Result<RelationshipScanElement, String> {
    if stack.is_empty() {
        if root_seen {
            return Err("markup outside the relationships root element".to_string());
        }
        if local_name != "Relationships" {
            return Err("relationships XML root is not a Relationships element".to_string());
        }
        if !is_package_relationships(resolution) {
            return Err("relationships root uses an incorrect namespace".to_string());
        }
        return Ok(RelationshipScanElement::Relationships);
    }
    if local_name == "Relationships" {
        return Err("nested relationships root markup".to_string());
    }
    if local_name == "Relationship" {
        if !matches!(stack.last(), Some(RelationshipScanElement::Relationships)) {
            return Err("relationship markup outside the canonical relationships root".to_string());
        }
        if !is_package_relationships(resolution) {
            return Err("relationship uses an incorrect namespace".to_string());
        }
        return Ok(RelationshipScanElement::Relationship);
    }
    if matches!(stack.last(), Some(RelationshipScanElement::Relationships)) {
        return Err("unexpected markup inside workbook relationships".to_string());
    }
    if matches!(stack.last(), Some(RelationshipScanElement::Relationship)) {
        return Err("unexpected markup inside a workbook relationship".to_string());
    }
    Ok(RelationshipScanElement::Other)
}

fn scan_workbook_relationship(
    start: &BytesStart<'_>,
    base_dir: &str,
    seen_ids: &mut HashSet<String>,
    seen_internal_targets: &mut HashSet<String>,
) -> Result<(String, WorkbookRelationship), String> {
    let id = xml_attribute(start, "Id")?.ok_or_else(|| "workbook relationship is missing its id".to_string())?;
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return Err("workbook relationship id is empty or contains whitespace".to_string());
    }
    if !seen_ids.insert(id.clone()) {
        return Err(format!("workbook relationship id {id} is duplicated"));
    }
    let relationship_type =
        xml_attribute(start, "Type")?.ok_or_else(|| "workbook relationship is missing its type".to_string())?;
    if relationship_type.is_empty() || relationship_type.chars().any(char::is_whitespace) {
        return Err("workbook relationship type is empty or contains whitespace".to_string());
    }
    let target =
        xml_attribute(start, "Target")?.ok_or_else(|| "workbook relationship is missing its target".to_string())?;
    if target.is_empty() || target.chars().any(char::is_control) {
        return Err("workbook relationship target is empty or contains control characters".to_string());
    }
    let target_mode = xml_attribute(start, "TargetMode")?;
    let external = match target_mode.as_deref() {
        None => false,
        Some("External") => true,
        Some(_) => return Err("workbook relationship target mode is invalid".to_string()),
    };
    let target = if external {
        None
    } else {
        let normalized = workbook_target_path(&target, base_dir)?;
        if !seen_internal_targets.insert(normalized.clone()) {
            return Err(format!("workbook relationship target {normalized} is duplicated"));
        }
        Some(normalized)
    };
    Ok((
        id,
        WorkbookRelationship {
            relationship_type,
            target,
        },
    ))
}

fn workbook_relationship_targets(xml: &str, base_dir: &str) -> Result<HashMap<String, WorkbookRelationship>, String> {
    let mut reader = NsReader::from_str(xml);
    let mut relationships = HashMap::new();
    let mut seen_ids = HashSet::new();
    let mut seen_internal_targets = HashSet::new();
    let mut stack = Vec::new();
    let mut root_seen = false;
    loop {
        let (resolution, event) = reader
            .read_resolved_event()
            .map_err(|error| format!("invalid workbook relationships XML: {error}"))?;
        match event {
            Event::Start(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_relationship_element(&resolution, local_name, &stack, root_seen)?;
                if local_name == "Relationship" {
                    let (id, relationship) =
                        scan_workbook_relationship(&start, base_dir, &mut seen_ids, &mut seen_internal_targets)?;
                    relationships.insert(id, relationship);
                }
                root_seen |= matches!(element, RelationshipScanElement::Relationships);
                stack.push(element);
            }
            Event::Empty(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_relationship_element(&resolution, local_name, &stack, root_seen)?;
                if local_name == "Relationship" {
                    let (id, relationship) =
                        scan_workbook_relationship(&start, base_dir, &mut seen_ids, &mut seen_internal_targets)?;
                    relationships.insert(id, relationship);
                }
                root_seen |= matches!(element, RelationshipScanElement::Relationships);
            }
            Event::Text(text) => {
                if matches!(
                    stack.last(),
                    Some(RelationshipScanElement::Relationships | RelationshipScanElement::Relationship)
                ) && !text.as_ref().trim().is_empty()
                {
                    return Err("unexpected text in workbook relationships".to_string());
                }
            }
            Event::End(_) => {
                if stack.pop().is_none() {
                    return Err("unscoped workbook relationships closing markup".to_string());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("workbook relationships XML has unclosed structural markup".to_string());
    }
    if !root_seen {
        return Err("workbook relationships XML has no relationships root element".to_string());
    }
    Ok(relationships)
}

fn is_package_content_types(resolution: &ResolveResult<'_>) -> bool {
    match resolution {
        ResolveResult::Bound(Namespace(namespace)) => *namespace == PACKAGE_CONTENT_TYPES_NAMESPACE,
        ResolveResult::Unbound | ResolveResult::Unknown(_) => false,
    }
}

fn classify_content_types_element(
    resolution: &ResolveResult<'_>,
    local_name: &str,
    stack: &[ContentTypesScanElement],
    root_seen: bool,
) -> Result<ContentTypesScanElement, String> {
    if stack.is_empty() {
        if root_seen {
            return Err("markup outside the content-types root element".to_string());
        }
        if local_name != "Types" {
            return Err("content-types XML root is not a Types element".to_string());
        }
        if !is_package_content_types(resolution) {
            return Err("content-types root uses an incorrect namespace".to_string());
        }
        return Ok(ContentTypesScanElement::Types);
    }
    if local_name == "Types" {
        return Err("nested content-types root markup".to_string());
    }
    if matches!(local_name, "Default" | "Override") {
        if !matches!(stack.last(), Some(ContentTypesScanElement::Types)) {
            return Err("content-type item outside the canonical Types root".to_string());
        }
        if !is_package_content_types(resolution) {
            return Err("content-type item uses an incorrect namespace".to_string());
        }
        return Ok(ContentTypesScanElement::Item);
    }
    if matches!(stack.last(), Some(ContentTypesScanElement::Types)) {
        return Err("unexpected markup inside workbook content types".to_string());
    }
    if matches!(stack.last(), Some(ContentTypesScanElement::Item)) {
        return Err("unexpected markup inside a workbook content-type item".to_string());
    }
    Ok(ContentTypesScanElement::Other)
}

fn validate_content_type_value(content_type: &str) -> Result<(), String> {
    if content_type.is_empty()
        || content_type.len() > 255
        || !content_type.is_ascii()
        || content_type
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || !content_type.contains('/')
    {
        return Err("workbook content type is not a canonical MIME type".to_string());
    }
    Ok(())
}

fn scan_content_type_item(
    start: &BytesStart<'_>,
    local_name: &str,
    defaults: &mut HashMap<String, String>,
    overrides: &mut HashMap<String, String>,
) -> Result<(), String> {
    let content_type = xml_attribute(start, "ContentType")?
        .ok_or_else(|| "workbook content-type item is missing its content type".to_string())?;
    validate_content_type_value(&content_type)?;
    match local_name {
        "Default" => {
            let extension = xml_attribute(start, "Extension")?
                .ok_or_else(|| "workbook default content type is missing its extension".to_string())?;
            if extension.is_empty()
                || extension.len() > 64
                || !extension
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            {
                return Err("workbook default content-type extension is not canonical lowercase ASCII".to_string());
            }
            if defaults.insert(extension.clone(), content_type).is_some() {
                return Err(format!(
                    "workbook default content type for extension {extension} is duplicated"
                ));
            }
        }
        "Override" => {
            let part_name = xml_attribute(start, "PartName")?
                .ok_or_else(|| "workbook content-type override is missing its part name".to_string())?;
            if !part_name.starts_with('/') {
                return Err("workbook content-type override part name is not package-root absolute".to_string());
            }
            let part_name = workbook_target_path(&part_name, "")?;
            if overrides.insert(part_name.clone(), content_type).is_some() {
                return Err(format!(
                    "workbook content-type override for part {part_name} is duplicated"
                ));
            }
        }
        _ => unreachable!("content type item classifier only accepts Default and Override"),
    }
    Ok(())
}

fn workbook_content_types(xml: &str) -> Result<WorkbookContentTypes, String> {
    let mut reader = NsReader::from_str(xml);
    let mut defaults = HashMap::new();
    let mut overrides = HashMap::new();
    let mut items = 0_usize;
    let mut stack = Vec::new();
    let mut root_seen = false;
    loop {
        let (resolution, event) = reader
            .read_resolved_event()
            .map_err(|error| format!("invalid workbook content-types XML: {error}"))?;
        match event {
            Event::Start(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_content_types_element(&resolution, local_name, &stack, root_seen)?;
                if matches!(element, ContentTypesScanElement::Item) {
                    items += 1;
                    if items > MAX_CONTENT_TYPE_ITEMS {
                        return Err("workbook content-types inventory exceeds the bounded item count".to_string());
                    }
                    scan_content_type_item(&start, local_name, &mut defaults, &mut overrides)?;
                }
                root_seen |= matches!(element, ContentTypesScanElement::Types);
                stack.push(element);
            }
            Event::Empty(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_content_types_element(&resolution, local_name, &stack, root_seen)?;
                if matches!(element, ContentTypesScanElement::Item) {
                    items += 1;
                    if items > MAX_CONTENT_TYPE_ITEMS {
                        return Err("workbook content-types inventory exceeds the bounded item count".to_string());
                    }
                    scan_content_type_item(&start, local_name, &mut defaults, &mut overrides)?;
                }
                root_seen |= matches!(element, ContentTypesScanElement::Types);
            }
            Event::Text(text) => {
                if matches!(
                    stack.last(),
                    Some(ContentTypesScanElement::Types | ContentTypesScanElement::Item)
                ) && !text.as_ref().trim().is_empty()
                {
                    return Err("unexpected text in workbook content types".to_string());
                }
            }
            Event::End(_) => {
                if stack.pop().is_none() {
                    return Err("unscoped workbook content-types closing markup".to_string());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("workbook content-types XML has unclosed structural markup".to_string());
    }
    if !root_seen {
        return Err("workbook content-types XML has no Types root element".to_string());
    }
    Ok(WorkbookContentTypes { defaults, overrides })
}

fn content_type_for_part<'a>(content_types: &'a WorkbookContentTypes, part: &str) -> Option<&'a str> {
    if let Some(content_type) = content_types.overrides.get(part) {
        return Some(content_type);
    }
    let file_name = part.rsplit('/').next()?;
    let (_, extension) = file_name.rsplit_once('.')?;
    content_types.defaults.get(extension).map(String::as_str)
}

fn require_part_content_type(
    content_types: &WorkbookContentTypes,
    part: &str,
    expected: &str,
    part_kind: &str,
) -> Result<(), String> {
    let actual = content_type_for_part(content_types, part)
        .ok_or_else(|| format!("workbook {part_kind} part {part} has no OPC content type"))?;
    if actual != expected {
        return Err(format!(
            "workbook {part_kind} part {part} has incoherent OPC content type {actual}"
        ));
    }
    Ok(())
}

struct AuxiliaryPartSpec<'a> {
    conventional_path: String,
    relationship_type_suffix: &'a str,
    exact_relationship_type: &'a str,
    expected_content_type: &'a str,
    part_kind: &'a str,
}

fn validate_auxiliary_workbook_part(
    bytes: &[u8],
    relationships: &HashMap<String, WorkbookRelationship>,
    content_types: &WorkbookContentTypes,
    spec: AuxiliaryPartSpec<'_>,
) -> Result<(), String> {
    let conventional_path = spec.conventional_path.as_str();
    let exact_relationship_type = spec.exact_relationship_type;
    let expected_content_type = spec.expected_content_type;
    let part_kind = spec.part_kind;
    let suffix = format!("/relationships/{}", spec.relationship_type_suffix);
    let candidates = relationships
        .values()
        .filter(|relationship| relationship.relationship_type.ends_with(suffix.as_str()))
        .collect::<Vec<_>>();
    if candidates.len() > 1 {
        return Err(format!("workbook {part_kind} relationship inventory is ambiguous"));
    }
    if let Some(relationship) = candidates.first() {
        if relationship.relationship_type != exact_relationship_type {
            return Err(format!(
                "workbook {part_kind} relationship uses a non-canonical relationship type"
            ));
        }
        let target = relationship
            .target
            .as_ref()
            .ok_or_else(|| format!("workbook {part_kind} relationship uses an external target"))?;
        if target != conventional_path {
            return Err(format!(
                "workbook {part_kind} relationship target diverges from the supported conventional workbook layout"
            ));
        }
        if read_xlsx_part(bytes, target)?.is_none() {
            return Err(format!("workbook {part_kind} relationship target {target} is missing"));
        }
        require_part_content_type(content_types, target, expected_content_type, part_kind)?;
    } else if read_xlsx_part(bytes, conventional_path)?.is_some() {
        return Err(format!(
            "workbook {part_kind} conventional part exists without validated relationship evidence"
        ));
    }
    Ok(())
}

fn parse_cell_coordinate(reference: &str) -> Result<(u32, u32), String> {
    let digit_start = reference
        .find(|ch: char| ch.is_ascii_digit())
        .ok_or_else(|| format!("invalid worksheet cell coordinate {reference}"))?;
    let (letters, digits) = reference.split_at(digit_start);
    if letters.is_empty() || letters.len() > 3 || !letters.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(format!("invalid worksheet cell coordinate {reference}"));
    }
    let column = letters.bytes().try_fold(0_u32, |column, letter| {
        column
            .checked_mul(26)
            .and_then(|value| value.checked_add(u32::from(letter - b'A') + 1))
            .ok_or_else(|| format!("invalid worksheet cell coordinate {reference}"))
    })?;
    let row = digits
        .parse::<u32>()
        .map_err(|_| format!("invalid worksheet cell coordinate {reference}"))?;
    if row == 0 || column == 0 {
        return Err(format!("invalid worksheet cell coordinate {reference}"));
    }
    Ok((row - 1, column - 1))
}

fn validate_cell_coordinate(coordinate: (u32, u32), reference: &str) -> Result<(), String> {
    if coordinate.0 as usize >= MAX_TABLE_ROWS + 20 {
        return Err(format!(
            "worksheet cell {reference} exceeds the bounded row coordinate space"
        ));
    }
    if coordinate.1 as usize >= MAX_TABLE_COLUMNS {
        return Err(format!(
            "worksheet cell {reference} exceeds the bounded column coordinate space"
        ));
    }
    Ok(())
}

fn validate_dimension_reference(reference: &str) -> Result<(), String> {
    let end = reference.rsplit(':').next().unwrap_or(reference);
    let coordinate = parse_cell_coordinate(end)?;
    validate_cell_coordinate(coordinate, end)
}

#[derive(Clone, Copy)]
enum ScanElement {
    Worksheet,
    SheetData,
    Row,
    Cell {
        coordinate: (u32, u32),
        numeric: bool,
        has_value: bool,
    },
    Value,
    Other,
}

const SPREADSHEETML_MAIN_NAMESPACE: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

fn is_spreadsheetml_main(resolution: &ResolveResult<'_>) -> bool {
    match resolution {
        ResolveResult::Bound(Namespace(namespace)) => *namespace == SPREADSHEETML_MAIN_NAMESPACE,
        ResolveResult::Unbound | ResolveResult::Unknown(_) => false,
    }
}

fn classify_worksheet_element(
    resolution: &ResolveResult<'_>,
    local_name: &str,
    stack: &[ScanElement],
    root_seen: bool,
    sheet_data_seen: bool,
) -> Result<ScanElement, String> {
    if matches!(stack.last(), Some(ScanElement::Value)) {
        return Err("nested markup inside worksheet cell value".to_string());
    }
    if stack.is_empty() {
        if root_seen {
            return Err("markup outside the worksheet root element".to_string());
        }
        if local_name != "worksheet" {
            return Err("worksheet XML root is not a worksheet element".to_string());
        }
        if !is_spreadsheetml_main(resolution) {
            return Err("worksheet root uses an incorrect namespace".to_string());
        }
        return Ok(ScanElement::Worksheet);
    }
    if local_name == "worksheet" {
        return Err("nested worksheet markup".to_string());
    }

    match local_name {
        "sheetData" => {
            if sheet_data_seen || !matches!(stack.last(), Some(ScanElement::Worksheet)) {
                return Err("sheetData markup outside the worksheet root".to_string());
            }
            if !is_spreadsheetml_main(resolution) {
                return Err("sheetData uses an incorrect namespace".to_string());
            }
            Ok(ScanElement::SheetData)
        }
        "row" => {
            if !matches!(stack.last(), Some(ScanElement::SheetData)) {
                return Err("row markup outside sheetData".to_string());
            }
            if !is_spreadsheetml_main(resolution) {
                return Err("worksheet row uses an incorrect namespace".to_string());
            }
            Ok(ScanElement::Row)
        }
        "c" => {
            if !matches!(stack.last(), Some(ScanElement::Row)) {
                return Err("cell markup outside the sheetData row hierarchy".to_string());
            }
            if !is_spreadsheetml_main(resolution) {
                return Err("worksheet cell uses an incorrect namespace".to_string());
            }
            Ok(ScanElement::Cell {
                coordinate: (0, 0),
                numeric: false,
                has_value: false,
            })
        }
        "v" => {
            if !matches!(stack.last(), Some(ScanElement::Cell { .. })) {
                return Err("cell value markup is not a direct worksheet cell child".to_string());
            }
            if !is_spreadsheetml_main(resolution) {
                return Err("worksheet cell value uses an incorrect namespace".to_string());
            }
            Ok(ScanElement::Value)
        }
        "f" | "is" | "extLst" if matches!(stack.last(), Some(ScanElement::Cell { .. })) => {
            if !is_spreadsheetml_main(resolution) {
                return Err("worksheet cell child uses an incorrect namespace".to_string());
            }
            Ok(ScanElement::Other)
        }
        _ if matches!(stack.last(), Some(ScanElement::Cell { .. })) => {
            Err("unexpected markup inside worksheet cell".to_string())
        }
        _ => Ok(ScanElement::Other),
    }
}

fn begin_cell_value(stack: &mut [ScanElement]) -> Result<((u32, u32), bool), String> {
    let Some(ScanElement::Cell {
        coordinate,
        numeric,
        has_value,
    }) = stack.last_mut()
    else {
        return Err("cell value markup is not a direct worksheet cell child".to_string());
    };
    if *has_value {
        return Err("worksheet cell contains duplicate value markup".to_string());
    }
    *has_value = true;
    Ok((*coordinate, *numeric))
}

fn scan_cell_start(start: &BytesStart<'_>, seen_coordinates: &mut HashSet<(u32, u32)>) -> Result<ScanElement, String> {
    let reference = xml_attribute(start, "r")?.ok_or_else(|| "worksheet cell is missing its coordinate".to_string())?;
    let coordinate = parse_cell_coordinate(&reference)?;
    validate_cell_coordinate(coordinate, &reference)?;
    if !seen_coordinates.insert(coordinate) {
        return Err(format!("worksheet cell coordinate {reference} is duplicated"));
    }
    let cell_type = xml_attribute(start, "t")?;
    Ok(ScanElement::Cell {
        coordinate,
        numeric: cell_type.as_deref().is_none_or(|value| value == "n"),
        has_value: false,
    })
}

fn scan_worksheet_numeric_lexemes(xml: &str) -> Result<WorksheetLexicalCells, String> {
    let mut reader = NsReader::from_str(xml);
    let mut numeric_cells = HashMap::new();
    let mut seen_coordinates = HashSet::new();
    let mut stack = Vec::new();
    let mut root_seen = false;
    let mut sheet_data_seen = false;
    let mut value = String::new();
    loop {
        let (resolution, event) = reader
            .read_resolved_event()
            .map_err(|error| format!("invalid worksheet XML: {error}"))?;
        match event {
            Event::Start(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let mut element =
                    classify_worksheet_element(&resolution, local_name, &stack, root_seen, sheet_data_seen)?;
                if local_name == "dimension"
                    && let Some(reference) = xml_attribute(&start, "ref")?
                {
                    validate_dimension_reference(&reference)?;
                }
                if local_name == "c" {
                    element = scan_cell_start(&start, &mut seen_coordinates)?;
                }
                if local_name == "v" {
                    begin_cell_value(&mut stack)?;
                    value.clear();
                }
                root_seen |= matches!(element, ScanElement::Worksheet);
                sheet_data_seen |= matches!(element, ScanElement::SheetData);
                stack.push(element);
            }
            Event::Empty(start) => {
                let qualified_name = start.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                let element = classify_worksheet_element(&resolution, local_name, &stack, root_seen, sheet_data_seen)?;
                if local_name == "dimension"
                    && let Some(reference) = xml_attribute(&start, "ref")?
                {
                    validate_dimension_reference(&reference)?;
                }
                if local_name == "c" {
                    scan_cell_start(&start, &mut seen_coordinates)?;
                } else if local_name == "v" {
                    let (coordinate, numeric) = begin_cell_value(&mut stack)?;
                    if numeric {
                        numeric_cells.insert(coordinate, String::new());
                    }
                }
                root_seen |= matches!(element, ScanElement::Worksheet);
                sheet_data_seen |= matches!(element, ScanElement::SheetData);
            }
            Event::Text(text) => {
                let text = text.into_inner();
                if matches!(stack.last(), Some(ScanElement::Value)) {
                    value.push_str(&text);
                } else if matches!(stack.last(), Some(ScanElement::Cell { .. })) && !text.trim().is_empty() {
                    return Err("unexpected text inside worksheet cell".to_string());
                }
            }
            Event::End(end) => {
                let qualified_name = end.name();
                let local_name = xml_local_name(qualified_name.as_ref());
                if local_name == "v" {
                    if !matches!(stack.last(), Some(ScanElement::Value)) {
                        return Err("unscoped worksheet cell value closing markup".to_string());
                    }
                    stack.pop();
                    let Some(ScanElement::Cell {
                        coordinate, numeric, ..
                    }) = stack.last()
                    else {
                        return Err("worksheet cell value is not inside a cell".to_string());
                    };
                    if *numeric {
                        numeric_cells.insert(*coordinate, value.clone());
                    }
                    value.clear();
                } else if stack.pop().is_none() {
                    return Err("unscoped worksheet closing markup".to_string());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("worksheet XML has unclosed structural markup".to_string());
    }
    if !root_seen {
        return Err("worksheet XML has no worksheet root element".to_string());
    }
    Ok(WorksheetLexicalCells { numeric_cells })
}

fn workbook_package_identity(bytes: &[u8]) -> Result<WorkbookPackageIdentity, String> {
    let package_relationships_xml =
        read_xlsx_part(bytes, "_rels/.rels")?.ok_or_else(|| "workbook is missing package relationships".to_string())?;
    let package_relationships_xml = String::from_utf8(package_relationships_xml)
        .map_err(|_| "workbook package relationships XML is not valid UTF-8".to_string())?;
    let relationships = workbook_relationship_targets(&package_relationships_xml, "")?;
    let office_documents = relationships
        .values()
        .filter(|relationship| {
            relationship
                .relationship_type
                .ends_with("/relationships/officeDocument")
        })
        .collect::<Vec<_>>();
    if office_documents.len() != 1 {
        return Err(format!(
            "workbook package has {} officeDocument relationships; exactly one is required",
            office_documents.len()
        ));
    }
    if office_documents[0].relationship_type != OFFICE_DOCUMENT_RELATIONSHIP_TYPE {
        return Err("workbook officeDocument relationship uses a non-canonical relationship type".to_string());
    }
    let workbook_path = office_documents[0]
        .target
        .clone()
        .ok_or_else(|| "workbook officeDocument relationship uses an external target".to_string())?;
    let (base_dir, workbook_name) = match workbook_path.rfind('/') {
        Some(index) => (
            workbook_path[..=index].to_string(),
            workbook_path[index + 1..].to_string(),
        ),
        None => (String::new(), workbook_path.clone()),
    };
    if workbook_name.is_empty() {
        return Err("workbook officeDocument target has no workbook part name".to_string());
    }
    let relationships_path = format!("{base_dir}_rels/{workbook_name}.rels");
    Ok(WorkbookPackageIdentity {
        workbook_path,
        relationships_path,
        base_dir,
    })
}

fn workbook_sheet_paths(bytes: &[u8]) -> Result<WorkbookPackageSheets, String> {
    let identity = workbook_package_identity(bytes)?;
    let content_types_xml = read_xlsx_part(bytes, "[Content_Types].xml")?
        .ok_or_else(|| "workbook is missing required OPC content types".to_string())?;
    let content_types_xml = String::from_utf8(content_types_xml)
        .map_err(|_| "workbook content-types XML is not valid UTF-8".to_string())?;
    let content_types = workbook_content_types(&content_types_xml)?;
    require_part_content_type(
        &content_types,
        &identity.workbook_path,
        SPREADSHEET_WORKBOOK_CONTENT_TYPE,
        "workbook",
    )?;
    require_part_content_type(
        &content_types,
        "_rels/.rels",
        PACKAGE_RELATIONSHIPS_CONTENT_TYPE,
        "package relationships",
    )?;
    require_part_content_type(
        &content_types,
        &identity.relationships_path,
        PACKAGE_RELATIONSHIPS_CONTENT_TYPE,
        "workbook relationships",
    )?;
    let workbook_xml = read_xlsx_part(bytes, &identity.workbook_path)?
        .ok_or_else(|| format!("workbook is missing {}", identity.workbook_path))?;
    let relationships_xml = read_xlsx_part(bytes, &identity.relationships_path)?
        .ok_or_else(|| format!("workbook is missing {}", identity.relationships_path))?;
    let workbook_xml = String::from_utf8(workbook_xml).map_err(|_| "workbook XML is not valid UTF-8".to_string())?;
    let relationships_xml = String::from_utf8(relationships_xml)
        .map_err(|_| "workbook relationships XML is not valid UTF-8".to_string())?;
    let sheets = workbook_sheet_entries(&workbook_xml)?;
    let relationships = workbook_relationship_targets(&relationships_xml, &identity.base_dir)?;
    validate_auxiliary_workbook_part(
        bytes,
        &relationships,
        &content_types,
        AuxiliaryPartSpec {
            conventional_path: format!("{}sharedStrings.xml", identity.base_dir),
            relationship_type_suffix: "sharedStrings",
            exact_relationship_type: SHARED_STRINGS_RELATIONSHIP_TYPE,
            expected_content_type: SHARED_STRINGS_CONTENT_TYPE,
            part_kind: "shared strings",
        },
    )?;
    validate_auxiliary_workbook_part(
        bytes,
        &relationships,
        &content_types,
        AuxiliaryPartSpec {
            conventional_path: format!("{}styles.xml", identity.base_dir),
            relationship_type_suffix: "styles",
            exact_relationship_type: STYLES_RELATIONSHIP_TYPE,
            expected_content_type: STYLES_CONTENT_TYPE,
            part_kind: "styles",
        },
    )?;
    validate_auxiliary_workbook_part(
        bytes,
        &relationships,
        &content_types,
        AuxiliaryPartSpec {
            conventional_path: format!("{}theme/theme1.xml", identity.base_dir),
            relationship_type_suffix: "theme",
            exact_relationship_type: THEME_RELATIONSHIP_TYPE,
            expected_content_type: THEME_CONTENT_TYPE,
            part_kind: "theme",
        },
    )?;
    let mut names = Vec::new();
    let mut paths = HashMap::new();
    let mut worksheet_targets = HashSet::new();
    for sheet in sheets {
        let sheet_name = sheet.name;
        let relationship = relationships
            .get(&sheet.relationship_id)
            .ok_or_else(|| format!("workbook sheet {sheet_name} has no worksheet relationship target"))?;
        if relationship.relationship_type != WORKSHEET_RELATIONSHIP_TYPE {
            return Err(format!(
                "workbook sheet {sheet_name} relationship is not a worksheet relationship"
            ));
        }
        let path = relationship
            .target
            .as_ref()
            .ok_or_else(|| format!("workbook sheet {sheet_name} uses an external relationship target"))?;
        if !worksheet_targets.insert(path.clone()) {
            return Err(format!("workbook worksheet target {path} is shared by multiple sheets"));
        }
        if paths.insert(sheet_name.clone(), path.clone()).is_some() {
            return Err(format!("workbook sheet name {sheet_name} is duplicated"));
        }
        names.push(sheet_name);
    }
    for (sheet_name, path) in &paths {
        require_part_content_type(
            &content_types,
            path,
            SPREADSHEET_WORKSHEET_CONTENT_TYPE,
            &format!("worksheet {sheet_name}"),
        )?;
    }
    Ok(WorkbookPackageSheets { names, paths })
}

fn worksheet_numeric_lexemes(bytes: &[u8], sheet_name: &str, path: &str) -> Result<WorksheetLexicalCells, String> {
    let xml = read_xlsx_part(bytes, path)?
        .ok_or_else(|| format!("workbook sheet {sheet_name} is missing worksheet XML part {path}"))?;
    let xml = String::from_utf8(xml).map_err(|_| format!("worksheet {sheet_name} XML is not valid UTF-8"))?;
    scan_worksheet_numeric_lexemes(&xml)
}

fn worksheet_rows_with_formula_text(
    range: &calamine::Range<Data>,
    formula_range: Option<&calamine::Range<String>>,
    numeric_lexemes: Option<&WorksheetLexicalCells>,
) -> Result<Vec<Vec<String>>, String> {
    let Some((start_row, start_column)) = range.start() else {
        return Ok(Vec::new());
    };
    range
        .rows()
        .enumerate()
        .map(|(row_index, row)| {
            row.iter()
                .enumerate()
                .map(|(column_index, cell)| {
                    let absolute_row = start_row.saturating_add(row_index as u32);
                    let absolute_column = start_column.saturating_add(column_index as u32);
                    if let Some(formula) = formula_range.and_then(|range| {
                        range.start().and_then(|(formula_start_row, formula_start_column)| {
                            if absolute_row < formula_start_row || absolute_column < formula_start_column {
                                return None;
                            }
                            range.get((
                                (absolute_row - formula_start_row) as usize,
                                (absolute_column - formula_start_column) as usize,
                            ))
                        })
                    }) && !formula.is_empty()
                    {
                        Ok(format!("={formula}"))
                    } else if matches!(cell, Data::Int(_) | Data::Float(_)) {
                        numeric_lexemes
                            .and_then(|cells| cells.numeric_cells.get(&(absolute_row, absolute_column)))
                            .cloned()
                            .ok_or_else(|| {
                                format!(
                                    "numeric cell at zero-based coordinate {absolute_row},{absolute_column} has no exact XML lexical value"
                                )
                            })
                    } else {
                        Ok(workbook_cell_text(cell))
                    }
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .collect()
}

fn zip_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn zip_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

fn validate_unique_zip_central_directory_names(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 22 {
        return Err("workbook ZIP central directory is missing".to_string());
    }
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut end_of_central_directory = None;
    for position in (search_start..=bytes.len() - 22).rev() {
        if bytes[position..position + 4] == [0x50, 0x4b, 0x05, 0x06]
            && position + 22 + usize::from(zip_u16(bytes, position + 20)) == bytes.len()
        {
            end_of_central_directory = Some(position);
            break;
        }
    }
    let eocd = end_of_central_directory.ok_or_else(|| "workbook ZIP central directory is missing".to_string())?;
    if zip_u16(bytes, eocd + 4) != 0
        || zip_u16(bytes, eocd + 6) != 0
        || zip_u16(bytes, eocd + 8) != zip_u16(bytes, eocd + 10)
    {
        return Err("workbook ZIP central directory spans multiple disks".to_string());
    }
    if zip_u16(bytes, eocd + 10) == u16::MAX
        || zip_u32(bytes, eocd + 12) == u32::MAX
        || zip_u32(bytes, eocd + 16) == u32::MAX
    {
        return Err("workbook ZIP64 central directory is not accepted for package identity validation".to_string());
    }
    let entry_count = usize::from(zip_u16(bytes, eocd + 10));
    let directory_size = usize::try_from(zip_u32(bytes, eocd + 12))
        .map_err(|_| "workbook ZIP central directory size is invalid".to_string())?;
    let directory_offset = usize::try_from(zip_u32(bytes, eocd + 16))
        .map_err(|_| "workbook ZIP central directory offset is invalid".to_string())?;
    let directory_end = directory_offset
        .checked_add(directory_size)
        .ok_or_else(|| "workbook ZIP central directory bounds overflow".to_string())?;
    if directory_end > eocd || directory_end > bytes.len() {
        return Err("workbook ZIP central directory bounds are invalid".to_string());
    }
    let mut position = directory_offset;
    let mut names = HashSet::new();
    for _ in 0..entry_count {
        if position.checked_add(46).is_none_or(|end| end > directory_end)
            || bytes[position..position + 4] != [0x50, 0x4b, 0x01, 0x02]
        {
            return Err("workbook ZIP central directory entry is malformed".to_string());
        }
        let name_len = usize::from(zip_u16(bytes, position + 28));
        let extra_len = usize::from(zip_u16(bytes, position + 30));
        let comment_len = usize::from(zip_u16(bytes, position + 32));
        let entry_len = 46_usize
            .checked_add(name_len)
            .and_then(|length| length.checked_add(extra_len))
            .and_then(|length| length.checked_add(comment_len))
            .ok_or_else(|| "workbook ZIP central directory entry bounds overflow".to_string())?;
        if position
            .checked_add(entry_len)
            .is_none_or(|end| end > directory_end || end > bytes.len())
        {
            return Err("workbook ZIP central directory entry exceeds its bounds".to_string());
        }
        let name_start = position + 46;
        let name = bytes[name_start..name_start + name_len].to_vec();
        if !names.insert(name) {
            return Err("workbook ZIP central directory contains a duplicate package member name".to_string());
        }
        position += entry_len;
    }
    if position != directory_end {
        return Err("workbook ZIP central directory has unaccounted inventory bytes".to_string());
    }
    Ok(())
}

fn validate_workbook_archive_bounds(bytes: &[u8]) -> Result<(), String> {
    validate_unique_zip_central_directory_names(bytes)?;
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|error| format!("invalid workbook ZIP container: {error}"))?;
    if archive.len() > MAX_ARCHIVE_MEMBERS * 4 {
        return Err(format!("workbook contains {} archive members", archive.len()));
    }
    let mut uncompressed = 0_u64;
    let mut compressed = 0_u64;
    let mut member_names = HashSet::new();
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|error| format!("invalid workbook member: {error}"))?;
        if !member_names.insert(file.name_raw().to_vec()) {
            return Err(format!("workbook package member {:?} is duplicated", file.name_raw()));
        }
        if file.encrypted() {
            return Err("workbook contains an encrypted archive member".to_string());
        }
        uncompressed = uncompressed.saturating_add(file.size());
        compressed = compressed.saturating_add(file.compressed_size());
        if file.size() > MAX_MEMBER_BYTES {
            return Err(format!("workbook member {:?} exceeds the member cap", file.name()));
        }
    }
    if uncompressed > MAX_EXPANDED_BYTES {
        return Err(format!("workbook expanded payload exceeds {MAX_EXPANDED_BYTES} bytes"));
    }
    let ratio_cap = compressed.saturating_mul(MAX_EXPANSION_RATIO);
    if uncompressed > ratio_cap {
        return Err(format!("workbook expansion ratio exceeds {MAX_EXPANSION_RATIO}:1"));
    }
    Ok(())
}

fn workbook_cell_text(cell: &Data) -> String {
    if (cell.is_datetime() || cell.is_datetime_iso())
        && let Some(date) = cell.as_date()
    {
        return date.to_string();
    }
    cell.to_string()
}

fn process_table(input: TableInput) -> TableOutcome {
    if input.rows.len() > MAX_TABLE_ROWS + 20 {
        return TableOutcome {
            objects: vec![quarantined_member_object(
                &input.member_name,
                input.sheet_name.as_deref(),
                "row_cap_exceeded",
                &format!("table exceeds {MAX_TABLE_ROWS} data rows"),
            )],
            row_count: input.rows.len(),
            snapshot_cap_exceeded: false,
        };
    }
    if input.rows.iter().any(|row| row.len() > MAX_TABLE_COLUMNS) {
        return TableOutcome {
            objects: vec![quarantined_member_object(
                &input.member_name,
                input.sheet_name.as_deref(),
                "column_cap_exceeded",
                &format!("table exceeds {MAX_TABLE_COLUMNS} columns"),
            )],
            row_count: input.rows.len(),
            snapshot_cap_exceeded: false,
        };
    }
    if input.rows.iter().flatten().any(|cell| cell.len() > MAX_CELL_BYTES) {
        return TableOutcome {
            objects: vec![quarantined_member_object(
                &input.member_name,
                input.sheet_name.as_deref(),
                "cell_cap_exceeded",
                &format!("table contains a cell over {MAX_CELL_BYTES} bytes"),
            )],
            row_count: input.rows.len(),
            snapshot_cap_exceeded: false,
        };
    }

    let Some((header_index, headers)) = detect_headers(&input.rows) else {
        return TableOutcome {
            objects: vec![quarantined_member_object(
                &input.member_name,
                input.sheet_name.as_deref(),
                "missing_header",
                "source table has no recognizable header row",
            )],
            row_count: input.rows.len(),
            snapshot_cap_exceeded: false,
        };
    };
    let object_type = infer_object_type(&input.context, &headers);
    let data_row_count = input
        .rows
        .iter()
        .skip(header_index + 1)
        .filter(|row| row.iter().filter(|cell| !canonical_text(cell).is_empty()).count() > 1)
        .count();
    if data_row_count > MAX_TABLE_ROWS {
        return TableOutcome {
            objects: vec![quarantined_member_object(
                &input.member_name,
                input.sheet_name.as_deref(),
                "row_cap_exceeded",
                &format!("table contains {data_row_count} data rows; maximum is {MAX_TABLE_ROWS}"),
            )],
            row_count: data_row_count,
            snapshot_cap_exceeded: false,
        };
    }
    let mut objects = Vec::new();
    let mut row_count = 0_usize;
    let mut current_section: Option<String> = None;

    for (zero_index, raw_row) in input.rows.iter().enumerate().skip(header_index + 1) {
        if raw_row.iter().all(|cell| canonical_text(cell).is_empty()) {
            continue;
        }
        let non_empty_cells = raw_row
            .iter()
            .map(|cell| canonical_text(cell))
            .filter(|cell| !cell.is_empty())
            .collect::<Vec<_>>();
        if non_empty_cells
            .first()
            .is_some_and(|cell| is_report_aggregate_label(&cell.to_ascii_lowercase()))
        {
            continue;
        }
        if non_empty_cells.len() == 1 {
            current_section = Some(non_empty_cells[0].clone());
            continue;
        }
        row_count += 1;
        if objects.len() >= input.object_budget {
            return snapshot_cap_outcome(row_count);
        }
        let row_number = zero_index + 1;
        if raw_row
            .iter()
            .any(|cell| cell.chars().any(|ch| ch.is_control() && !ch.is_whitespace()))
        {
            let mut malformed_fields = Map::new();
            for (column_index, raw) in raw_row.iter().enumerate() {
                malformed_fields.insert(
                    format!("column_{}", column_index + 1),
                    Value::String(canonical_text(raw)),
                );
            }
            objects.push(row_object(
                &input,
                object_type,
                row_number,
                malformed_fields,
                Vec::new(),
                current_section.as_deref(),
                RowOutcome {
                    parse_status: "parsed",
                    normalization_status: "failed",
                    disposition: "quarantined",
                    reason: Some("control_character_in_row"),
                },
            ));
            continue;
        }
        let padded = if raw_row.len() == headers.len() {
            raw_row.clone()
        } else {
            let mut malformed_fields = Map::new();
            for (column_index, raw) in raw_row.iter().enumerate() {
                malformed_fields.insert(
                    format!("column_{}", column_index + 1),
                    Value::String(canonical_text(raw)),
                );
            }
            objects.push(row_object(
                &input,
                object_type,
                row_number,
                malformed_fields,
                Vec::new(),
                current_section.as_deref(),
                RowOutcome {
                    parse_status: "parsed",
                    normalization_status: "failed",
                    disposition: "quarantined",
                    reason: Some("column_count_mismatch"),
                },
            ));
            continue;
        };

        let mut fields = Map::new();
        for (header, raw) in headers.iter().zip(padded.iter()) {
            fields.insert(header.clone(), Value::String(canonical_text(raw)));
        }
        let normalized = normalize_fields(object_type, &fields);
        let normalized_values = normalized.as_ref().ok().cloned().unwrap_or_default();
        let (normalization_status, disposition, reason) = match normalized {
            Ok(_) if NON_GOAL_TYPES.contains(&object_type) => (
                "skipped".to_string(),
                "skipped_non_goal".to_string(),
                Some("out_of_scope_object_type".to_string()),
            ),
            Ok(_) if object_type == "unsupported" => (
                "skipped".to_string(),
                "quarantined".to_string(),
                Some("unsupported_source_object_type".to_string()),
            ),
            Ok(_) => ("normalized".to_string(), "pending".to_string(), None),
            Err(reason) => ("failed".to_string(), "quarantined".to_string(), Some(reason)),
        };
        objects.push(row_object(
            &input,
            object_type,
            row_number,
            fields,
            normalized_values,
            current_section.as_deref(),
            RowOutcome {
                parse_status: "parsed",
                normalization_status: &normalization_status,
                disposition: &disposition,
                reason: reason.as_deref(),
            },
        ));
    }

    enforce_journal_debit_credit_balance(&mut objects);
    TableOutcome {
        objects,
        row_count,
        snapshot_cap_exceeded: false,
    }
}

fn enforce_journal_debit_credit_balance(objects: &mut [ParsedObject]) {
    let mut groups = HashMap::<String, Vec<usize>>::new();
    let mut missing_group_indexes = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        if object.object_type != "journal_entry" || object.normalization_status != "normalized" {
            continue;
        }
        let Some(fields) = object.canonical_payload_json["fields"].as_object() else {
            continue;
        };
        let has_debit_credit = fields
            .get("debit")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty())
            || fields
                .get("credit")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty());
        if !has_debit_credit {
            continue;
        }
        let group_key = [
            "transaction_id",
            "txn_id",
            "transaction_number",
            "txn_number",
            "journal_number",
            "journal_entry_number",
            "journal_entry_no",
            "journal_no",
            "num",
            "reference",
        ]
        .iter()
        .find_map(|key| {
            fields
                .get(*key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(|value| format!("{key}:{value}"))
        });
        if let Some(group_key) = group_key {
            groups.entry(group_key).or_default().push(index);
        } else {
            missing_group_indexes.push(index);
        }
    }

    for index in missing_group_indexes {
        objects[index].normalization_status = "failed".to_string();
        objects[index].disposition = "quarantined".to_string();
        objects[index].disposition_reason = Some("missing_journal_grouping_key".to_string());
    }

    for indexes in groups.values() {
        let mut debit_total = laravel::numeric::Decimal::from(0);
        let mut credit_total = laravel::numeric::Decimal::from(0);
        for index in indexes {
            let object = &objects[*index];
            let Some(normalized) = object.canonical_payload_json["normalized"].as_object() else {
                continue;
            };
            if let Some(raw) = normalized
                .get("debit")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                && let Ok(value) = parse_import_decimal(raw)
            {
                debit_total += value;
            }
            if let Some(raw) = normalized
                .get("credit")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                && let Ok(value) = parse_import_decimal(raw)
            {
                credit_total += value;
            }
        }
        if debit_total != credit_total {
            for index in indexes {
                objects[*index].normalization_status = "failed".to_string();
                objects[*index].disposition = "quarantined".to_string();
                objects[*index].disposition_reason = Some("inconsistent_debit_credit_totals".to_string());
            }
        }
    }
}

fn detect_headers(rows: &[Vec<String>]) -> Option<(usize, Vec<String>)> {
    for (index, row) in rows.iter().take(20).enumerate() {
        let headers = row
            .iter()
            .enumerate()
            .map(|(column_index, cell)| {
                let header = canonical_header(cell);
                if header.is_empty() {
                    format!("unnamed_column_{}", column_index + 1)
                } else {
                    header
                }
            })
            .collect::<Vec<_>>();
        let non_empty = headers
            .iter()
            .filter(|header| !header.starts_with("unnamed_column_"))
            .count();
        let unique = headers.iter().collect::<std::collections::HashSet<_>>().len();
        if non_empty >= 2 && headers.len() == unique && headers.iter().any(|header| is_known_header(header)) {
            return Some((index, headers));
        }
    }
    None
}

fn is_known_header(header: &str) -> bool {
    matches!(
        header,
        "date"
            | "transaction_date"
            | "amount"
            | "debit"
            | "credit"
            | "name"
            | "account"
            | "account_name"
            | "type"
            | "account_type"
            | "transaction_type"
            | "customer"
            | "vendor"
            | "employee"
            | "num"
            | "reference"
    )
}

fn infer_object_type(context: &str, headers: &[String]) -> &'static str {
    let context = context.to_ascii_lowercase();
    let header_text = headers.join(" ");
    let haystack = format!("{context} {header_text}");
    let context_rules = [
        ("journal", "journal_entry"),
        ("bank", "bank_transaction"),
        ("opening", "opening_balance"),
        ("currency", "currency"),
        ("exchange", "exchange_rate"),
        ("account", "account"),
        ("tax", "tax_code"),
        ("class", "class"),
        ("location", "location"),
        ("customer", "customer"),
        ("vendor", "vendor"),
        ("supplier", "vendor"),
        ("employee", "employee"),
        ("invoice", "invoice"),
        ("bill", "bill"),
        ("payment", "payment"),
        ("item", "item"),
        ("attachment", "attachment"),
        ("payroll", "payroll"),
        ("time activity", "payroll"),
        ("recurring", "recurring_transaction"),
        ("estimate", "estimate"),
        ("purchase order", "purchase_order"),
    ];
    for (needle, object_type) in context_rules {
        if context.contains(needle) {
            return object_type;
        }
    }
    if haystack.contains("transaction_type") && (haystack.contains("debit") || haystack.contains("credit")) {
        "journal_entry"
    } else if headers.iter().any(|header| header == "date")
        && headers.iter().any(|header| header == "amount")
        && headers
            .iter()
            .any(|header| matches!(header.as_str(), "description" | "memo" | "payee"))
    {
        "bank_transaction"
    } else if headers
        .iter()
        .any(|header| matches!(header.as_str(), "account" | "account_name"))
        && headers
            .iter()
            .any(|header| matches!(header.as_str(), "type" | "account_type"))
    {
        "account"
    } else {
        "unsupported"
    }
}

pub(crate) fn parse_migration_date(raw: &str) -> Result<laravel::time::civil::Date, &'static str> {
    if let Ok(date) = parse_import_date(raw, "YYYY-MM-DD") {
        return Ok(date);
    }
    if let Ok(date) = parse_import_date(raw, "MMM D, YYYY") {
        return Ok(date);
    }
    let slash_like = raw.contains('/');
    let dash_numeric = raw.contains('-')
        && raw
            .split('-')
            .next()
            .is_some_and(|part| part.trim().chars().all(|ch| ch.is_ascii_digit()));
    if slash_like || dash_numeric {
        let first_format = if slash_like { "MM/DD/YYYY" } else { "MM-DD-YYYY" };
        let second_format = if slash_like { "DD/MM/YYYY" } else { "DD-MM-YYYY" };
        let month_first = parse_import_date(raw, first_format);
        let day_first = parse_import_date(raw, second_format);
        return match (month_first, day_first) {
            (Ok(date), Err(_)) | (Err(_), Ok(date)) => Ok(date),
            (Ok(_), Ok(_)) => Err("ambiguous_date"),
            _ => Err("invalid_date"),
        };
    }
    Err("invalid_date")
}

fn normalize_fields(object_type: &str, fields: &Map<String, Value>) -> Result<Vec<(String, String)>, String> {
    let mut normalized = Vec::new();
    for (key, value) in fields {
        let Some(raw) = value.as_str() else { continue };
        if raw.is_empty() {
            continue;
        }
        if raw.chars().any(|ch| ch.is_control() && !ch.is_whitespace()) {
            return Err(format!("control_character_in_{key}"));
        }
        if key.contains("date") {
            let date = parse_migration_date(raw).map_err(|reason| format!("{reason}_in_{key}"))?;
            normalized.push((key.clone(), date.to_string()));
        } else if matches!(
            key.as_str(),
            "amount" | "debit" | "credit" | "balance" | "rate" | "quantity"
        ) || key.ends_with("_amount")
            || key.ends_with("_balance")
        {
            let decimal = parse_import_decimal(raw).map_err(|_| format!("invalid_decimal_in_{key}"))?;
            if decimal.abs() >= laravel::numeric::Decimal::from(1_000_000_000_000_i64) {
                return Err(format!("amount_out_of_range_in_{key}"));
            }
            if decimal == laravel::numeric::Decimal::from(0) && matches!(key.as_str(), "amount" | "debit" | "credit") {
                return Err(format!("zero_amount_in_{key}"));
            }
            if decimal < laravel::numeric::Decimal::from(0) && matches!(key.as_str(), "debit" | "credit") {
                return Err(format!("negative_amount_in_{key}"));
            }
            normalized.push((key.clone(), decimal.normalized().to_string()));
        } else if key == "currency" || key == "currency_code" {
            let currency = raw.trim().to_ascii_uppercase();
            if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_uppercase()) {
                return Err("invalid_currency".to_string());
            }
            normalized.push((key.clone(), currency));
        } else if key == "direction" {
            normalized.push((key.clone(), raw.trim().to_ascii_lowercase()));
        }
    }

    let has_date = normalized.iter().any(|(key, _)| key.contains("date"));
    let has_amount = normalized
        .iter()
        .any(|(key, _)| matches!(key.as_str(), "amount" | "debit" | "credit" | "balance") || key.ends_with("_amount"));
    if matches!(object_type, "journal_entry" | "bank_transaction") && (!has_date || !has_amount) {
        return Err("missing_required_date_or_amount".to_string());
    }
    if object_type == "account"
        && !fields.keys().any(|key| {
            matches!(key.as_str(), "name" | "account" | "account_name")
                && fields
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
        })
    {
        return Err("missing_required_name".to_string());
    }
    if matches!(object_type, "customer" | "vendor" | "employee")
        && !fields.keys().any(|key| {
            key.contains("name")
                && fields
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
        })
    {
        return Err("missing_required_name".to_string());
    }

    if object_type == "bank_transaction" {
        let value_for = |items: &[(String, String)], key: &str| {
            items
                .iter()
                .find_map(|(candidate, value)| (candidate == key).then_some(value.clone()))
        };
        let existing_amount = value_for(&normalized, "amount");
        let debit = value_for(&normalized, "debit");
        let credit = value_for(&normalized, "credit");
        let mut direction = value_for(&normalized, "direction").map(|value| value.to_ascii_lowercase());
        if let Some(value) = direction.as_deref()
            && !matches!(value, "inflow" | "outflow" | "credit" | "debit")
        {
            return Err("invalid_direction".to_string());
        }

        let mut amount = existing_amount;
        if amount.is_none() {
            match (debit, credit) {
                (Some(debit), None) => {
                    let debit = parse_import_decimal(&debit).map_err(|_| "invalid_decimal_in_debit".to_string())?;
                    amount = Some((-debit).normalized().to_string());
                    direction.get_or_insert_with(|| "outflow".to_string());
                }
                (None, Some(credit)) => {
                    let credit = parse_import_decimal(&credit).map_err(|_| "invalid_decimal_in_credit".to_string())?;
                    amount = Some(credit.normalized().to_string());
                    direction.get_or_insert_with(|| "inflow".to_string());
                }
                (Some(_), Some(_)) => return Err("both_debit_and_credit_in_bank_row".to_string()),
                (None, None) => {}
            }
        }
        let Some(amount) = amount else {
            return Err("missing_required_date_or_amount".to_string());
        };
        let canonical_direction = match direction.as_deref() {
            Some("inflow" | "credit") => "inflow",
            Some("outflow" | "debit") => "outflow",
            _ if amount.starts_with('-') => "outflow",
            _ => "inflow",
        };
        normalized.retain(|(key, _)| key != "amount" && key != "direction");
        normalized.push(("amount".to_string(), amount));
        normalized.push(("direction".to_string(), canonical_direction.to_string()));
    }
    normalized.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(normalized)
}

struct RowOutcome<'a> {
    parse_status: &'a str,
    normalization_status: &'a str,
    disposition: &'a str,
    reason: Option<&'a str>,
}

fn is_report_aggregate_label(label: &str) -> bool {
    label == "total"
        || label == "grand total"
        || label == "net total"
        || label.starts_with("total for ")
        || label.starts_with("subtotal")
}

fn row_object(
    input: &TableInput,
    object_type: &str,
    row_number: usize,
    fields: Map<String, Value>,
    normalized: Vec<(String, String)>,
    section_name: Option<&str>,
    outcome: RowOutcome<'_>,
) -> ParsedObject {
    let normalized_json = normalized
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect::<Map<_, _>>();
    let canonical_payload_json = json!({
        "canonicalization": {
            "normalizer_version": QBO_FILE_NORMALIZER_VERSION,
            "duplicate_ordinal_basis": "table-scan encounter order among indistinguishable canonical rows",
            "text": "trim,collapse-whitespace,unicode-nfc",
        },
        "fields": fields,
        "normalized": normalized_json,
        "parser_version": QBO_FILE_PARSER_VERSION,
        "source": {
            "identity_basis": "hash_only_file_row",
            "member_name": input.member_name,
            "row_number": row_number,
            "section_name": section_name,
            "sheet_name": input.sheet_name,
        },
    });
    let payload_sha256 = dependency_input_sha256(&canonical_payload_json);
    let dedupe_input = json!({
        "fields": canonical_payload_json["fields"].clone(),
        "normalized": canonical_payload_json["normalized"].clone(),
        "object_type": object_type,
        "section_name": section_name,
    });
    ParsedObject {
        object_type: object_type.to_string(),
        identity_key: payload_sha256.clone(),
        payload_sha256,
        dedupe_sha256: dependency_input_sha256(&dedupe_input),
        canonical_payload_json,
        parse_status: outcome.parse_status.to_string(),
        normalization_status: outcome.normalization_status.to_string(),
        disposition: outcome.disposition.to_string(),
        disposition_reason: outcome.reason.map(str::to_string),
    }
}

fn quarantined_member_object(member_name: &str, sheet_name: Option<&str>, reason: &str, detail: &str) -> ParsedObject {
    let canonical_payload_json = json!({
        "detail": detail,
        "parser_version": QBO_FILE_PARSER_VERSION,
        "source": {
            "identity_basis": "hash_only_file_row",
            "member_name": member_name,
            "sheet_name": sheet_name,
        },
    });
    let payload_sha256 = dependency_input_sha256(&canonical_payload_json);
    ParsedObject {
        object_type: "unsupported".to_string(),
        identity_key: payload_sha256.clone(),
        payload_sha256: payload_sha256.clone(),
        dedupe_sha256: payload_sha256,
        canonical_payload_json,
        parse_status: "quarantined".to_string(),
        normalization_status: "failed".to_string(),
        disposition: "quarantined".to_string(),
        disposition_reason: Some(reason.to_string()),
    }
}

fn deduplicate_and_finalize(objects: &mut [ParsedObject], artifact_bytes: &[u8], artifact_kind: String) {
    let artifact_hash = sha256_hex(artifact_bytes);
    let mut ordinals = HashMap::<String, usize>::new();
    for object in objects.iter_mut() {
        let duplicate_scope = format!(
            "{}:{}:{}:{}",
            object.object_type,
            object.dedupe_sha256,
            object.canonical_payload_json["source"]["member_name"]
                .as_str()
                .unwrap_or_default(),
            object.canonical_payload_json["source"]["sheet_name"]
                .as_str()
                .unwrap_or_default()
        );
        let ordinal = ordinals.entry(duplicate_scope).or_insert(0);
        *ordinal += 1;
        let duplicate_ordinal = *ordinal;
        object.canonical_payload_json["source"]["duplicate_ordinal"] = json!(duplicate_ordinal);
        object.payload_sha256 = dependency_input_sha256(&object.canonical_payload_json);
        object.identity_key = dependency_input_sha256(&json!({
            "artifact_sha256": artifact_hash,
            "artifact_kind": artifact_kind,
            "duplicate_ordinal": duplicate_ordinal,
            "member_name": object.canonical_payload_json["source"]["member_name"].clone(),
            "object_type": object.object_type,
            "row_content_sha256": object.dedupe_sha256,
            "sheet_name": object.canonical_payload_json["source"]["sheet_name"].clone(),
        }));
    }
}

fn canonical_text(raw: &str) -> String {
    raw.nfc()
        .map(|ch| {
            if ch.is_control() && !ch.is_whitespace() {
                ' '
            } else {
                ch
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn canonical_header(raw: &str) -> String {
    let text = canonical_text(raw).to_lowercase();
    let mut output = String::new();
    let mut last_underscore = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            output.push(ch);
            last_underscore = false;
        } else if !last_underscore && !output.is_empty() {
            output.push('_');
            last_underscore = true;
        }
    }
    output.trim_end_matches('_').to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}
