//! M2-DECIDE-01 — the decision document (`sieverk-decisions/1`).
//!
//! `decide_document` turns one verified engine run into a structured,
//! machine-readable account of every source row: either a DECISION — the
//! booking date and the rule that gave it, the posting lines with account,
//! side, exact amount and role, and the rule, ruleset version and review
//! status behind each line — or a STOP with a stable code. A row is never
//! left out.
//!
//! Nothing is decided here. The lines, statuses, findings and exclusion
//! reasons are `engine::decide_cases`' (the one decision path that
//! `export-sie` also runs through `engine::run_engine`); the booking day is
//! `sie_writer::booking_day` and the fiscal-period test is
//! `sie_writer::outside_fiscal_period`, the same two the SIE writer uses. This
//! module re-derives the decisions in memory, refuses any difference from the
//! persisted, verified run (as `completeness` does), attributes each line to
//! the masterdata rule whose account it carries, and refuses a line it cannot
//! attribute, a line whose amount is not its source row's amount, and a
//! decision that does not balance. No account, amount, date or rule is chosen,
//! changed or repaired, and no clock, path or name enters the document.
//!
//! M2-DECIDE-02 adds two fingerprints per row, each with a versioned formula:
//! the source fingerprint (the row exactly as the snapshot carries it) and the
//! decision fingerprint (the booking's own content: key, day and lines). A
//! fingerprint says whether two things are the same; it is never the identity
//! of an economic event — that is the row's `source_key` and what it is booked
//! for, which the ledger owns.
//!
//! The contract — every field, the stop codes, the canonical form and the
//! determinism guarantees — is `docs/decisions-contract.md`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::{
    assess_cases, decide_cases, project_cases, AccountingDecision, CaseSource, DecisionStatus,
    EngineCase, EngineError, Exclusion, LineRole, ProposedLine, SourceFacts,
};
use crate::export_context::VerifiedExportContext;
use crate::money::Ore;
use crate::ruleset::Masterdata;
use crate::sie_writer::{booking_day, check_provenance, outside_fiscal_period, SieWriteError};
use crate::snapshot::EntityType;
use crate::workspace::{
    canonical_json_bytes, PersistedCase, Workspace, WorkspaceError, WORKSPACE_SCHEMA_DECISIONS,
};

/// Format identifier of the decision document.
pub const DECISIONS_FORMAT: &str = "sieverk-decisions/1";

/// The engine's name in the document (the `#PROGRAM` name of the SIE writer).
pub const ENGINE_NAME: &str = "SIEverk";

/// Format identifier of the output of the `version` command.
pub const VERSION_FORMAT: &str = "sieverk-version/1";

/// The formula of the source fingerprint. The name is part of what is hashed:
/// another formula is another name, never a changed old one.
pub const SOURCE_FINGERPRINT: &str = "sieverk-source-fingerprint/1";

/// The formula of the decision fingerprint (see `SOURCE_FINGERPRINT`).
pub const DECISION_FINGERPRINT: &str = "sieverk-decision-fingerprint/1";

/// The shape of a commit id: 40 lowercase hex digits.
pub const fn is_commit_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 40 {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if !(b.is_ascii_digit() || (b >= b'a' && b <= b'f')) {
            return false;
        }
        i += 1;
    }
    true
}

/// What the build stated in `SIEVERK_BUILD_COMMIT`. A value of another shape
/// than a commit id does not compile: a build either states its commit exactly
/// or states none, and never something in between.
const BUILD_COMMIT: Option<&str> = match option_env!("SIEVERK_BUILD_COMMIT") {
    None => None,
    Some(commit) => {
        assert!(
            is_commit_id(commit),
            "SIEVERK_BUILD_COMMIT must be exactly 40 lowercase hex digits"
        );
        Some(commit)
    }
};

/// The commit this binary was built from — only when the build was given one
/// in `SIEVERK_BUILD_COMMIT` at compile time. The engine never asks git and
/// never guesses: without the variable there is no commit to state, and the
/// document says `null`.
pub fn engine_commit() -> Option<&'static str> {
    BUILD_COMMIT
}

/// The engine's own statement of what it is: the output of `sieverk version`,
/// canonical JSON and one line feed. No clock, no path, no host.
pub fn version_bytes() -> Result<Vec<u8>, DecideError> {
    let mut bytes = canonical(&json!({
        "format": VERSION_FORMAT,
        "name": ENGINE_NAME,
        "version": env!("CARGO_PKG_VERSION"),
        "commit": engine_commit(),
        "decisions_format": DECISIONS_FORMAT,
        "fingerprints": {
            "source": SOURCE_FINGERPRINT,
            "decision": DECISION_FINGERPRINT,
        },
        "snapshot_schemas": crate::snapshot::SUPPORTED_SCHEMAS,
    }))?;
    bytes.push(b'\n');
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Fingerprints
// ---------------------------------------------------------------------------

/// What the source fingerprint is the SHA-256 of: the canonical form of the
/// formula's name and the row exactly as the snapshot carries it — every
/// member, also one the engine does not read.
pub fn source_fingerprint_preimage(row: &Value) -> Result<Vec<u8>, DecideError> {
    canonical(&json!({ "fingerprint": SOURCE_FINGERPRINT, "row": row }))
}

/// What the decision fingerprint is the SHA-256 of: the canonical form of the
/// formula's name, the row's key, the booking day and the five booking fields
/// of every line. Left out on purpose: engine, snapshot, masterdata, rule ids,
/// ruleset version and status, the text and the findings — the same booking
/// has the same fingerprint whatever produced it.
pub fn decision_fingerprint_preimage(
    source_key: &str,
    booking_date: &str,
    lines: &[Line],
) -> Result<Vec<u8>, DecideError> {
    let lines: Vec<Value> = lines
        .iter()
        .map(|l| {
            json!({
                "line_no": l.line_no,
                "account": l.account,
                "role": l.role,
                "debit": l.debit,
                "credit": l.credit,
            })
        })
        .collect();
    canonical(&json!({
        "fingerprint": DECISION_FINGERPRINT,
        "source_key": source_key,
        "booking_date": booking_date,
        "lines": lines,
    }))
}

/// The source rows of a snapshot, in the engine's case order (receipts first,
/// then income entries, each in snapshot order), with the row id each states.
fn source_rows(snapshot_raw: &[u8]) -> Option<Vec<(i64, Value)>> {
    let mut snapshot: Value = serde_json::from_slice(snapshot_raw).ok()?;
    let mut rows = Vec::new();
    for member in ["receipts", "income_entries"] {
        let Value::Array(items) = snapshot.get_mut(member)?.take() else {
            return None;
        };
        for item in items {
            let id = item.as_object()?.get("id")?.as_i64()?;
            rows.push((id, item));
        }
    }
    Some(rows)
}

// ---------------------------------------------------------------------------
// Stop codes
// ---------------------------------------------------------------------------

/// Why a source row has no decision. The first five are the engine's
/// exclusion reasons (`engine::Exclusion`), unchanged; the sixth is the SIE
/// writer's fiscal-period refusal, given per row instead of for the whole run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StopCode {
    BlockingFindings,
    ManualAutomation,
    EntityNotVatRegistered,
    VatBranchNotImplemented,
    RoundingNotImplemented,
    /// The booking day lies outside the snapshot's fiscal period (under the
    /// cash method: an income paid in another financial year). A year-end
    /// receivable is not implemented and is never guessed.
    BookingDateOutsideFiscalPeriod,
}

impl StopCode {
    pub const ALL: [StopCode; 6] = [
        Self::BlockingFindings,
        Self::ManualAutomation,
        Self::EntityNotVatRegistered,
        Self::VatBranchNotImplemented,
        Self::RoundingNotImplemented,
        Self::BookingDateOutsideFiscalPeriod,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlockingFindings => Exclusion::BlockingFindings.as_str(),
            Self::ManualAutomation => Exclusion::ManualAutomation.as_str(),
            Self::EntityNotVatRegistered => Exclusion::EntityNotVatRegistered.as_str(),
            Self::VatBranchNotImplemented => Exclusion::VatBranchNotImplemented.as_str(),
            Self::RoundingNotImplemented => Exclusion::RoundingNotImplemented.as_str(),
            Self::BookingDateOutsideFiscalPeriod => "BOOKING_DATE_OUTSIDE_FISCAL_PERIOD",
        }
    }
}

impl From<Exclusion> for StopCode {
    fn from(reason: Exclusion) -> Self {
        match reason {
            Exclusion::BlockingFindings => Self::BlockingFindings,
            Exclusion::ManualAutomation => Self::ManualAutomation,
            Exclusion::EntityNotVatRegistered => Self::EntityNotVatRegistered,
            Exclusion::VatBranchNotImplemented => Self::VatBranchNotImplemented,
            Exclusion::RoundingNotImplemented => Self::RoundingNotImplemented,
        }
    }
}

// ---------------------------------------------------------------------------
// The identity of the masterdata
// ---------------------------------------------------------------------------

/// One file of a masterdata root: its name and its exact bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterdataFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Why the files of a masterdata root could not be read for its identity.
/// Fixed texts: never a path or a file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterdataFilesError {
    RootUnreadable,
    NotARegularFile,
    NameNotPlain,
    FileUnreadable,
}

impl fmt::Display for MasterdataFilesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RootUnreadable => "the masterdata root cannot be read",
            Self::NotARegularFile => "the masterdata root holds something that is not a file",
            Self::NameNotPlain => "a file name in the masterdata root is not plain ASCII",
            Self::FileUnreadable => "a file in the masterdata root cannot be read",
        })
    }
}

impl std::error::Error for MasterdataFilesError {}

/// Printable ASCII without a space: what a line of the identity listing can
/// carry unambiguously.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic())
}

/// Every file directly in `root`, sorted by name, with its exact bytes.
/// Refused: a root that cannot be listed, an entry that is not a regular file
/// (a directory, a link), a name that is not plain ASCII, an unreadable file.
pub fn read_masterdata_files(root: &Path) -> Result<Vec<MasterdataFile>, MasterdataFilesError> {
    let entries = fs::read_dir(root).map_err(|_| MasterdataFilesError::RootUnreadable)?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| MasterdataFilesError::RootUnreadable)?;
        let kind = entry
            .file_type()
            .map_err(|_| MasterdataFilesError::RootUnreadable)?;
        if !kind.is_file() {
            return Err(MasterdataFilesError::NotARegularFile);
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| MasterdataFilesError::NameNotPlain)?;
        if !is_plain_name(&name) {
            return Err(MasterdataFilesError::NameNotPlain);
        }
        let bytes = fs::read(entry.path()).map_err(|_| MasterdataFilesError::FileUnreadable)?;
        files.push(MasterdataFile { name, bytes });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

/// The identity of a masterdata set: what its bytes are, not what its headers
/// say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterdataIdentity {
    /// SHA-256 of one line per file, sorted by file name:
    /// `<sha256 of the file's bytes>  <file name>\n` (what `sha256sum` prints).
    /// The same formula SkogsKvitto binds its masterdata with
    /// (`SIEVERK_MASTERDATA_SHA256`).
    pub sha256: String,
    pub file_count: usize,
}

/// Compute the identity of `files` (hashed by DuckDB, like every digest of
/// this crate). The files are sorted by name here; the caller's order is not
/// trusted.
pub fn masterdata_identity(
    workspace: &Workspace,
    files: &[MasterdataFile],
) -> Result<MasterdataIdentity, WorkspaceError> {
    let mut sorted: Vec<&MasterdataFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut listing = String::new();
    for file in sorted {
        listing.push_str(&workspace.sha256_hex(&file.bytes)?);
        listing.push_str("  ");
        listing.push_str(&file.name);
        listing.push('\n');
    }
    Ok(MasterdataIdentity {
        sha256: workspace.sha256_hex(listing.as_bytes())?,
        file_count: files.len(),
    })
}

// ---------------------------------------------------------------------------
// The document
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineIdentity {
    pub name: &'static str,
    /// The package version — a label, the same as `#PROGRAM` and the manifest.
    pub version: &'static str,
    /// See `engine_commit`. `null` when the build stated none.
    pub commit: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Period {
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotBlock {
    /// The canonical snapshot digest (without `generated_at`), as `export-sie`.
    pub sha256: String,
    pub fiscal_period: Period,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MasterdataBlock {
    pub sha256: String,
    pub file_count: usize,
    pub chart_id: String,
    pub chart_version: String,
    pub ruleset_version: String,
    /// `draft` or `approved`, exactly as the masterdata states it.
    pub ruleset_status: String,
    pub taxonomy_version: String,
    pub workbook_sha256: String,
    pub generator_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunBlock {
    /// The engine run's own digest — the `decision_sha256` of `export-sie`.
    pub decision_sha256: String,
}

/// The formulas of the two fingerprints every row carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FingerprintFormulas {
    pub source: &'static str,
    pub decision: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub rows: usize,
    pub decisions: usize,
    pub stops: usize,
    /// Every stop code with its count, zeros included.
    pub stops_by_code: BTreeMap<&'static str, usize>,
}

/// The selected counter-account row: its three key fields, never a composite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CounterRuleBlock {
    pub source: &'static str,
    pub key: String,
    pub bookkeeping_method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub line_no: i32,
    pub account: String,
    /// `expense`, `income`, `input_vat`, `output_vat`, `rounding`, `counter`.
    pub role: &'static str,
    /// Exact decimal strings with two decimals; exactly one side is not `0.00`.
    pub debit: String,
    pub credit: String,
    /// The snapshot field of the source row this line's amount is.
    pub amount_source: &'static str,
    /// `accounting_case`, `vat_rule`, `counter_rule` or `rounding_account`.
    pub rule_kind: &'static str,
    /// The rule's id in the masterdata; `null` where the masterdata gives the
    /// rule none (a counter row — see the decision's `counter_rule` — and the
    /// rounding account).
    pub rule_id: Option<String>,
    pub ruleset_version: String,
    pub ruleset_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    /// The engine's status: `Automatic` or `Conditional` (never `Manual`).
    pub status: &'static str,
    /// ISO date.
    pub booking_date: String,
    pub booking_date_rule: &'static str,
    /// The voucher text: the category or income type that matched the rule.
    pub text: Option<String>,
    pub rule_case_id: Option<String>,
    pub vat_rule_id: Option<String>,
    pub counter_rule: Option<CounterRuleBlock>,
    pub debit_total: String,
    pub credit_total: String,
    /// SHA-256 of `decision_fingerprint_preimage`: this row's key, the
    /// booking day and the lines.
    pub decision_fingerprint: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stop {
    pub code: &'static str,
    /// The day and rule that put the row outside the fiscal period; `null` for
    /// every other code (a row without a decision has no booking day).
    pub booking_date: Option<String>,
    pub booking_date_rule: Option<&'static str>,
}

/// One finding of the row: code and severity only — a finding's message can
/// quote the row and never enters the document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RowFinding {
    pub code: &'static str,
    pub severity: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub case_seq: i32,
    /// `receipt` or `income`.
    pub source: &'static str,
    /// `receipt:<id>` / `income:<id>`.
    pub source_key: String,
    /// SHA-256 of `source_fingerprint_preimage`: the row as the snapshot
    /// carries it. On every row, also a stop.
    pub source_fingerprint: String,
    /// `decision` or `stop`; exactly that one of the two members is not `null`.
    pub outcome: &'static str,
    pub findings: Vec<RowFinding>,
    pub decision: Option<Decision>,
    pub stop: Option<Stop>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Body {
    pub engine: EngineIdentity,
    pub fingerprints: FingerprintFormulas,
    pub snapshot: SnapshotBlock,
    pub masterdata: MasterdataBlock,
    pub run: RunBlock,
    pub summary: Summary,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Provenance {
    pub snapshot_sha256: String,
    pub masterdata_sha256: String,
    pub decision_sha256: String,
    /// SHA-256 of the canonical form of `body`.
    pub body_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecisionDocument {
    pub format: &'static str,
    pub body: Body,
    pub provenance: Provenance,
}

impl DecisionDocument {
    /// The document's bytes: canonical JSON (keys sorted, no whitespace,
    /// UTF-8 without ASCII escaping) and one line feed.
    pub fn to_bytes(&self) -> Result<Vec<u8>, DecideError> {
        let mut bytes = canonical(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

fn canonical<T: Serialize>(value: &T) -> Result<Vec<u8>, DecideError> {
    let value = serde_json::to_value(value).map_err(|_| DecideError::Serialise)?;
    canonical_json_bytes(&value).map_err(|_| DecideError::Serialise)
}

// ---------------------------------------------------------------------------
// Errors — a refusal of the whole document
// ---------------------------------------------------------------------------

/// Which part of a case differs from the persisted run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunField {
    Count,
    CaseSeq,
    SourceKey,
    Status,
    Lines,
    Findings,
}

/// What makes a decision unusable although the engine produced it. None of
/// these is reachable with the engine as it is; each is a fail-closed check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inconsistency {
    /// Neither a line-bearing non-Manual decision nor a Manual exclusion.
    SilentExclusion,
    /// A line carries an account that is not the account of the rule the
    /// decision names for its role.
    LineWithoutRule,
    /// A line's amount is not the source row's amount for its role.
    AmountNotFromSource,
    /// Debit and credit differ, or a line does not have exactly one side.
    NotBalanced,
    MoneyOverflow,
    /// A line's account is not in the chart, or has no name there.
    AccountNotInChart,
}

impl Inconsistency {
    fn as_str(self) -> &'static str {
        match self {
            Self::SilentExclusion => "neither a decision nor an explicit exclusion",
            Self::LineWithoutRule => "a line does not carry the account of its rule",
            Self::AmountNotFromSource => "a line amount is not an amount of the source row",
            Self::NotBalanced => "the lines do not balance",
            Self::MoneyOverflow => "amount arithmetic overflows i64",
            Self::AccountNotInChart => "a line account is not a named account of the chart",
        }
    }
}

#[derive(Debug)]
pub enum DecideError {
    Workspace(WorkspaceError),
    Engine(EngineError),
    /// Only a schema-3 decision run can be turned into a document.
    SchemaNotDecisions(i32),
    /// The export context was bound to another snapshot than this run.
    ContextNotBound,
    /// The snapshot bytes given for the source fingerprints are not the
    /// snapshot of this run, or their rows are not the run's rows.
    SnapshotNotTheRuns,
    /// The same scope as the SIE writer: sole traders only.
    UnsupportedEntityType(&'static str),
    /// The loaded masterdata is not the one the run names.
    MasterdataNotTheRuns {
        field: &'static str,
    },
    /// The in-memory re-derivation differs from the persisted run.
    RunMismatch {
        case_seq: i32,
        field: RunField,
    },
    Inconsistent {
        case_seq: i32,
        what: Inconsistency,
    },
    Serialise,
}

impl DecideError {
    /// The stable code of the refusal (see `docs/decisions-contract.md`).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Workspace(_) => "WORKSPACE_REFUSED",
            Self::Engine(_) => "ENGINE_REFUSED",
            Self::SchemaNotDecisions(_)
            | Self::ContextNotBound
            | Self::SnapshotNotTheRuns
            | Self::MasterdataNotTheRuns { .. }
            | Self::RunMismatch { .. } => "RUN_NOT_VERIFIED",
            Self::UnsupportedEntityType(_) => "UNSUPPORTED_ENTITY_TYPE",
            Self::Inconsistent { .. } => "DECISION_INCONSISTENT",
            Self::Serialise => "OUTPUT_REFUSED",
        }
    }
}

impl fmt::Display for DecideError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(e) => write!(f, "workspace: {e}"),
            Self::Engine(e) => write!(f, "engine: {e}"),
            Self::SchemaNotDecisions(schema) => write!(
                f,
                "decide: workspace schema {schema} holds no accounting decisions"
            ),
            Self::ContextNotBound => write!(
                f,
                "decide: the export context was not bound to this workspace's verified run"
            ),
            Self::SnapshotNotTheRuns => write!(
                f,
                "decide: the snapshot given for the source fingerprints is not this run's snapshot"
            ),
            Self::UnsupportedEntityType(t) => write!(
                f,
                "decide: decisions are supported only for sole traders (entity type {t})"
            ),
            Self::MasterdataNotTheRuns { field } => write!(
                f,
                "decide: masterdata does not match the run's provenance ({field})"
            ),
            Self::RunMismatch { case_seq, field } => write!(
                f,
                "decide: case {case_seq}: {} differs from the persisted run",
                match field {
                    RunField::Count => "the number of cases",
                    RunField::CaseSeq => "case_seq",
                    RunField::SourceKey => "source_key",
                    RunField::Status => "status",
                    RunField::Lines => "lines",
                    RunField::Findings => "findings",
                }
            ),
            Self::Inconsistent { case_seq, what } => {
                write!(f, "decide: case {case_seq}: {}", what.as_str())
            }
            Self::Serialise => write!(f, "decide: the document cannot be serialised"),
        }
    }
}

impl std::error::Error for DecideError {}

impl From<WorkspaceError> for DecideError {
    fn from(e: WorkspaceError) -> Self {
        Self::Workspace(e)
    }
}

impl From<EngineError> for DecideError {
    fn from(e: EngineError) -> Self {
        Self::Engine(e)
    }
}

// ---------------------------------------------------------------------------
// decide_document
// ---------------------------------------------------------------------------

fn iso(day: chrono::NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// Which amount of the source row a line of `role` must carry, and on which
/// side: the snapshot field's name, the amount, and whether it is a debit.
/// This is the line construction of `engine::decide_cases` read backwards —
/// a check, not a second rule.
fn source_amount(facts: &SourceFacts, role: LineRole, line: &ProposedLine) -> Option<&'static str> {
    let is = |debit: Ore, credit: Ore| line.debit == debit && line.credit == credit;
    match (facts, role) {
        (SourceFacts::Receipt { net, .. }, LineRole::Expense) => {
            is(*net, Ore(0)).then_some("net_amount")
        }
        (SourceFacts::Receipt { vat, .. }, LineRole::InputVat) => {
            is(*vat, Ore(0)).then_some("vat_amount")
        }
        (SourceFacts::Receipt { total, .. }, LineRole::Counter) => {
            is(Ore(0), *total).then_some("total_amount")
        }
        (SourceFacts::Receipt { rounding, .. }, LineRole::Rounding) => {
            let signed = line.debit.0.checked_sub(line.credit.0)?;
            (signed == rounding.0 && rounding.0 != 0 && (line.debit.0 == 0 || line.credit.0 == 0))
                .then_some("rounding_amount")
        }
        (SourceFacts::Income { inc_vat, .. }, LineRole::Counter) => {
            is(*inc_vat, Ore(0)).then_some("amount_inc_vat")
        }
        (SourceFacts::Income { ex_vat, .. }, LineRole::Income) => {
            is(Ore(0), *ex_vat).then_some("amount_ex_vat")
        }
        (SourceFacts::Income { vat, .. }, LineRole::OutputVat) => {
            is(Ore(0), *vat).then_some("vat_amount")
        }
        _ => None,
    }
}

/// The masterdata rule a line of `role` comes from — kind and id — provided
/// the rule the decision names really carries the line's account.
fn rule_of(
    decision: &AccountingDecision,
    line: &ProposedLine,
    masterdata: &Masterdata,
) -> Option<(&'static str, Option<String>)> {
    let account = Some(line.account.as_str());
    match line.role {
        LineRole::Expense | LineRole::Income => {
            let id = decision.rule_case_id.as_deref()?;
            let rule = masterdata.ruleset.cases.iter().find(|c| c.case_id == id)?;
            (rule.account.as_deref() == account).then(|| ("accounting_case", Some(id.to_string())))
        }
        LineRole::InputVat | LineRole::OutputVat => {
            let id = decision.vat_rule_id.as_deref()?;
            let rule = masterdata.vat.rules.iter().find(|r| r.id == id)?;
            (Some(rule.vat_account.as_str()) == account).then(|| ("vat_rule", Some(id.to_string())))
        }
        LineRole::Counter => {
            let named = decision.counter_rule.as_ref()?;
            masterdata
                .counter
                .rows
                .iter()
                .any(|r| {
                    r.source == named.source.key_prefix()
                        && r.key == named.key
                        && r.bookkeeping_method == named.bookkeeping_method
                        && r.account.as_deref() == account
                })
                .then_some(("counter_rule", None))
        }
        LineRole::Rounding => (masterdata.counter.rounding_account.as_deref() == account)
            .then_some(("rounding_account", None)),
    }
}

fn build_decision(
    workspace: &Workspace,
    case: &EngineCase,
    persisted: &PersistedCase,
    decision: &AccountingDecision,
    booking_date: String,
    booking_date_rule: &'static str,
    masterdata: &Masterdata,
) -> Result<Decision, DecideError> {
    let refuse = |what| DecideError::Inconsistent {
        case_seq: case.case_seq,
        what,
    };
    let (mut debit_total, mut credit_total) = (0i64, 0i64);
    let mut lines = Vec::with_capacity(decision.lines.len());
    for line in &decision.lines {
        let one_side =
            (line.debit.0 > 0 && line.credit.0 == 0) || (line.debit.0 == 0 && line.credit.0 > 0);
        if !one_side {
            return Err(refuse(Inconsistency::NotBalanced));
        }
        debit_total = debit_total
            .checked_add(line.debit.0)
            .ok_or_else(|| refuse(Inconsistency::MoneyOverflow))?;
        credit_total = credit_total
            .checked_add(line.credit.0)
            .ok_or_else(|| refuse(Inconsistency::MoneyOverflow))?;
        let named = masterdata
            .chart
            .account(&line.account)
            .is_some_and(|a| !a.name.trim().is_empty());
        if !named {
            return Err(refuse(Inconsistency::AccountNotInChart));
        }
        let amount_source = source_amount(&case.facts, line.role, line)
            .ok_or_else(|| refuse(Inconsistency::AmountNotFromSource))?;
        let (rule_kind, rule_id) = rule_of(decision, line, masterdata)
            .ok_or_else(|| refuse(Inconsistency::LineWithoutRule))?;
        lines.push(Line {
            line_no: line.line_no,
            account: line.account.clone(),
            role: line.role.as_str(),
            debit: line.debit.to_string(),
            credit: line.credit.to_string(),
            amount_source,
            rule_kind,
            rule_id,
            ruleset_version: masterdata.ruleset.ruleset_version.clone(),
            ruleset_status: masterdata.ruleset.review_status.clone(),
        });
    }
    if debit_total != credit_total {
        return Err(refuse(Inconsistency::NotBalanced));
    }
    let decision_fingerprint = workspace.sha256_hex(&decision_fingerprint_preimage(
        &case.source_key,
        &booking_date,
        &lines,
    )?)?;
    Ok(Decision {
        status: decision.status.as_str(),
        booking_date,
        booking_date_rule,
        text: persisted.subject.clone(),
        rule_case_id: decision.rule_case_id.clone(),
        vat_rule_id: decision.vat_rule_id.clone(),
        counter_rule: decision.counter_rule.as_ref().map(|r| CounterRuleBlock {
            source: r.source.key_prefix(),
            key: r.key.clone(),
            bookkeeping_method: r.bookkeeping_method.clone(),
        }),
        debit_total: Ore(debit_total).to_string(),
        credit_total: Ore(credit_total).to_string(),
        decision_fingerprint,
        lines,
    })
}

/// Build the decision document of `workspace`'s verified schema-3 run.
///
/// A pure function of its inputs: the workspace (one ingested snapshot and one
/// engine run), the masterdata the run was made with, the export context bound
/// to that run, the identity of the masterdata's files, and the bytes of the
/// snapshot that was ingested (for the source fingerprints). No clock, no
/// path, no environment; the same inputs give the same document, byte for byte.
///
/// Order of authority: schema 3 → `verify_run()` → the context belongs to this
/// run → the snapshot bytes are this run's snapshot → sole trader → the run's
/// provenance equals the loaded masterdata → the decisions are re-derived and
/// must equal the persisted run → every row is the snapshot row with its id →
/// every row becomes a decision or a stop. Any failure returns an error and no
/// document.
pub fn decide_document(
    workspace: &Workspace,
    masterdata: &Masterdata,
    context: &VerifiedExportContext,
    identity: &MasterdataIdentity,
    snapshot_raw: &[u8],
) -> Result<DecisionDocument, DecideError> {
    // 1. Only a verified schema-3 run, and only with its own context.
    let schema = workspace.schema_version()?;
    if schema != WORKSPACE_SCHEMA_DECISIONS {
        return Err(DecideError::SchemaNotDecisions(schema));
    }
    let run = workspace.verify_run()?;
    if context.snapshot_sha256() != run.provenance.snapshot_sha256
        || workspace.snapshot_sha256()? != run.provenance.snapshot_sha256
    {
        return Err(DecideError::ContextNotBound);
    }
    // The rows the source fingerprints are taken from are the rows of the
    // snapshot this run was made from: the same digest, or nothing.
    if workspace.snapshot_digest(snapshot_raw)? != run.provenance.snapshot_sha256 {
        return Err(DecideError::SnapshotNotTheRuns);
    }
    let sources = source_rows(snapshot_raw).ok_or(DecideError::SnapshotNotTheRuns)?;
    // 2. The SIE writer's scope and provenance gates, unchanged.
    if context.entity_type() != EntityType::SoleTrader {
        return Err(DecideError::UnsupportedEntityType(
            context.entity_type().as_str(),
        ));
    }
    check_provenance(&run, masterdata).map_err(|e| DecideError::MasterdataNotTheRuns {
        field: match e {
            SieWriteError::ChartProvenanceMismatch { field, .. } => field,
            _ => "provenance",
        },
    })?;

    // 3. Re-derive the decisions in memory and require the persisted run.
    let persisted = workspace.read_cases()?;
    let findings = workspace.read_findings()?;
    let lines = workspace.read_decision_lines()?;
    let entity = workspace.read_entity()?;
    let cases = project_cases(workspace)?;
    let assessments = assess_cases(&cases, &entity, masterdata)?;
    let decisions = decide_cases(&cases, &assessments, &entity, masterdata)?;
    if cases.len() != persisted.len()
        || decisions.len() != persisted.len()
        || sources.len() != persisted.len()
    {
        return Err(DecideError::RunMismatch {
            case_seq: 0,
            field: RunField::Count,
        });
    }

    let method = context.bookkeeping_method();
    let period = context.fiscal_period();
    let mut rows = Vec::with_capacity(cases.len());
    let mut stops_by_code: BTreeMap<&'static str, usize> =
        StopCode::ALL.iter().map(|c| (c.as_str(), 0)).collect();
    let mut decided = 0usize;
    for (((case, decision), p), (source_id, source_row)) in
        cases.iter().zip(&decisions).zip(&persisted).zip(&sources)
    {
        let seq = case.case_seq;
        let mismatch = |field| DecideError::RunMismatch {
            case_seq: seq,
            field,
        };
        if decision.case_seq != seq || p.case_seq != seq {
            return Err(mismatch(RunField::CaseSeq));
        }
        if p.source_key != case.source_key || p.source != case.source.key_prefix() {
            return Err(mismatch(RunField::SourceKey));
        }
        // The snapshot row at this position is this case's row.
        if *source_id != case.row_id {
            return Err(mismatch(RunField::SourceKey));
        }
        let source_fingerprint = workspace.sha256_hex(&source_fingerprint_preimage(source_row)?)?;
        if p.status != decision.status.as_str() {
            return Err(mismatch(RunField::Status));
        }
        let mine: Vec<_> = lines.iter().filter(|l| l.case_seq == seq).collect();
        let same_lines = mine.len() == decision.lines.len()
            && mine.iter().zip(&decision.lines).all(|(l, d)| {
                l.line_no == d.line_no
                    && l.account == d.account
                    && l.role == d.role.as_str()
                    && l.debit == d.debit
                    && l.credit == d.credit
            });
        if !same_lines {
            return Err(mismatch(RunField::Lines));
        }
        let theirs: Vec<_> = findings.iter().filter(|f| f.case_seq == seq).collect();
        let same_findings = theirs.len() == decision.findings.len()
            && theirs.iter().zip(&decision.findings).all(|(p, d)| {
                p.finding_no == d.finding_no
                    && p.code == d.code.as_str()
                    && p.severity == d.severity.as_str()
            });
        if !same_findings {
            return Err(mismatch(RunField::Findings));
        }

        // 4. A decision or a stop — the same split as the SIE writer and the
        //    completeness report, plus the writer's period test per row.
        let (outcome, built, stop) = match (decision.lines.is_empty(), decision.exclusion) {
            (false, None) if decision.status != DecisionStatus::Manual => {
                let (day, rule) = booking_day(p, method);
                if outside_fiscal_period(day, period) {
                    let stop = Stop {
                        code: StopCode::BookingDateOutsideFiscalPeriod.as_str(),
                        booking_date: Some(iso(day)),
                        booking_date_rule: Some(rule.as_str()),
                    };
                    ("stop", None, Some(stop))
                } else {
                    let built = build_decision(
                        workspace,
                        case,
                        p,
                        decision,
                        iso(day),
                        rule.as_str(),
                        masterdata,
                    )?;
                    ("decision", Some(built), None)
                }
            }
            (true, Some(reason)) if decision.status == DecisionStatus::Manual => {
                let stop = Stop {
                    code: StopCode::from(reason).as_str(),
                    booking_date: None,
                    booking_date_rule: None,
                };
                ("stop", None, Some(stop))
            }
            _ => {
                return Err(DecideError::Inconsistent {
                    case_seq: seq,
                    what: Inconsistency::SilentExclusion,
                })
            }
        };
        match &stop {
            Some(s) => *stops_by_code.entry(s.code).or_insert(0) += 1,
            None => decided += 1,
        }
        rows.push(Row {
            case_seq: seq,
            source: match case.source {
                CaseSource::Receipt => "receipt",
                CaseSource::Income => "income",
            },
            source_key: case.source_key.clone(),
            source_fingerprint,
            outcome,
            findings: decision
                .findings
                .iter()
                .map(|f| RowFinding {
                    code: f.code.as_str(),
                    severity: f.severity.as_str(),
                })
                .collect(),
            decision: built,
            stop,
        });
    }

    let p = &run.provenance;
    let body = Body {
        engine: EngineIdentity {
            name: ENGINE_NAME,
            version: env!("CARGO_PKG_VERSION"),
            commit: engine_commit(),
        },
        fingerprints: FingerprintFormulas {
            source: SOURCE_FINGERPRINT,
            decision: DECISION_FINGERPRINT,
        },
        snapshot: SnapshotBlock {
            sha256: p.snapshot_sha256.clone(),
            fiscal_period: Period {
                start: iso(period.start),
                end: iso(period.end),
            },
        },
        masterdata: MasterdataBlock {
            sha256: identity.sha256.clone(),
            file_count: identity.file_count,
            chart_id: p.chart_id.clone(),
            chart_version: p.chart_version.clone(),
            ruleset_version: p.ruleset_version.clone(),
            ruleset_status: p.ruleset_status.clone(),
            taxonomy_version: p.taxonomy_version.clone(),
            workbook_sha256: p.workbook_sha256.clone(),
            generator_version: p.generator_version.clone(),
        },
        run: RunBlock {
            decision_sha256: run.decision_sha256.clone(),
        },
        summary: Summary {
            rows: rows.len(),
            decisions: decided,
            stops: rows.len() - decided,
            stops_by_code,
        },
        rows,
    };
    let body_sha256 = workspace.sha256_hex(&canonical(&body)?)?;
    Ok(DecisionDocument {
        format: DECISIONS_FORMAT,
        provenance: Provenance {
            snapshot_sha256: body.snapshot.sha256.clone(),
            masterdata_sha256: body.masterdata.sha256.clone(),
            decision_sha256: body.run.decision_sha256.clone(),
            body_sha256,
        },
        body,
    })
}
