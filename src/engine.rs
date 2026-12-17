//! Accounting engine, Slice 1 (SV-03): case projection + structural assessment.
//!
//! Locked by `SV-03-prespec-report-rev2_1.md` + `SV-03-slice1-final-design-lock.md`.
//! Two public functions and nothing else:
//!
//! * `project_cases(&Workspace)` — typed DuckDB readback → one `EngineCase` per
//!   receipt (in `selector_position` order) then per income entry (in
//!   `snapshot_position` order). Source facts are copied, never normalised;
//!   canonical source keys are derived for schema-1.0 rows and verified for
//!   1.1 rows; property references and the copied money invariants are checked.
//! * `assess_cases(&[EngineCase], &EntityContext, &Masterdata)` — structural
//!   lookups against already-loaded masterdata only: default rule case,
//!   receipt counter row, legacy triggers, missing evidence, proposal guard,
//!   status ceiling. Zero accounting lines. No VAT findings (E1 is not
//!   IMPLEMENTABLE). No E1–E6. No persistence, no CLI, no SIE.
//!
//! Slice 2 adds `run_engine`: the same projection + assessment, mapped
//! losslessly to the workspace's persisted rows and written through
//! `Workspace::persist_run` (one transaction).
//!
//! Slice 3 (first receipt-line sub-slice, FINAL implementation lock 2026-09-09)
//! adds `decide_cases`: for receipts with `rounding == 0`, a VAT-registered
//! entity, a usable rule case with an ingående/full/single-rate VAT rule and a
//! counter account, E1 verifies the source VAT with strict half-up integer
//! arithmetic (Formula B) and E2 proposes exactly three lines — expense D net,
//! input VAT D source vat, counter K total. Every ineligible branch emits zero
//! lines: the branches the lock names as Manual (non-registered entity,
//! `ingen`/non-ingående/zero-rate VAT rules) become Manual; VAT automation
//! that is genuinely unresolved or mathematically mismatched gets its Blocking
//! finding and becomes Manual; the E3-deferred non-zero-rounding path keeps
//! its structural status. No branch beyond the lock is invented. Rounding
//! lines, E3–E6 and voucher identity are not implemented.
//!
//! SIE-INCOME-01 (rev 1) adds income lines on the same principles: the
//! income counter row is keyed `betald`/`obetald` by `payment_date`
//! (D-INC, `workspace::income_counter_key`), an utgående/full/single-rate
//! VAT rule is verified with Formula B on `ex_vat`, and exactly three lines
//! are proposed — counter D inc_vat, income K ex_vat, output VAT K vat.
//! Every other income outcome is Manual: with a Blocking finding, or one of
//! the documented no-finding branches (non-registered entity, non-utgående /
//! zero-rate rule). An income case never leaves the engine non-Manual
//! without lines.
//!
//! Money stays `Ore(i64)`; every check uses checked i64 arithmetic. Nothing
//! here ever reads the snapshot JSON again.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use chrono::NaiveDate;

use crate::money::Ore;
use crate::ruleset::{
    amount_bound, AccountingCase as RuleCase, CounterRule, Masterdata, Requirement, VatRule,
    VAT_FORM_GROSS_ORE,
};
use crate::workspace::{
    income_counter_key, EngineState, EntityContext, PersistedCase, PersistedFinding, PersistedLine,
    RunMeta, RunProvenance, Workspace, WorkspaceError, WORKSPACE_SCHEMA,
};

// ---------------------------------------------------------------------------
// Domain types (locked shape)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseSource {
    Receipt,
    Income,
}

impl CaseSource {
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::Receipt => "receipt",
            Self::Income => "income",
        }
    }
}

/// The four category-context flags, copied exactly from the receipt row.
/// Schema-1.0 receipts and every income row carry `None` — never `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaseContext {
    pub requires_business_share: Option<bool>,
    pub investment_risk: Option<bool>,
    pub vat_check: Option<bool>,
    pub sensitive: Option<bool>,
}

/// Source-faithful facts. A receipt and an income entry have different
/// shapes and keep them; nothing is mapped across sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFacts {
    Receipt {
        total: Ore,
        vat: Ore,
        rounding: Ore,
        net: Ore,
        payment_method: Option<String>,
        entry_type: String,
        area: String,
        has_image: bool,
        /// Snapshot 1.3; `None` = the question was never asked.
        business_use: Option<String>,
        /// Snapshot 1.3: the named answers, canonical JSON; `None` = none.
        confirmed_facts: Option<String>,
        /// Snapshot 1.4: the day a paid invoice was paid; `None` = not stated.
        payment_date: Option<NaiveDate>,
        /// Snapshot 1.5: the document's VAT per rate; empty = one rate.
        vat_parts: Vec<crate::snapshot::VatPart>,
    },
    Income {
        ex_vat: Ore,
        vat: Ore,
        inc_vat: Ore,
        payment_date: Option<NaiveDate>,
        income_type: String,
        document_count: i32,
        /// Snapshot 1.3; `None` = unpaid, or never stated.
        payment_destination: Option<String>,
        /// Snapshot 1.3: the named answers, canonical JSON; `None` = none.
        confirmed_facts: Option<String>,
    },
}

/// One workspace row, in contract order. (`ruleset::AccountingCase` is the
/// masterdata *rule* case; this is the per-row instance.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineCase {
    pub case_seq: i32,
    pub source: CaseSource,
    /// Canonical `receipt:<id>` / `income:<id>`.
    pub source_key: String,
    pub row_id: i64,
    pub property_id: i64,
    /// Receipts only; copied, never renumbered, never a sort key.
    pub ordinal_number: Option<i32>,
    /// Row date, untransformed (E5 input; unused in Slice 1).
    pub date: NaiveDate,
    /// receipt.category / Some(income_type).
    pub subject: Option<String>,
    pub context: CaseContext,
    pub facts: SourceFacts,
    /// Whether the snapshot is of a schema that states confirmed facts
    /// (`snapshot::states_confirmed_facts`). It decides how a missing answer
    /// is read, never what an answer is.
    pub states_confirmed_facts: bool,
}

/// The locked lifecycle. Confidence order: Automatic > Conditional > Manual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionStatus {
    Automatic,
    Conditional,
    Manual,
}

impl DecisionStatus {
    fn confidence(self) -> u8 {
        match self {
            Self::Automatic => 2,
            Self::Conditional => 1,
            Self::Manual => 0,
        }
    }

    /// The less confident of two statuses. Confidence is never raised.
    pub fn least(self, other: Self) -> Self {
        if other.confidence() < self.confidence() {
            other
        } else {
            self
        }
    }

    fn from_automation(text: &str) -> Option<Self> {
        match text {
            "Automatic" => Some(Self::Automatic),
            "Conditional" => Some(Self::Conditional),
            "Manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// Exact structural reference to the selected counter-account row — never a
/// composite string. Preserved even when the row has no account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterRuleRef {
    pub source: CaseSource,
    pub key: String,
    pub bookkeeping_method: Option<String>,
}

/// The seven-code contract. Declaration order is the fixed sort rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingCode {
    UnresolvedVat,
    UnresolvedCounterAccount,
    UnmappedCategory,
    LegacyIncomeReceipt,
    UnspecifiedTimberSale,
    VatMismatch,
    MissingEvidence,
}

impl FindingCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnresolvedVat => "UNRESOLVED_VAT",
            Self::UnresolvedCounterAccount => "UNRESOLVED_COUNTER_ACCOUNT",
            Self::UnmappedCategory => "UNMAPPED_CATEGORY",
            Self::LegacyIncomeReceipt => "LEGACY_INCOME_RECEIPT",
            Self::UnspecifiedTimberSale => "UNSPECIFIED_TIMBER_SALE",
            Self::VatMismatch => "VAT_MISMATCH",
            Self::MissingEvidence => "MISSING_EVIDENCE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Blocking,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Blocking => "blocking",
        }
    }
}

impl DecisionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Conditional => "Conditional",
            Self::Manual => "Manual",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Dense 0..n-1, assigned after sorting by `FindingCode` rank.
    pub finding_no: i32,
    pub code: FindingCode,
    pub severity: Severity,
    /// Deterministic text; no timestamps; no personal data beyond source_key.
    pub message: String,
    pub question: Option<String>,
}

/// Slice 1 output: structural assessment only. No lines exist in this slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseAssessment {
    pub case_seq: i32,
    /// Matched default rule case. May be `Some` together with
    /// `UNMAPPED_CATEGORY` (a default case without an account).
    pub rule_case_id: Option<String>,
    /// Preserved id only — no VAT finding is derived in Slice 1.
    pub vat_rule_id: Option<String>,
    /// The single matching counter row (receipts by payment_method, income by
    /// `income_counter_key(payment_date)` since SIE-INCOME-01).
    pub counter_rule: Option<CounterRuleRef>,
    pub status_ceiling: DecisionStatus,
    pub findings: Vec<Finding>,
}

#[derive(Debug)]
pub enum EngineError {
    Workspace(WorkspaceError),
    InvalidSourceKey {
        case_seq: i32,
        found: String,
        expected: String,
    },
    MissingProperty {
        case_seq: i32,
        property_id: i64,
    },
    MoneyInvariant {
        case_seq: i32,
        detail: String,
    },
    AmbiguousCounterRule {
        case_seq: i32,
        key: String,
        candidates: usize,
    },
    /// More than one specific rule case has every requirement confirmed.
    AmbiguousRuleCase {
        case_seq: i32,
        subject: String,
        candidates: usize,
    },
    ProposalGuard {
        case_seq: i32,
        account: String,
        reason: String,
    },
    /// Masterdata carries a value the loader should already have refused
    /// (e.g. an unknown automation) — fail closed, never guess.
    Masterdata {
        case_seq: i32,
        detail: String,
    },
    /// The workspace's taxonomy version (schema 1.1) differs from the
    /// ruleset's — assessing against the wrong taxonomy is refused.
    TaxonomyMismatch {
        entity_version: String,
        ruleset_version: String,
    },
    /// SIE-COMPLETE-01: a decision would leave a case with zero lines without
    /// being Manual — a silent exclusion. Never persisted, never exported.
    SilentExclusion {
        case_seq: i32,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(e) => write!(f, "workspace: {e}"),
            Self::InvalidSourceKey {
                case_seq,
                found,
                expected,
            } => write!(
                f,
                "case {case_seq}: source_key {found:?} is not the canonical {expected:?}"
            ),
            Self::MissingProperty {
                case_seq,
                property_id,
            } => write!(f, "case {case_seq}: property {property_id} is not in the workspace"),
            Self::MoneyInvariant { case_seq, detail } => {
                write!(f, "case {case_seq}: money invariant failed: {detail}")
            }
            Self::AmbiguousCounterRule {
                case_seq,
                key,
                candidates,
            } => write!(
                f,
                "case {case_seq}: {candidates} counter rules match payment_method {key:?}; refusing to choose"
            ),
            Self::AmbiguousRuleCase {
                case_seq,
                subject,
                candidates,
            } => write!(
                f,
                "case {case_seq}: {candidates} rule cases for {subject:?} have every requirement confirmed; refusing to choose"
            ),
            Self::ProposalGuard {
                case_seq,
                account,
                reason,
            } => write!(f, "case {case_seq}: account {account} may not be proposed: {reason}"),
            Self::Masterdata { case_seq, detail } => {
                write!(f, "case {case_seq}: masterdata: {detail}")
            }
            Self::TaxonomyMismatch {
                entity_version,
                ruleset_version,
            } => write!(
                f,
                "workspace taxonomy {entity_version} does not match ruleset taxonomy {ruleset_version}"
            ),
            Self::SilentExclusion { case_seq } => write!(
                f,
                "case {case_seq}: zero lines without a Manual status would be a silent exclusion; refusing"
            ),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<WorkspaceError> for EngineError {
    fn from(e: WorkspaceError) -> Self {
        Self::Workspace(e)
    }
}

// ---------------------------------------------------------------------------
// project_cases
// ---------------------------------------------------------------------------

fn canonical_key(source: CaseSource, row_id: i64) -> String {
    format!("{}:{row_id}", source.key_prefix())
}

fn verify_key(
    case_seq: i32,
    source: CaseSource,
    row_id: i64,
    stored: Option<&str>,
) -> Result<String, EngineError> {
    let expected = canonical_key(source, row_id);
    match stored {
        None => Ok(expected),
        Some(found) if found == expected => Ok(expected),
        Some(found) => Err(EngineError::InvalidSourceKey {
            case_seq,
            found: found.to_string(),
            expected,
        }),
    }
}

fn checked_sum(case_seq: i32, parts: &[i64], label: &str) -> Result<i64, EngineError> {
    parts.iter().try_fold(0i64, |acc, p| {
        acc.checked_add(*p)
            .ok_or_else(|| EngineError::MoneyInvariant {
                case_seq,
                detail: format!("{label}: i64 overflow"),
            })
    })
}

/// Typed DuckDB readback → `EngineCase`s in contract order. Reads nothing but
/// the workspace; the snapshot JSON is never opened.
pub fn project_cases(workspace: &Workspace) -> Result<Vec<EngineCase>, EngineError> {
    workspace.read_meta()?; // requires exactly one ingested snapshot
    let properties: HashSet<i64> = workspace
        .read_properties()?
        .into_iter()
        .map(|p| p.property_id)
        .collect();
    let receipts = workspace.read_receipts()?;
    let incomes = workspace.read_income_entries()?;
    let states_confirmed_facts =
        crate::snapshot::states_confirmed_facts(&workspace.read_meta()?.schema_version);

    let mut cases = Vec::with_capacity(receipts.len() + incomes.len());
    let mut case_seq: i32 = 0;

    for r in receipts {
        let source_key = verify_key(case_seq, CaseSource::Receipt, r.id, r.source_key.as_deref())?;
        if !properties.contains(&r.property_id) {
            return Err(EngineError::MissingProperty {
                case_seq,
                property_id: r.property_id,
            });
        }
        let sum = checked_sum(
            case_seq,
            &[r.net.0, r.vat.0, r.rounding.0],
            "net + vat + rounding",
        )?;
        if sum != r.total.0 {
            return Err(EngineError::MoneyInvariant {
                case_seq,
                detail: format!(
                    "net {} + vat {} + rounding {} != total {} (öre)",
                    r.net.0, r.vat.0, r.rounding.0, r.total.0
                ),
            });
        }
        cases.push(EngineCase {
            case_seq,
            source: CaseSource::Receipt,
            source_key,
            row_id: r.id,
            property_id: r.property_id,
            ordinal_number: r.ordinal_number,
            date: r.date,
            subject: r.category.clone(),
            context: CaseContext {
                requires_business_share: r.requires_business_share,
                investment_risk: r.investment_risk,
                vat_check: r.vat_check,
                sensitive: r.sensitive,
            },
            facts: SourceFacts::Receipt {
                total: r.total,
                vat: r.vat,
                rounding: r.rounding,
                net: r.net,
                payment_method: r.payment_method.clone(),
                entry_type: r.entry_type.clone(),
                area: r.area.clone(),
                has_image: r.has_image,
                business_use: r.business_use.clone(),
                confirmed_facts: r.confirmed_facts.clone(),
                payment_date: r.payment_date,
                vat_parts: r.parts()?,
            },
            states_confirmed_facts,
        });
        case_seq += 1;
    }

    for e in incomes {
        let source_key = verify_key(case_seq, CaseSource::Income, e.id, e.source_key.as_deref())?;
        if !properties.contains(&e.property_id) {
            return Err(EngineError::MissingProperty {
                case_seq,
                property_id: e.property_id,
            });
        }
        let sum = checked_sum(case_seq, &[e.ex_vat.0, e.vat.0], "ex_vat + vat")?;
        if sum != e.inc_vat.0 {
            return Err(EngineError::MoneyInvariant {
                case_seq,
                detail: format!(
                    "ex_vat {} + vat {} != inc_vat {} (öre)",
                    e.ex_vat.0, e.vat.0, e.inc_vat.0
                ),
            });
        }
        cases.push(EngineCase {
            case_seq,
            source: CaseSource::Income,
            source_key,
            row_id: e.id,
            property_id: e.property_id,
            ordinal_number: None,
            date: e.date,
            subject: Some(e.income_type.clone()),
            context: CaseContext::default(),
            facts: SourceFacts::Income {
                ex_vat: e.ex_vat,
                vat: e.vat,
                inc_vat: e.inc_vat,
                payment_date: e.payment_date,
                income_type: e.income_type.clone(),
                document_count: e.document_count,
                payment_destination: e.payment_destination.clone(),
                confirmed_facts: e.confirmed_facts.clone(),
            },
            states_confirmed_facts,
        });
        case_seq += 1;
    }

    Ok(cases)
}

// ---------------------------------------------------------------------------
// assess_cases
// ---------------------------------------------------------------------------

fn automation(case_seq: i32, text: &str) -> Result<DecisionStatus, EngineError> {
    DecisionStatus::from_automation(text).ok_or_else(|| EngineError::Masterdata {
        case_seq,
        detail: format!("unknown automation {text:?}"),
    })
}

/// The proposal guard (mastermatris v1.1 §2.4, M3): applied only to an
/// account that masterdata would let the engine propose (its automation is
/// Automatic or Conditional). Manual references are never proposals.
fn proposal_guard(
    case_seq: i32,
    account: &str,
    status: DecisionStatus,
    entity: &EntityContext,
    masterdata: &Masterdata,
) -> Result<(), EngineError> {
    if status == DecisionStatus::Manual {
        return Ok(());
    }
    let reject = |reason: &str| EngineError::ProposalGuard {
        case_seq,
        account: account.to_string(),
        reason: reason.to_string(),
    };
    let acc = masterdata
        .chart
        .account(account)
        .ok_or_else(|| reject("not in the chart"))?;
    if !acc.roles.active {
        return Err(reject("inactive"));
    }
    if !acc.roles.engine_proposable {
        return Err(reject("not engine_proposable"));
    }
    let groups_ok = acc.roles.business_groups.is_empty()
        || acc
            .roles
            .business_groups
            .iter()
            .any(|g| entity.operations.iter().any(|o| o == g));
    if !groups_ok {
        return Err(reject("business_groups do not intersect entity.operations"));
    }
    Ok(())
}

fn finding(
    code: FindingCode,
    severity: Severity,
    message: String,
    question: Option<String>,
) -> Finding {
    Finding {
        finding_no: -1, // assigned after sorting
        code,
        severity,
        message,
        question,
    }
}

fn default_rule_case<'a>(case: &EngineCase, masterdata: &'a Masterdata) -> Option<&'a RuleCase> {
    match (case.source, case.subject.as_deref()) {
        (CaseSource::Receipt, Some(category)) => masterdata.default_case_for_category(category),
        (CaseSource::Income, Some(income_type)) => {
            masterdata.default_case_for_income_type(income_type)
        }
        (_, None) => None,
    }
}

// ---------------------------------------------------------------------------
// CONDITIONAL-RULES-01 — confirmed facts, and the rule case they select
// ---------------------------------------------------------------------------

/// Fact names a rule case may require. A name outside what `row_facts`
/// returns is a fact the snapshot does not carry: it is never confirmed, and
/// a case that requires it is never posted.
pub const FACT_PAYMENT_METHOD: &str = "payment_method";
pub const FACT_PAID: &str = "paid";
pub const FACT_BUSINESS_USE: &str = "business_use";
pub const FACT_PAYMENT_DESTINATION: &str = "payment_destination";
pub use crate::ruleset::{FACT_NET_AMOUNT, FACT_TOTAL_AMOUNT};
/// The value of `business_use` that says the whole expense is the business's.
/// The fact decides whether a row may be posted at all; it is never a VAT
/// deduction share, and no split is ever computed from it.
pub const BUSINESS_USE_FULL: &str = "full";

/// What the row itself states, as `fact → value`. Only facts the snapshot
/// carries appear: a receipt's payment method and business use, whether an
/// income has a payment date, and where a paid income went. A fact the user
/// was never asked for is absent — nothing is inferred, no default filled in.
pub fn row_facts(case: &EngineCase) -> BTreeMap<String, String> {
    // The named answers first, so that a field of the row always wins over a
    // name that restates it (the snapshot refuses such a name to begin with).
    // Text that is not the map the engine itself wrote confirms nothing.
    let named = match &case.facts {
        SourceFacts::Receipt {
            confirmed_facts, ..
        }
        | SourceFacts::Income {
            confirmed_facts, ..
        } => confirmed_facts,
    };
    let mut facts: BTreeMap<String, String> = named
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    match &case.facts {
        SourceFacts::Receipt {
            payment_method,
            business_use,
            ..
        } => {
            facts.remove(FACT_PAYMENT_METHOD);
            facts.remove(FACT_BUSINESS_USE);
            if let Some(method) = payment_method {
                facts.insert(FACT_PAYMENT_METHOD.to_string(), method.clone());
            }
            if let Some(answer) = business_use {
                facts.insert(FACT_BUSINESS_USE.to_string(), answer.clone());
            }
        }
        SourceFacts::Income {
            payment_date,
            payment_destination,
            ..
        } => {
            facts.remove(FACT_PAYMENT_DESTINATION);
            let paid = if payment_date.is_some() { "yes" } else { "no" };
            facts.insert(FACT_PAID.to_string(), paid.to_string());
            if let Some(destination) = payment_destination {
                facts.insert(FACT_PAYMENT_DESTINATION.to_string(), destination.clone());
            }
        }
    }
    facts
}

/// The verified tax point of a row. The snapshot carries none: the document
/// date is not taken as one. A VAT rule with a validity period therefore
/// applies to no row until the snapshot contract carries the fact.
fn verified_tax_point(_case: &EngineCase) -> Option<NaiveDate> {
    None
}

/// AMOUNT-RULES-01: the amount of the row an amount requirement is measured
/// against. Read from the row itself, never from an answer: a receipt's net
/// and total. No other row carries an amount a requirement may name.
fn row_amount(case: &EngineCase, fact: &str) -> Option<Ore> {
    match (&case.facts, fact) {
        (SourceFacts::Receipt { net, .. }, FACT_NET_AMOUNT) => Some(*net),
        (SourceFacts::Receipt { total, .. }, FACT_TOTAL_AMOUNT) => Some(*total),
        _ => None,
    }
}

/// Whether the row confirms one requirement. An amount requirement holds
/// for a positive amount inside its bounds: `at_least` includes the bound,
/// `below` excludes it, compared in whole öre with no rounding. A bound that
/// does not parse confirms nothing.
fn confirms(req: &Requirement, case: &EngineCase, facts: &BTreeMap<String, String>) -> bool {
    if !req.is_amount() {
        return facts.get(req.fact.as_str()) == Some(&req.equals);
    }
    let Some(amount) = row_amount(case, &req.fact).filter(|a| a.0 > 0) else {
        return false;
    };
    let holds = |bound: &Option<String>, test: &dyn Fn(i64) -> bool| match bound {
        None => true,
        Some(text) => amount_bound(text).is_some_and(|b| test(b.0)),
    };
    holds(&req.at_least, &|b| amount.0 >= b) && holds(&req.below, &|b| amount.0 < b)
}

/// The requirements of `rule` that the row does not confirm, as readable
/// `fact=value` (or `fact<bound`, `fact>=bound`) in the rule's own order.
fn unconfirmed(
    rule: &RuleCase,
    case: &EngineCase,
    facts: &BTreeMap<String, String>,
) -> Vec<String> {
    rule.requires
        .iter()
        .filter(|req| !confirms(req, case, facts))
        .map(Requirement::describe)
        .collect()
}

/// The outcome of choosing a rule case for one row.
enum RuleSelection<'a> {
    /// The case to apply.
    Selected(&'a RuleCase),
    /// The case that would apply, and why it may not be applied.
    Unconfirmed(&'a RuleCase, String),
    /// The subject has no default case (or the row has no subject).
    Unmapped,
}

/// Rule-case selection within one subject. A non-default case is chosen only
/// when it states requirements and the row confirms every one of them; two
/// such cases are a structural error, never a precedence. Otherwise the
/// default case applies — unless it requires something unconfirmed, or its
/// author's condition is free text that nothing has verified.
fn select_rule_case<'a>(
    case: &EngineCase,
    masterdata: &'a Masterdata,
) -> Result<RuleSelection<'a>, EngineError> {
    let Some(subject) = case.subject.as_deref() else {
        return Ok(RuleSelection::Unmapped);
    };
    let facts = row_facts(case);
    let specific: Vec<&RuleCase> = masterdata
        .cases_for(case.source.key_prefix(), subject)
        .into_iter()
        .filter(|c| {
            !c.is_default && !c.requires.is_empty() && unconfirmed(c, case, &facts).is_empty()
        })
        .collect();
    match specific.len() {
        0 => {}
        1 => return Ok(RuleSelection::Selected(specific[0])),
        n => {
            return Err(EngineError::AmbiguousRuleCase {
                case_seq: case.case_seq,
                subject: subject.to_string(),
                candidates: n,
            })
        }
    }
    let Some(default) = default_rule_case(case, masterdata) else {
        return Ok(RuleSelection::Unmapped);
    };
    let missing = unconfirmed(default, case, &facts);
    if !missing.is_empty() {
        return Ok(RuleSelection::Unconfirmed(
            default,
            format!(
                "rule case {} requires {} and the row does not confirm it",
                default.case_id,
                missing.join(", ")
            ),
        ));
    }
    if default.account.is_some() && default.has_unverifiable_condition() {
        return Ok(RuleSelection::Unconfirmed(
            default,
            format!(
                "rule case {} has a condition that is not machine-verifiable",
                default.case_id
            ),
        ));
    }
    Ok(RuleSelection::Selected(default))
}

/// The rule case the assessment selected, for line construction.
fn assessed_rule_case<'a>(
    assessment: &CaseAssessment,
    masterdata: &'a Masterdata,
) -> Option<&'a RuleCase> {
    assessment
        .rule_case_id
        .as_deref()
        .and_then(|id| masterdata.case_by_id(id))
}

/// Whether a VAT rule with a validity period covers the row's verified tax
/// point. `Err` carries the reason the rule cannot be applied.
fn vat_rule_in_force(rule: &VatRule, tax_point: Option<NaiveDate>) -> Result<(), String> {
    if !rule.has_validity_period() {
        return Ok(());
    }
    let Some(day) = tax_point else {
        return Err(format!(
            "vat rule {} has a validity period and the row carries no verified tax point",
            rule.id
        ));
    };
    let bound = |text: &Option<String>| {
        text.as_deref()
            .and_then(|t| NaiveDate::parse_from_str(t, "%Y-%m-%d").ok())
    };
    let before = bound(&rule.valid_from).is_some_and(|from| day < from);
    let after = bound(&rule.valid_to).is_some_and(|to| day > to);
    if before || after {
        return Err(format!(
            "vat rule {} is not in force on the row's tax point",
            rule.id
        ));
    }
    Ok(())
}

/// Outcome of the counter lookup: the single matching row, or the finding
/// that explains why none is usable.
type CounterSelection<'a> = Result<&'a CounterRule, Finding>;

/// Locked receipt counter lookup. Returns the selected row (if exactly one),
/// or a finding when there is no usable row; more than one candidate is a
/// structural error — no precedence is invented.
fn select_counter_row<'a>(
    case: &EngineCase,
    payment_method: Option<&str>,
    entity: &EntityContext,
    masterdata: &'a Masterdata,
) -> Result<CounterSelection<'a>, EngineError> {
    let Some(key) = payment_method else {
        return Ok(Err(finding(
            FindingCode::UnresolvedCounterAccount,
            Severity::Blocking,
            "receipt has no payment_method".to_string(),
            None,
        )));
    };
    select_counter_candidates(
        case,
        "receipt",
        key,
        format!("no counter rule for payment_method {key:?}"),
        entity,
        masterdata,
    )
}

/// SIE-INCOME-01 income counter lookup (D-INC): the key is derived from
/// `payment_date` only (`betald` / `obetald`), then the same candidate rule
/// as receipts — source, key, bookkeeping-method filter, never a precedence.
fn select_income_counter_row<'a>(
    case: &EngineCase,
    payment_date: Option<NaiveDate>,
    entity: &EntityContext,
    masterdata: &'a Masterdata,
) -> Result<CounterSelection<'a>, EngineError> {
    // CONDITIONAL-RULES-01: a payment date says that the income is paid, not
    // where the money went. In a snapshot that states confirmed facts, no
    // counter row is selected without a confirmed destination.
    let destination = match &case.facts {
        SourceFacts::Income {
            payment_destination,
            ..
        } => payment_destination.as_deref(),
        SourceFacts::Receipt { .. } => None,
    };
    let Some(key) = income_counter_key(payment_date, destination, case.states_confirmed_facts)
    else {
        return Ok(Err(finding(
            FindingCode::UnresolvedCounterAccount,
            Severity::Blocking,
            "income is paid and the row carries no confirmed payment destination".to_string(),
            None,
        )));
    };
    select_counter_candidates(
        case,
        "income",
        key,
        format!("no counter rule for income key {key:?}"),
        entity,
        masterdata,
    )
}

/// Shared candidate rule: rows with exactly this source and key whose
/// bookkeeping method is generic or equals the entity's. 0 ⇒ the given
/// Blocking finding, 1 ⇒ the row, >1 ⇒ structural error.
fn select_counter_candidates<'a>(
    case: &EngineCase,
    source: &str,
    key: &str,
    none_message: String,
    entity: &EntityContext,
    masterdata: &'a Masterdata,
) -> Result<CounterSelection<'a>, EngineError> {
    let candidates: Vec<&CounterRule> = masterdata
        .counter
        .rows
        .iter()
        .filter(|r| r.source == source && r.key == key)
        .filter(
            |r| match (&r.bookkeeping_method, &entity.bookkeeping_method) {
                (None, _) => true,
                (Some(rule_method), Some(entity_method)) => rule_method == entity_method,
                (Some(_), None) => false,
            },
        )
        .collect();
    match candidates.len() {
        0 => Ok(Err(finding(
            FindingCode::UnresolvedCounterAccount,
            Severity::Blocking,
            none_message,
            None,
        ))),
        1 => Ok(Ok(candidates[0])),
        n => Err(EngineError::AmbiguousCounterRule {
            case_seq: case.case_seq,
            key: key.to_string(),
            candidates: n,
        }),
    }
}

/// Structural assessment against loaded masterdata. Zero lines, no VAT
/// findings, no E1–E6.
pub fn assess_cases(
    cases: &[EngineCase],
    entity: &EntityContext,
    masterdata: &Masterdata,
) -> Result<Vec<CaseAssessment>, EngineError> {
    // Prerequisite (prespec §F.2): a schema-1.1 workspace names its taxonomy
    // version and it must be the one the ruleset was validated against.
    // Schema 1.0 carries None and is accepted.
    if let Some(entity_version) = &entity.taxonomy_version {
        if entity_version != &masterdata.ruleset.taxonomy_version {
            return Err(EngineError::TaxonomyMismatch {
                entity_version: entity_version.clone(),
                ruleset_version: masterdata.ruleset.taxonomy_version.clone(),
            });
        }
    }
    let draft = masterdata.is_draft();
    let mut out = Vec::with_capacity(cases.len());

    for case in cases {
        let seq = case.case_seq;
        let mut findings: Vec<Finding> = Vec::new();
        let mut ceiling = DecisionStatus::Automatic;

        // 1. Rule case: usable ⇔ selected ∧ has an account. A case whose
        //    requirements the row does not confirm is named, and refused.
        let (rule, refusal) = match select_rule_case(case, masterdata)? {
            RuleSelection::Selected(r) => (Some(r), None),
            RuleSelection::Unconfirmed(r, why) => (Some(r), Some(why)),
            RuleSelection::Unmapped => (None, None),
        };
        let rule_case_id = rule.map(|r| r.case_id.clone());
        let vat_rule_id = rule.and_then(|r| r.vat_rule.clone());
        // Every reason the row has no usable rule case, gathered into ONE
        // finding: a case carries a code at most once (the workspace refuses
        // a stored run that repeats one), and a row can have several reasons
        // at once, e.g. a "partial" business use under a case that requires
        // a full one.
        let mut no_rule: Vec<String> = Vec::new();
        let mut no_rule_question: Option<String> = None;
        if let Some(why) = &refusal {
            no_rule.push(why.clone());
            no_rule_question = rule.and_then(|r| r.question.clone());
        }
        // The user has said the expense is not, or not known to be, wholly
        // the business's. No rule splits it, so the row is not posted as if
        // it were. A row that was never asked is left to the rule case:
        // which cases need the answer is masterdata (`requires`).
        if let Some(answer) = row_facts(case).get(FACT_BUSINESS_USE) {
            if answer != BUSINESS_USE_FULL {
                no_rule.push(format!(
                    "the row's business use is {answer}, and only a full one is posted"
                ));
            }
        }
        match rule {
            Some(_) if refusal.is_some() => ceiling = DecisionStatus::Manual,
            Some(r) if r.account.is_some() => {
                let status = automation(seq, &r.automation)?;
                if let Some(account) = &r.account {
                    proposal_guard(seq, account, status, entity, masterdata)?;
                }
                ceiling = ceiling.least(status);
            }
            other => {
                ceiling = DecisionStatus::Manual;
                let message = match (case.subject.as_deref(), other) {
                    (None, _) => format!("{} has no subject", case.source.key_prefix()),
                    (Some(s), None) => format!(
                        "no default rule case for {} subject {s:?}",
                        case.source.key_prefix()
                    ),
                    (Some(s), Some(r)) => format!(
                        "default rule case {} for {} subject {s:?} has no account",
                        r.case_id,
                        case.source.key_prefix()
                    ),
                };
                no_rule.push(message);
                if no_rule_question.is_none() {
                    no_rule_question = other.and_then(|r| r.question.clone());
                }
            }
        }
        if !no_rule.is_empty() {
            ceiling = DecisionStatus::Manual;
            findings.push(finding(
                FindingCode::UnmappedCategory,
                Severity::Blocking,
                no_rule.join("; "),
                no_rule_question,
            ));
        }

        // 2. Counter row: receipts by payment_method, income by D-INC key.
        let mut counter_rule = None;
        let selection = match &case.facts {
            SourceFacts::Receipt { payment_method, .. } => Some((
                CaseSource::Receipt,
                "payment_method",
                select_counter_row(case, payment_method.as_deref(), entity, masterdata)?,
            )),
            SourceFacts::Income { payment_date, .. } => Some((
                CaseSource::Income,
                "income key",
                select_income_counter_row(case, *payment_date, entity, masterdata)?,
            )),
        };
        if let Some((source, label, selected)) = selection {
            match selected {
                Ok(row) => {
                    counter_rule = Some(CounterRuleRef {
                        source,
                        key: row.key.clone(),
                        bookkeeping_method: row.bookkeeping_method.clone(),
                    });
                    let status = automation(seq, &row.automation)?;
                    match &row.account {
                        Some(account) => {
                            proposal_guard(seq, account, status, entity, masterdata)?;
                        }
                        None => findings.push(finding(
                            FindingCode::UnresolvedCounterAccount,
                            Severity::Blocking,
                            format!("counter rule for {label} {:?} has no account", row.key),
                            row.question.clone(),
                        )),
                    }
                    ceiling = ceiling.least(status);
                }
                Err(f) => findings.push(f),
            }
        }

        // 3. Legacy triggers.
        match &case.facts {
            SourceFacts::Receipt { entry_type, .. } if entry_type == "income" => {
                findings.push(finding(
                    FindingCode::LegacyIncomeReceipt,
                    Severity::Blocking,
                    "receipt row carries legacy entry_type income".to_string(),
                    None,
                ));
            }
            SourceFacts::Income { income_type, .. } if income_type == "timber_sale" => {
                findings.push(finding(
                    FindingCode::UnspecifiedTimberSale,
                    Severity::Blocking,
                    "income_type timber_sale is unspecified (legacy)".to_string(),
                    None,
                ));
            }
            _ => {}
        }

        // 4. Missing evidence — a warning, never a status or line effect by itself.
        match &case.facts {
            SourceFacts::Receipt {
                has_image: false, ..
            } => findings.push(finding(
                FindingCode::MissingEvidence,
                Severity::Warning,
                "receipt has no image".to_string(),
                None,
            )),
            SourceFacts::Income { document_count, .. } if *document_count == 0 => {
                findings.push(finding(
                    FindingCode::MissingEvidence,
                    Severity::Warning,
                    "income entry has no documents".to_string(),
                    None,
                ))
            }
            _ => {}
        }

        // 5. Deterministic order: sort by code rank, then dense finding_no.
        findings.sort_by_key(|f| f.code);
        for (i, f) in findings.iter_mut().enumerate() {
            f.finding_no = i as i32;
        }

        // 6. Ceiling: draft cap, then Blocking cap. Never raised.
        if draft {
            ceiling = ceiling.least(DecisionStatus::Conditional);
        }
        if findings.iter().any(|f| f.severity == Severity::Blocking) {
            ceiling = DecisionStatus::Manual;
        }

        out.push(CaseAssessment {
            case_seq: seq,
            rule_case_id,
            vat_rule_id,
            counter_rule,
            status_ceiling: ceiling,
            findings,
        });
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Slice 3 — first receipt-line sub-slice: E1 (Formula B) + E2 positive branch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRole {
    Expense,
    Income,
    InputVat,
    OutputVat,
    Rounding,
    Counter,
}

impl LineRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expense => "expense",
            Self::Income => "income",
            Self::InputVat => "input_vat",
            Self::OutputVat => "output_vat",
            Self::Rounding => "rounding",
            Self::Counter => "counter",
        }
    }
}

/// One proposed accounting line. Two non-negative sides, exactly one > 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedLine {
    pub line_no: i32,
    pub account: String,
    pub role: LineRole,
    pub debit: Ore,
    pub credit: Ore,
}

/// SIE-COMPLETE-01: the explicit reason a case carries no lines. Derived
/// in memory by `decide_cases` (no DDL change); every zero-line decision has
/// exactly one, every line-bearing decision has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Exclusion {
    /// At least one Blocking finding (its codes are the detailed reason).
    BlockingFindings,
    /// A rule case or counter row whose automation is Manual (no finding).
    ManualAutomation,
    /// `vat_registered` is not `yes`: the gross branch is not implemented.
    EntityNotVatRegistered,
    /// A known VAT branch outside the implemented positive single-rate one
    /// (partial/no deductibility, wrong direction, rate 0).
    VatBranchNotImplemented,
    /// Non-zero öre rounding (E3): no rounding account or rule exists in the
    /// masterdata, so the engine never invents one — the case is Manual.
    RoundingNotImplemented,
}

impl Exclusion {
    pub const ALL: [Exclusion; 5] = [
        Self::BlockingFindings,
        Self::ManualAutomation,
        Self::EntityNotVatRegistered,
        Self::VatBranchNotImplemented,
        Self::RoundingNotImplemented,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlockingFindings => "BLOCKING_FINDINGS",
            Self::ManualAutomation => "MANUAL_AUTOMATION",
            Self::EntityNotVatRegistered => "ENTITY_NOT_VAT_REGISTERED",
            Self::VatBranchNotImplemented => "VAT_BRANCH_NOT_IMPLEMENTED",
            Self::RoundingNotImplemented => "ROUNDING_NOT_IMPLEMENTED",
        }
    }
}

/// The decision for one case: the structural assessment plus E1/E2
/// findings and proposed lines.
/// Invariants: Manual ⇒ lines empty; any Blocking ⇒ Manual; lines balance;
/// (SIE-COMPLETE-01) lines empty ⇔ Manual ⇔ `exclusion.is_some()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountingDecision {
    pub case_seq: i32,
    pub status: DecisionStatus,
    pub rule_case_id: Option<String>,
    pub vat_rule_id: Option<String>,
    pub counter_rule: Option<CounterRuleRef>,
    pub lines: Vec<ProposedLine>,
    pub findings: Vec<Finding>,
    /// Why the case has no lines; `None` exactly when it has lines.
    pub exclusion: Option<Exclusion>,
}

/// Why a case does not reach line construction.
enum Skip {
    /// The assessment already made the case Manual (a Blocking finding or a
    /// Manual automation). `decide_cases` refuses with `SilentExclusion` if
    /// the status is not in fact Manual — never a silent zero-line outcome.
    AlreadyManual,
    /// A known but not implemented branch (entity gate §2.2, VAT branch
    /// §2.4, E3 rounding): status Manual, zero lines, no finding — nothing is
    /// claimed mismatched, the reason is explicit.
    NotImplemented(Exclusion),
    /// Known-unresolved VAT automation (L-FIND) — Blocking finding, Manual.
    UnresolvedVat(String),
    /// E1 mathematical mismatch — Blocking finding, Manual.
    VatMismatch(String),
}

/// Re-sort a case's findings by fixed code rank and renumber densely.
fn renumber(findings: &mut [Finding]) {
    findings.sort_by_key(|f| f.code);
    for (i, f) in findings.iter_mut().enumerate() {
        f.finding_no = i as i32;
    }
}

/// E1, Formula B (FINAL lock §3.2): expected VAT = (net × rate + 50) / 100
/// in checked i64 — Skatteverket's ordinary half-up rounding to whole öre.
fn expected_vat_ore(case_seq: i32, net: Ore, rate: i64) -> Result<i64, EngineError> {
    let scaled = net
        .0
        .checked_mul(rate)
        .ok_or_else(|| EngineError::MoneyInvariant {
            case_seq,
            detail: "net × rate overflows i64".to_string(),
        })?;
    let rounded = scaled
        .checked_add(50)
        .ok_or_else(|| EngineError::MoneyInvariant {
            case_seq,
            detail: "net × rate + 50 overflows i64".to_string(),
        })?;
    Ok(rounded / 100)
}

/// VAT-FORMS-01: is the row's own VAT one of the exact amounts the rule
/// allows? Always rate × net to the öre (Formula B); in addition each form
/// the rule names in masterdata. A form is one formula with one result —
/// never a span — so a row one öre off every allowed formula is refused.
fn vat_amount_accepted(
    case_seq: i32,
    net: Ore,
    vat: Ore,
    rate: i64,
    rule: &VatRule,
) -> Result<bool, EngineError> {
    if vat.0 == expected_vat_ore(case_seq, net, rate)? {
        return Ok(true);
    }
    let overflow = || EngineError::MoneyInvariant {
        case_seq,
        detail: "vat form arithmetic overflows i64".to_string(),
    };
    for form in &rule.amount_forms {
        let allowed = if form == VAT_FORM_GROSS_ORE {
            // price including VAT × rate / (100 + rate), half up to the öre.
            let gross = net.0.checked_add(vat.0).ok_or_else(overflow)?;
            let divisor = 100 + rate;
            let doubled = gross
                .checked_mul(rate)
                .and_then(|x| x.checked_mul(2))
                .and_then(|x| x.checked_add(divisor))
                .ok_or_else(overflow)?;
            doubled / (2 * divisor)
        } else {
            continue;
        };
        if vat.0 == allowed {
            return Ok(true);
        }
    }
    Ok(false)
}

/// VAT-PARTS-01: are the parts of a receipt's VAT, as its document states
/// them, each allowed by masterdata and each exact?
///
/// A part at the rule case's own rate is checked against `main_rule`; under a
/// classified rate-0 rule that is a part without VAT, and no other part. A part
/// at another rate needs exactly one rule among the case's `vat_part_rules`
/// with that single rate, usable and in force, the same way the case's own
/// rule is; none or several is a stop, never a choice. Every part with VAT is
/// one of the exact amounts its rule allows (`vat_amount_accepted`), and its
/// rule posts on the same VAT account as the case's rule, since the voucher
/// has one VAT line. The parts' sums were proved equal to the receipt's net
/// and VAT when the snapshot was read.
fn vat_parts_accepted(
    case_seq: i32,
    parts: &[crate::snapshot::VatPart],
    rule_case: &crate::ruleset::AccountingCase,
    main_rule: &VatRule,
    main_branch: VatBranch,
    tax_point: Option<NaiveDate>,
    masterdata: &Masterdata,
) -> Result<Result<(), Skip>, EngineError> {
    // The case's own rate. A classified rate-0 rule is a rate of zero: a part
    // without VAT under it is the same statement as the receipt without parts
    // and is posted the same way. Such a rule has no VAT line, so a part that
    // carries VAT contradicts it exactly as a row stating VAT does.
    let main_rate = match main_branch {
        VatBranch::Rate(rate) => rate.to_string(),
        VatBranch::NoVat => "0".to_string(),
    };
    for part in parts {
        let part_rule = if part.rate == main_rate {
            main_rule
        } else if main_branch == VatBranch::NoVat {
            return Ok(Err(Skip::VatMismatch(format!(
                "vat rule {} carries no VAT but the receipt states a part at {} %",
                main_rule.id, part.rate
            ))));
        } else {
            let mut candidates = rule_case
                .vat_part_rules
                .iter()
                .filter_map(|id| masterdata.vat.rules.iter().find(|r| &r.id == id))
                .filter(|r| r.rates.len() == 1 && r.rates[0] == part.rate);
            match (candidates.next(), candidates.next()) {
                (Some(only), None) => only,
                (None, _) => {
                    return Ok(Err(Skip::UnresolvedVat(format!(
                        "rule case {} names no vat rule for a part at {} %",
                        rule_case.case_id, part.rate
                    ))))
                }
                (Some(_), Some(_)) => {
                    return Ok(Err(Skip::UnresolvedVat(format!(
                    "rule case {} names several vat rules for a part at {} %; refusing to choose",
                    rule_case.case_id, part.rate
                ))))
                }
            }
        };
        if let Err(why) = vat_rule_in_force(part_rule, tax_point) {
            return Ok(Err(Skip::UnresolvedVat(why)));
        }
        let (base, vat) = (Ore(part.base_ore), Ore(part.vat_ore));
        match vat_branch(part_rule, "ingående") {
            Err(skip) => return Ok(Err(skip)),
            Ok(VatBranch::NoVat) if vat.0 != 0 => {
                return Ok(Err(Skip::VatMismatch(format!(
                    "part vat {} but vat rule {} carries no VAT",
                    vat.0, part_rule.id
                ))))
            }
            Ok(VatBranch::NoVat) => {}
            Ok(VatBranch::Rate(rate)) => {
                if part_rule.vat_account != main_rule.vat_account {
                    return Ok(Err(Skip::NotImplemented(
                        Exclusion::VatBranchNotImplemented,
                    )));
                }
                let expected = expected_vat_ore(case_seq, base, rate)?;
                if vat.0 == 0 || !vat_amount_accepted(case_seq, base, vat, rate, part_rule)? {
                    return Ok(Err(Skip::VatMismatch(format!(
                        "part vat {} does not equal expected {expected} öre at {rate} %",
                        vat.0
                    ))));
                }
            }
        }
    }
    Ok(Ok(()))
}

/// How a usable VAT rule is posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VatBranch {
    /// Full deduction (or charge) at one positive rate: the source VAT is
    /// checked against Formula B and posted on the rule's VAT account.
    Rate(i64),
    /// A rule whose only rate is 0 and that states its classification: the
    /// row carries no VAT and gets no VAT line.
    NoVat,
}

/// The branch of a rule usable for line construction, or a Skip.
/// `direction` is `ingående` for receipts and `utgående` for income.
fn vat_branch(rule: &VatRule, direction: &str) -> Result<VatBranch, Skip> {
    if rule.manual_review {
        return Err(Skip::UnresolvedVat(format!(
            "vat rule {} requires manual review",
            rule.id
        )));
    }
    if rule.deductibility == "manuell" {
        return Err(Skip::UnresolvedVat(format!(
            "vat rule {} has manual deductibility",
            rule.id
        )));
    }
    if rule.rates.len() != 1 {
        return Err(Skip::UnresolvedVat(format!(
            "vat rule {} allows {} rates",
            rule.id,
            rule.rates.len()
        )));
    }
    // Known but out-of-scope branches (§2.4): Manual, zero lines, no finding.
    if rule.direction != direction {
        return Err(Skip::NotImplemented(Exclusion::VatBranchNotImplemented));
    }
    // ZERO-VAT-01: a rate-0 rule has no VAT to deduct or charge, so its
    // deductibility is not read. Which kind of "no VAT" it stands for is
    // masterdata; a rule that does not say is never posted.
    if rule.rates[0] == "0" {
        return if rule
            .classification
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty())
        {
            Ok(VatBranch::NoVat)
        } else {
            // Unclassified: which "no VAT" it is, is not stated. The loader
            // refuses such a rule; the engine keeps the explicit stop.
            Err(Skip::NotImplemented(Exclusion::VatBranchNotImplemented))
        };
    }
    // Partial or no deduction at a positive rate is not implemented.
    if rule.deductibility != "full" {
        return Err(Skip::NotImplemented(Exclusion::VatBranchNotImplemented));
    }
    match rule.rates[0].as_str() {
        "25" => Ok(VatBranch::Rate(25)),
        "12" => Ok(VatBranch::Rate(12)),
        "6" => Ok(VatBranch::Rate(6)),
        _ => Err(Skip::NotImplemented(Exclusion::VatBranchNotImplemented)),
    }
}

/// E3: a verified masterdata account and nonzero signed rounding produce
/// exactly one fourth row. Positive öre is debited, negative öre credited.
fn e3_rounding_line(
    case_seq: i32,
    account: &str,
    rounding: Ore,
) -> Result<ProposedLine, EngineError> {
    if rounding.0 == 0 {
        return Err(EngineError::MoneyInvariant {
            case_seq,
            detail: "zero rounding does not require an E3 line".to_string(),
        });
    }
    let (debit, credit) = if rounding.0 > 0 {
        (rounding, Ore(0))
    } else {
        let opposite = rounding
            .0
            .checked_neg()
            .ok_or_else(|| EngineError::MoneyInvariant {
                case_seq,
                detail: "rounding negation overflows i64".to_string(),
            })?;
        (Ore(0), Ore(opposite))
    };
    Ok(ProposedLine {
        line_no: 3,
        account: account.to_string(),
        role: LineRole::Rounding,
        debit,
        credit,
    })
}

#[cfg(test)]
mod e3_rounding_unit_tests {
    use super::*;

    #[test]
    fn e3_positive_rounding_is_debit() {
        let line = e3_rounding_line(0, "9999", Ore(30)).expect("rounding line");
        assert_eq!(line.line_no, 3);
        assert_eq!(line.account, "9999");
        assert_eq!(line.role, LineRole::Rounding);
        assert_eq!((line.debit.0, line.credit.0), (30, 0));
    }

    #[test]
    fn e3_negative_rounding_is_credit() {
        let line = e3_rounding_line(0, "9999", Ore(-20)).expect("rounding line");
        assert_eq!((line.debit.0, line.credit.0), (0, 20));
    }

    #[test]
    fn e3_refuses_zero_or_i64_min() {
        assert!(e3_rounding_line(0, "9999", Ore(0)).is_err());
        assert!(e3_rounding_line(0, "9999", Ore(i64::MIN)).is_err());
    }
}

/// The three-line construction for one eligible receipt, or the Skip that
/// keeps it fail-closed. Structural failures are `EngineError`s.
fn receipt_lines(
    case: &EngineCase,
    assessment: &CaseAssessment,
    entity: &EntityContext,
    masterdata: &Masterdata,
) -> Result<Result<Vec<ProposedLine>, Skip>, EngineError> {
    let seq = case.case_seq;
    let SourceFacts::Receipt {
        total,
        vat,
        rounding,
        net,
        payment_method,
        vat_parts,
        ..
    } = &case.facts
    else {
        return Ok(Err(Skip::AlreadyManual));
    };
    // §2.1 existing Blocking finding ⇒ no E1, no lines.
    if assessment
        .findings
        .iter()
        .any(|f| f.severity == Severity::Blocking)
    {
        return Ok(Err(Skip::AlreadyManual));
    }
    // A ceiling of Manual (e.g. a Manual rule/counter automation) never carries lines.
    if assessment.status_ceiling == DecisionStatus::Manual {
        return Ok(Err(Skip::AlreadyManual));
    }
    // §2.2 E2 entity gate: any value but "yes" is outside the implemented
    // branch — Manual, zero lines, no invented gross-expense rule or finding.
    if entity.vat_registered.as_deref() != Some("yes") {
        return Ok(Err(Skip::NotImplemented(Exclusion::EntityNotVatRegistered)));
    }
    // §2.3 rule case with account and a VAT rule id.
    let Some(rule) = assessed_rule_case(assessment, masterdata) else {
        return Ok(Err(Skip::AlreadyManual));
    };
    let Some(expense_account) = rule.account.as_deref() else {
        return Ok(Err(Skip::AlreadyManual));
    };
    let Some(vat_rule_id) = rule.vat_rule.as_deref() else {
        return Ok(Err(Skip::UnresolvedVat(format!(
            "rule case {} has no vat rule",
            rule.case_id
        ))));
    };
    // §2.4 VAT rule resolution and positive-branch gate.
    let Some(vat_rule) = masterdata.vat.rules.iter().find(|r| r.id == vat_rule_id) else {
        return Err(EngineError::Masterdata {
            case_seq: seq,
            detail: format!("vat rule {vat_rule_id:?} does not resolve"),
        });
    };
    if let Err(why) = vat_rule_in_force(vat_rule, verified_tax_point(case)) {
        return Ok(Err(Skip::UnresolvedVat(why)));
    }
    let branch = match vat_branch(vat_rule, "ingående") {
        Ok(b) => b,
        Err(skip) => return Ok(Err(skip)),
    };
    // §2.5 counter row with an account (the locked Slice-1 selection).
    let counter_account =
        match select_counter_row(case, payment_method.as_deref(), entity, masterdata)? {
            Ok(row) => match row.account.as_deref() {
                Some(a) => a.to_string(),
                None => return Ok(Err(Skip::AlreadyManual)),
            },
            Err(_) => return Ok(Err(Skip::AlreadyManual)),
        };
    // E3: never invent an account. An unconfigured rounding rule still
    // produces an explicit Manual exclusion, not a truncated voucher.
    let rounding_account = if rounding.0 != 0 {
        match masterdata.counter.rounding_account.as_deref() {
            Some(account) => Some(account),
            None => return Ok(Err(Skip::NotImplemented(Exclusion::RoundingNotImplemented))),
        }
    } else {
        None
    };
    // §3 E1 preconditions and Formula B. Credit notes are not implemented —
    // never silent (same rule as income D-NEG).
    if net.0 <= 0 || total.0 <= 0 || vat.0 < 0 {
        return Ok(Err(Skip::UnresolvedVat(
            "receipt amounts are not positive; credit notes are not implemented".to_string(),
        )));
    }
    match branch {
        // VAT-PARTS-01: the document states its VAT per rate. Each part is
        // checked against the rule masterdata names for its rate; the row's
        // one-rate check does not apply and is not relaxed for any other row.
        _ if !vat_parts.is_empty() => {
            if let Err(skip) = vat_parts_accepted(
                seq,
                vat_parts,
                rule,
                vat_rule,
                branch,
                verified_tax_point(case),
                masterdata,
            )? {
                return Ok(Err(skip));
            }
        }
        VatBranch::Rate(rate) => {
            let expected = expected_vat_ore(seq, *net, rate)?;
            if vat.0 == 0 {
                return Ok(Err(if expected > 0 {
                    Skip::VatMismatch(format!(
                        "source vat 0 but expected {expected} öre at {rate} %"
                    ))
                } else {
                    Skip::UnresolvedVat(
                        "expected vat is zero at this net amount; a zero input-VAT line is not representable"
                            .to_string(),
                    )
                }));
            }
            if !vat_amount_accepted(seq, Ore(net.0), Ore(vat.0), rate, vat_rule)? {
                return Ok(Err(Skip::VatMismatch(format!(
                    "source vat {} does not equal expected {expected} öre at {rate} %",
                    vat.0
                ))));
            }
        }
        // ZERO-VAT-01: the rule says the purchase carries no VAT. A row that
        // states VAT contradicts it and is never posted as if it did not.
        VatBranch::NoVat if vat.0 != 0 => {
            return Ok(Err(Skip::VatMismatch(format!(
                "source vat {} but vat rule {} carries no VAT",
                vat.0, vat_rule.id
            ))));
        }
        VatBranch::NoVat => {}
    }
    // §2.7 proposal guard as a real proposal (effective non-Manual status).
    let status = assessment.status_ceiling;
    proposal_guard(seq, expense_account, status, entity, masterdata)?;
    proposal_guard(seq, counter_account.as_str(), status, entity, masterdata)?;
    // A VAT line exists when the row carries VAT. Without parts that is every
    // row of a positive-rate rule (a zero amount was refused above); with
    // parts that are all without VAT there is nothing to put on the line.
    let vat_line = branch != VatBranch::NoVat && vat.0 != 0;
    if vat_line {
        proposal_guard(
            seq,
            vat_rule.vat_account.as_str(),
            status,
            entity,
            masterdata,
        )?;
    }
    if let Some(account) = rounding_account {
        proposal_guard(seq, account, status, entity, masterdata)?;
    }
    // E2/E3: three lines without rounding, four with rounding.
    let sum = checked_sum(seq, &[net.0, vat.0, rounding.0], "net + vat + rounding")?;
    if sum != total.0 {
        return Err(EngineError::MoneyInvariant {
            case_seq: seq,
            detail: format!(
                "net {} + vat {} + rounding {} != total {} (öre)",
                net.0, vat.0, rounding.0, total.0
            ),
        });
    }
    let mut lines = vec![ProposedLine {
        line_no: 0,
        account: expense_account.to_string(),
        role: LineRole::Expense,
        debit: *net,
        credit: Ore(0),
    }];
    // No VAT line without VAT: a line with two zero sides is not a line.
    if vat_line {
        lines.push(ProposedLine {
            line_no: 0,
            account: vat_rule.vat_account.clone(),
            role: LineRole::InputVat,
            debit: *vat,
            credit: Ore(0),
        });
    }
    lines.push(ProposedLine {
        line_no: 0,
        account: counter_account,
        role: LineRole::Counter,
        debit: Ore(0),
        credit: *total,
    });
    if let Some(account) = rounding_account {
        lines.push(e3_rounding_line(seq, account, *rounding)?);
    }
    // Dense numbering in construction order, with or without a VAT line.
    for (i, line) in lines.iter_mut().enumerate() {
        line.line_no = i as i32;
    }
    Ok(Ok(lines))
}

/// SIE-INCOME-01: the three-line construction for one eligible income
/// entry, or the Skip that keeps it fail-closed. Mirrors `receipt_lines`;
/// structural failures are `EngineError`s. Locked line order:
/// counter D inc_vat · income K ex_vat · output VAT K vat.
fn income_lines(
    case: &EngineCase,
    assessment: &CaseAssessment,
    entity: &EntityContext,
    masterdata: &Masterdata,
) -> Result<Result<Vec<ProposedLine>, Skip>, EngineError> {
    let seq = case.case_seq;
    let SourceFacts::Income {
        ex_vat,
        vat,
        inc_vat,
        payment_date,
        ..
    } = &case.facts
    else {
        return Ok(Err(Skip::AlreadyManual));
    };
    // An existing Blocking finding or a Manual ceiling: the case is already
    // Manual with its reason; no lines.
    if assessment
        .findings
        .iter()
        .any(|f| f.severity == Severity::Blocking)
    {
        return Ok(Err(Skip::AlreadyManual));
    }
    if assessment.status_ceiling == DecisionStatus::Manual {
        return Ok(Err(Skip::AlreadyManual));
    }
    // Entity gate (same as receipts §2.2): Manual, zero lines, no finding.
    if entity.vat_registered.as_deref() != Some("yes") {
        return Ok(Err(Skip::NotImplemented(Exclusion::EntityNotVatRegistered)));
    }
    // Rule case with an account (a missing one already carries UNMAPPED_CATEGORY).
    let Some(rule) = assessed_rule_case(assessment, masterdata) else {
        return Ok(Err(Skip::AlreadyManual));
    };
    let Some(income_account) = rule.account.as_deref() else {
        return Ok(Err(Skip::AlreadyManual));
    };
    let Some(vat_rule_id) = rule.vat_rule.as_deref() else {
        return Ok(Err(Skip::UnresolvedVat(format!(
            "rule case {} has no vat rule",
            rule.case_id
        ))));
    };
    let Some(vat_rule) = masterdata.vat.rules.iter().find(|r| r.id == vat_rule_id) else {
        return Err(EngineError::Masterdata {
            case_seq: seq,
            detail: format!("vat rule {vat_rule_id:?} does not resolve"),
        });
    };
    if let Err(why) = vat_rule_in_force(vat_rule, verified_tax_point(case)) {
        return Ok(Err(Skip::UnresolvedVat(why)));
    }
    let branch = match vat_branch(vat_rule, "utgående") {
        Ok(b) => b,
        Err(skip) => return Ok(Err(skip)),
    };
    // Counter row with an account (a missing account already carries a finding).
    let counter_account = match select_income_counter_row(case, *payment_date, entity, masterdata)?
    {
        Ok(row) => match row.account.as_deref() {
            Some(a) => a.to_string(),
            None => return Ok(Err(Skip::AlreadyManual)),
        },
        Err(_) => return Ok(Err(Skip::AlreadyManual)),
    };
    // D-NEG: credit notes / non-positive amounts are not implemented — never silent.
    if ex_vat.0 <= 0 || inc_vat.0 <= 0 || vat.0 < 0 {
        return Ok(Err(Skip::UnresolvedVat(
            "income amounts are not positive; credit notes are not implemented".to_string(),
        )));
    }
    // Formula B on the income (ex VAT), L-ZERO-VAT as for receipts.
    match branch {
        VatBranch::Rate(rate) => {
            let expected = expected_vat_ore(seq, *ex_vat, rate)?;
            if vat.0 == 0 {
                return Ok(Err(if expected > 0 {
                    Skip::VatMismatch(format!(
                        "source vat 0 but expected {expected} öre at {rate} %"
                    ))
                } else {
                    Skip::UnresolvedVat(
                        "expected vat is zero at this amount; a zero output-VAT line is not representable"
                            .to_string(),
                    )
                }));
            }
            if !vat_amount_accepted(seq, Ore(ex_vat.0), Ore(vat.0), rate, vat_rule)? {
                return Ok(Err(Skip::VatMismatch(format!(
                    "source vat {} does not equal expected {expected} öre at {rate} %",
                    vat.0
                ))));
            }
        }
        VatBranch::NoVat if vat.0 != 0 => {
            return Ok(Err(Skip::VatMismatch(format!(
                "source vat {} but vat rule {} carries no VAT",
                vat.0, vat_rule.id
            ))));
        }
        VatBranch::NoVat => {}
    }
    let status = assessment.status_ceiling;
    proposal_guard(seq, counter_account.as_str(), status, entity, masterdata)?;
    proposal_guard(seq, income_account, status, entity, masterdata)?;
    if branch != VatBranch::NoVat {
        proposal_guard(
            seq,
            vat_rule.vat_account.as_str(),
            status,
            entity,
            masterdata,
        )?;
    }
    let sum = ex_vat
        .0
        .checked_add(vat.0)
        .ok_or_else(|| EngineError::MoneyInvariant {
            case_seq: seq,
            detail: "ex_vat + vat overflows i64".to_string(),
        })?;
    if sum != inc_vat.0 {
        return Err(EngineError::MoneyInvariant {
            case_seq: seq,
            detail: format!(
                "ex_vat {} + vat {} != inc_vat {} (öre)",
                ex_vat.0, vat.0, inc_vat.0
            ),
        });
    }
    let mut lines = vec![
        ProposedLine {
            line_no: 0,
            account: counter_account,
            role: LineRole::Counter,
            debit: *inc_vat,
            credit: Ore(0),
        },
        ProposedLine {
            line_no: 1,
            account: income_account.to_string(),
            role: LineRole::Income,
            debit: Ore(0),
            credit: *ex_vat,
        },
    ];
    if branch != VatBranch::NoVat {
        lines.push(ProposedLine {
            line_no: 2,
            account: vat_rule.vat_account.clone(),
            role: LineRole::OutputVat,
            debit: Ore(0),
            credit: *vat,
        });
    }
    Ok(Ok(lines))
}

/// Slice 3 decision step over the structural assessment. Receipts and
/// income entries that pass every locked gate get three balanced lines; every
/// other case is Manual with zero lines and one explicit `Exclusion`
/// (SIE-COMPLETE-01: a non-Manual zero-line decision is `SilentExclusion`).
/// Never invents accounts or amounts.
pub fn decide_cases(
    cases: &[EngineCase],
    assessments: &[CaseAssessment],
    entity: &EntityContext,
    masterdata: &Masterdata,
) -> Result<Vec<AccountingDecision>, EngineError> {
    let mut out = Vec::with_capacity(cases.len());
    for (case, a) in cases.iter().zip(assessments) {
        let mut status = a.status_ceiling;
        let mut findings = a.findings.clone();
        let outcome = match case.source {
            CaseSource::Receipt => receipt_lines(case, a, entity, masterdata)?,
            CaseSource::Income => income_lines(case, a, entity, masterdata)?,
        };
        let (lines, mut exclusion) = match outcome {
            Ok(lines) => (lines, None),
            // The assessment's own reason; checked against the status below.
            Err(Skip::AlreadyManual) => (Vec::new(), None),
            Err(Skip::NotImplemented(reason)) => {
                status = DecisionStatus::Manual;
                (Vec::new(), Some(reason))
            }
            Err(Skip::UnresolvedVat(message)) => {
                findings.push(finding(
                    FindingCode::UnresolvedVat,
                    Severity::Blocking,
                    message,
                    None,
                ));
                status = DecisionStatus::Manual;
                (Vec::new(), None)
            }
            Err(Skip::VatMismatch(message)) => {
                findings.push(finding(
                    FindingCode::VatMismatch,
                    Severity::Blocking,
                    message,
                    None,
                ));
                status = DecisionStatus::Manual;
                (Vec::new(), None)
            }
        };
        renumber(&mut findings);
        // SIE-COMPLETE-01: every zero-line case is Manual with exactly one
        // explicit reason; anything else is refused before persistence.
        if lines.is_empty() {
            if status != DecisionStatus::Manual {
                return Err(EngineError::SilentExclusion {
                    case_seq: a.case_seq,
                });
            }
            if exclusion.is_none() {
                exclusion = Some(
                    if findings.iter().any(|f| f.severity == Severity::Blocking) {
                        Exclusion::BlockingFindings
                    } else {
                        Exclusion::ManualAutomation
                    },
                );
            }
        }
        out.push(AccountingDecision {
            case_seq: a.case_seq,
            status,
            rule_case_id: a.rule_case_id.clone(),
            vat_rule_id: a.vat_rule_id.clone(),
            counter_rule: a.counter_rule.clone(),
            lines,
            findings,
            exclusion,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Slice 2 — run_engine: project → assess → persist
// ---------------------------------------------------------------------------

/// What a completed run produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEvidence {
    pub run: RunMeta,
    pub cases: usize,
    pub findings: usize,
    pub lines: usize,
}

/// Lossless mapping from the engine types to the persisted row shapes.
/// One `PersistedCase` per `EngineCase`, one `PersistedFinding` per
/// `Finding`, one `PersistedLine` per `ProposedLine`, in the order given.
/// Nothing is computed here.
fn to_persisted(
    cases: &[EngineCase],
    decisions: &[AccountingDecision],
) -> (
    Vec<PersistedCase>,
    Vec<PersistedFinding>,
    Vec<PersistedLine>,
) {
    let mut rows = Vec::with_capacity(cases.len());
    let mut findings = Vec::new();
    let mut lines = Vec::new();
    for (case, a) in cases.iter().zip(decisions) {
        let (source, subject) = match case.source {
            CaseSource::Receipt => ("receipt", case.subject.clone()),
            CaseSource::Income => ("income", case.subject.clone()),
        };
        let mut row = PersistedCase {
            case_seq: case.case_seq,
            source: source.to_string(),
            source_key: case.source_key.clone(),
            row_id: case.row_id,
            property_id: case.property_id,
            ordinal_number: case.ordinal_number,
            date: case.date,
            subject,
            requires_business_share: case.context.requires_business_share,
            investment_risk: case.context.investment_risk,
            vat_check: case.context.vat_check,
            sensitive: case.context.sensitive,
            total: None,
            receipt_vat: None,
            rounding: None,
            net: None,
            payment_method: None,
            entry_type: None,
            area: None,
            has_image: None,
            ex_vat: None,
            income_vat: None,
            inc_vat: None,
            payment_date: None,
            income_type: None,
            document_count: None,
            rule_case_id: a.rule_case_id.clone(),
            vat_rule_id: a.vat_rule_id.clone(),
            counter_source: a.counter_rule.as_ref().map(|r| match r.source {
                CaseSource::Receipt => "receipt".to_string(),
                CaseSource::Income => "income".to_string(),
            }),
            counter_key: a.counter_rule.as_ref().map(|r| r.key.clone()),
            counter_bookkeeping_method: a
                .counter_rule
                .as_ref()
                .and_then(|r| r.bookkeeping_method.clone()),
            status: a.status.as_str().to_string(),
        };
        match &case.facts {
            SourceFacts::Receipt {
                total,
                vat,
                rounding,
                net,
                payment_method,
                entry_type,
                area,
                has_image,
                business_use: _,
                confirmed_facts: _,
                payment_date,
                vat_parts: _,
            } => {
                row.payment_date = *payment_date;
                row.total = Some(*total);
                row.receipt_vat = Some(*vat);
                row.rounding = Some(*rounding);
                row.net = Some(*net);
                row.payment_method = payment_method.clone();
                row.entry_type = Some(entry_type.clone());
                row.area = Some(area.clone());
                row.has_image = Some(*has_image);
            }
            SourceFacts::Income {
                ex_vat,
                vat,
                inc_vat,
                payment_date,
                income_type,
                document_count,
                payment_destination: _,
                confirmed_facts: _,
            } => {
                row.ex_vat = Some(*ex_vat);
                row.income_vat = Some(*vat);
                row.inc_vat = Some(*inc_vat);
                row.payment_date = *payment_date;
                row.income_type = Some(income_type.clone());
                row.document_count = Some(*document_count);
            }
        }
        rows.push(row);
        for f in &a.findings {
            findings.push(PersistedFinding {
                case_seq: a.case_seq,
                finding_no: f.finding_no,
                code: f.code.as_str().to_string(),
                severity: f.severity.as_str().to_string(),
                message: f.message.clone(),
                question: f.question.clone(),
            });
        }
        for l in &a.lines {
            lines.push(PersistedLine {
                case_seq: a.case_seq,
                line_no: l.line_no,
                account: l.account.clone(),
                role: l.role.as_str().to_string(),
                debit: l.debit,
                credit: l.credit,
            });
        }
    }
    (rows, findings, lines)
}

/// Content identity of this run: the workspace's snapshot digest, this
/// binary's version and the loaded masterdata's headers. No clock, no path.
fn provenance_from(masterdata: &Masterdata, snapshot_sha256: String) -> RunProvenance {
    RunProvenance {
        snapshot_sha256,
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        chart_id: masterdata.chart.chart_id.clone(),
        chart_version: masterdata.chart.version.clone(),
        ruleset_version: masterdata.ruleset.ruleset_version.clone(),
        ruleset_status: masterdata.ruleset.review_status.clone(),
        taxonomy_version: masterdata.ruleset.taxonomy_version.clone(),
        workbook_sha256: masterdata.chart.header.workbook_sha256.clone(),
        generator_version: masterdata.chart.header.generator_version.clone(),
    }
}

/// One engine run on a workspace: refuse a rerun, project, assess, decide
/// (Slice 3 receipt lines), map losslessly, persist through
/// `Workspace::persist_run` (which re-checks every precondition itself).
pub fn run_engine(
    workspace: &mut Workspace,
    masterdata: &Masterdata,
) -> Result<RunEvidence, EngineError> {
    match workspace.engine_state()? {
        EngineState::Run(meta) => {
            return Err(EngineError::Workspace(WorkspaceError::AlreadyRun {
                decision_sha256: meta.decision_sha256,
            }));
        }
        EngineState::NotRun => {
            // A run-schema container without a run row is a recovery state:
            // readable (NotRun), never runnable — only schema 1 may proceed.
            let schema = workspace.schema_version()?;
            if schema != WORKSPACE_SCHEMA {
                return Err(EngineError::Workspace(WorkspaceError::Corrupt(format!(
                    "schema {schema} workspace without a run row cannot receive a run"
                ))));
            }
        }
    }
    let entity = workspace.read_entity()?;
    let cases = project_cases(workspace)?;
    let assessments = assess_cases(&cases, &entity, masterdata)?;
    let decisions = decide_cases(&cases, &assessments, &entity, masterdata)?;
    let (rows, findings, lines) = to_persisted(&cases, &decisions);
    let provenance = provenance_from(masterdata, workspace.snapshot_sha256()?);
    let run = workspace.persist_run(&provenance, &rows, &findings, &lines)?;
    Ok(RunEvidence {
        run,
        cases: rows.len(),
        findings: findings.len(),
        lines: lines.len(),
    })
}
