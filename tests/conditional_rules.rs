//! CONDITIONAL-RULES-01 — a condition is posted only when the row confirms it.
//!
//! Negative proofs first: an unconfirmed requirement, an unverified free-text
//! condition, a missing business use, a paid income without a destination and
//! a VAT rule with a validity period all end as Manual with zero lines and a
//! named reason. Then the positive side: the same rows, with the fact
//! confirmed in a schema-1.3 snapshot, get the lines they had before.

use std::fs;
use std::path::{Path, PathBuf};

use sieverk::engine::{
    assess_cases, decide_cases, project_cases, run_engine, AccountingDecision, CaseSource,
    DecisionStatus, EngineCase, EngineError, Exclusion, FindingCode, LineRole, Severity,
    SourceFacts,
};
use sieverk::ruleset::{
    load_masterdata, parse_ruleset, parse_vat_rules, validate_masterdata, Masterdata, Requirement,
};
use sieverk::snapshot::parse_snapshot;
use sieverk::workspace::{EntityContext, Workspace, WorkspaceError};

const V12: &str = "fixtures/snapshots/testgarden-2026-1.2.json";
const V13: &str = "fixtures/snapshots/testgarden-2026-1.3.json";
const SYNTHETIC_ROOT: &str = "fixtures/masterdata/synthetic/generated";

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

struct TempDb(PathBuf);

impl TempDb {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join("sieverk-conditional-tests");
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(format!("{}-{name}.duckdb", std::process::id()));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("duckdb.wal"));
        Self(path)
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(self.0.with_extension("duckdb.wal"));
    }
}

fn workspace(db: &TempDb, fixture: &str) -> Workspace {
    let raw = fs::read(repo(fixture)).expect("fixture");
    let mut ws = Workspace::create(&db.0).expect("create");
    ws.ingest(&raw).expect("ingest");
    ws
}

/// The tracked synthetic masterdata, unchanged: its only paid-income counter
/// row is the legacy key `betald`.
fn legacy_md() -> Masterdata {
    load_masterdata(&repo(SYNTHETIC_ROOT)).expect("synthetic masterdata loads")
}

/// The same masterdata with the counter row a workbook now has to state: the
/// company account as a destination of its own.
fn md() -> Masterdata {
    let mut md = legacy_md();
    let mut row = md
        .counter
        .rows
        .iter()
        .find(|r| r.source == "income" && r.key == "betald")
        .expect("legacy row")
        .clone();
    row.key = "company_account".to_string();
    md.counter.rows.push(row);
    md
}

fn decide(
    cases: &[EngineCase],
    entity: &EntityContext,
    md: &Masterdata,
) -> Vec<AccountingDecision> {
    let assessments = assess_cases(cases, entity, md).expect("assess");
    decide_cases(cases, &assessments, entity, md).expect("decide")
}

fn decide_one(case: &EngineCase, entity: &EntityContext, md: &Masterdata) -> AccountingDecision {
    decide(std::slice::from_ref(case), entity, md).remove(0)
}

fn load(name: &str, fixture: &str) -> (Vec<EngineCase>, EntityContext) {
    let db = TempDb::new(name);
    let ws = workspace(&db, fixture);
    (
        project_cases(&ws).expect("project"),
        ws.read_entity().expect("entity"),
    )
}

fn subject<'a>(cases: &'a [EngineCase], subject: &str) -> &'a EngineCase {
    cases
        .iter()
        .find(|c| c.subject.as_deref() == Some(subject))
        .unwrap_or_else(|| panic!("no case for {subject}"))
}

fn lines(d: &AccountingDecision) -> Vec<(&str, LineRole, i64, i64)> {
    d.lines
        .iter()
        .map(|l| (l.account.as_str(), l.role, l.debit.0, l.credit.0))
        .collect()
}

/// Manual, zero lines, the given blocking code, and an explicit exclusion.
fn assert_refused(d: &AccountingDecision, code: FindingCode) {
    assert_eq!(d.status, DecisionStatus::Manual, "{d:?}");
    assert!(d.lines.is_empty(), "{d:?}");
    assert_eq!(d.exclusion, Some(Exclusion::BlockingFindings), "{d:?}");
    assert!(
        d.findings
            .iter()
            .any(|f| f.code == code && f.severity == Severity::Blocking),
        "{d:?}"
    );
}

fn with_business_use(case: &EngineCase, answer: Option<&str>) -> EngineCase {
    let mut c = case.clone();
    let SourceFacts::Receipt { business_use, .. } = &mut c.facts else {
        panic!("receipt expected");
    };
    *business_use = answer.map(str::to_string);
    c
}

fn with_payment_method(case: &EngineCase, method: &str) -> EngineCase {
    let mut c = case.clone();
    let SourceFacts::Receipt { payment_method, .. } = &mut c.facts else {
        panic!("receipt expected");
    };
    *payment_method = Some(method.to_string());
    c
}

fn with_destination(case: &EngineCase, destination: Option<&str>) -> EngineCase {
    let mut c = case.clone();
    let SourceFacts::Income {
        payment_destination,
        ..
    } = &mut c.facts
    else {
        panic!("income expected");
    };
    *payment_destination = destination.map(str::to_string);
    c
}

fn requirement(fact: &str, equals: &str) -> Requirement {
    Requirement {
        fact: fact.to_string(),
        equals: equals.to_string(),
        ..Requirement::default()
    }
}

// ---------------------------------------------------------------------------
// Where a paid income went
// ---------------------------------------------------------------------------

#[test]
fn a_paid_income_without_a_destination_is_never_posted() {
    // A schema-1.3 snapshot can say where the money went. An income whose
    // destination was never stated — every income saved before the question
    // existed — selects no row: neither the legacy row `betald` nor the
    // company-account row.
    for masterdata in [legacy_md(), md()] {
        let (cases, entity) = load("paid-none", V13);
        let mut paid = 0;
        for c in &cases {
            let SourceFacts::Income {
                payment_date: Some(_),
                ..
            } = &c.facts
            else {
                continue;
            };
            paid += 1;
            assert!(c.states_confirmed_facts);
            let d = decide_one(&with_destination(c, None), &entity, &masterdata);
            assert!(d.lines.is_empty(), "{d:?}");
            assert_eq!(d.status, DecisionStatus::Manual);
            assert_eq!(d.counter_rule, None, "no row is named, not even betald");
            assert!(d.findings.iter().any(|f| {
                f.code == FindingCode::UnresolvedCounterAccount
                    && f.severity == Severity::Blocking
                    && f.message.contains("no confirmed payment destination")
            }));
        }
        assert_eq!(paid, 5);
    }
}

#[test]
fn an_older_snapshot_keeps_the_reading_it_always_had() {
    // Schema 1.2 could never state a destination. Its decisions are the ones
    // it gave when it was written (the historical regression tests stand on
    // this); the new rule binds from the schema that can carry the answer.
    let (cases, entity) = load("paid-12", V12);
    let case = subject(&cases, "leveransvirke");
    assert!(!case.states_confirmed_facts);
    let d = decide_one(case, &entity, &legacy_md());
    assert_eq!(d.lines.len(), 3);
    assert_eq!(
        d.counter_rule.as_ref().map(|r| r.key.as_str()),
        Some("betald")
    );
}

#[test]
fn approved_masterdata_cannot_say_what_paid_alone_is_posted_to() {
    let approve = |masterdata: &mut Masterdata| {
        masterdata.chart.review_status = "approved".to_string();
        masterdata.chart.header.review_status = "approved".to_string();
        masterdata.sru.header.review_status = "approved".to_string();
        masterdata.vat.header.review_status = "approved".to_string();
        masterdata.counter.header.review_status = "approved".to_string();
        masterdata.ruleset.review_status = "approved".to_string();
    };
    let mut legacy = legacy_md();
    approve(&mut legacy);
    let err = validate_masterdata(&legacy).expect_err("must be refused");
    assert!(err.to_string().contains("payment destination"), "{err}");

    // The same masterdata with the row renamed to a destination is accepted.
    let mut named = legacy_md();
    approve(&mut named);
    named
        .counter
        .rows
        .iter_mut()
        .find(|r| r.source == "income" && r.key == "betald")
        .expect("row")
        .key = "company_account".to_string();
    validate_masterdata(&named).expect("approved with a named destination");
    // In draft the legacy row still loads, so that older artefacts open.
    validate_masterdata(&legacy_md()).expect("draft");
}

#[test]
fn a_paid_income_is_posted_to_the_row_of_its_confirmed_destination() {
    let (cases, entity) = load("paid-13", V13);
    let masterdata = md();
    let case = subject(&cases, "leveransvirke");
    let d = decide_one(case, &entity, &masterdata);
    assert_eq!(
        lines(&d),
        vec![
            ("1930", LineRole::Counter, 12_000_000, 0),
            ("3420", LineRole::Income, 0, 9_600_000),
            ("2610", LineRole::OutputVat, 0, 2_400_000),
        ]
    );
    assert_eq!(
        d.counter_rule.as_ref().map(|r| (r.source, r.key.as_str())),
        Some((CaseSource::Income, "company_account"))
    );
}

#[test]
fn the_legacy_paid_row_is_never_selected_for_a_confirmed_destination() {
    // Only `betald` exists: a confirmed company account finds no row of its own.
    let (cases, entity) = load("paid-legacy", V13);
    let d = decide_one(subject(&cases, "leveransvirke"), &entity, &legacy_md());
    assert_refused(&d, FindingCode::UnresolvedCounterAccount);
    assert_eq!(d.counter_rule, None);
}

#[test]
fn every_other_destination_needs_a_row_of_its_own() {
    let (cases, entity) = load("paid-other", V13);
    let masterdata = md();
    let case = subject(&cases, "leveransvirke");
    for destination in [
        "member_account",
        "forest_account",
        "private_account",
        "other",
        "unknown",
    ] {
        let d = decide_one(
            &with_destination(case, Some(destination)),
            &entity,
            &masterdata,
        );
        assert_refused(&d, FindingCode::UnresolvedCounterAccount);
        assert_eq!(
            d.counter_rule, None,
            "{destination} must not borrow another row"
        );
    }
    // A row for the destination, Manual and without an account, carries its
    // question to the reader and still posts nothing.
    let mut asked = md();
    let mut row = asked
        .counter
        .rows
        .iter()
        .find(|r| r.source == "receipt" && r.key == "unknown")
        .expect("a Manual row")
        .clone();
    row.source = "income".to_string();
    row.key = "forest_account".to_string();
    row.question = Some("Vilket skogskonto?".to_string());
    asked.counter.rows.push(row);
    let d = decide_one(
        &with_destination(case, Some("forest_account")),
        &entity,
        &asked,
    );
    assert!(d.lines.is_empty());
    assert_eq!(
        d.counter_rule.as_ref().map(|r| r.key.as_str()),
        Some("forest_account")
    );
    assert!(d
        .findings
        .iter()
        .any(|f| f.question.as_deref() == Some("Vilket skogskonto?")));
}

// ---------------------------------------------------------------------------
// Business use
// ---------------------------------------------------------------------------

/// The synthetic masterdata with the requirement a rule author states for a
/// case that needs the whole expense to be the business's.
fn md_requiring_full_use(case_id: &str) -> Masterdata {
    let mut masterdata = md();
    masterdata
        .ruleset
        .cases
        .iter_mut()
        .find(|c| c.case_id == case_id)
        .expect("case")
        .requires = vec![requirement("business_use", "full")];
    masterdata
}

#[test]
fn a_case_that_requires_full_business_use_is_posted_only_when_it_is_confirmed() {
    let (cases, entity) = load("use-13", V13);
    let masterdata = md_requiring_full_use("bransle.default");
    let case = subject(&cases, "Bränsle");

    let full = decide_one(case, &entity, &masterdata);
    assert_eq!(
        lines(&full),
        vec![
            ("5360", LineRole::Expense, 500_000, 0),
            ("2640", LineRole::InputVat, 125_000, 0),
            ("1930", LineRole::Counter, 0, 625_000),
        ]
    );

    for answer in [Some("partial"), Some("unknown"), None] {
        let d = decide_one(&with_business_use(case, answer), &entity, &masterdata);
        assert_refused(&d, FindingCode::UnmappedCategory);
        assert!(
            d.findings
                .iter()
                .any(|f| f.message.contains("business_use=full")),
            "{answer:?}: {d:?}"
        );
    }
}

#[test]
fn a_stated_partial_or_unknown_use_is_never_posted_whatever_the_case_requires() {
    // No requirement in the masterdata at all: the user's own answer is
    // enough to stop the row. A row that was never asked is not stopped here.
    let (cases, entity) = load("use-stated", V13);
    let masterdata = md();
    let case = subject(&cases, "Bränsle");
    for answer in ["partial", "unknown"] {
        let d = decide_one(&with_business_use(case, Some(answer)), &entity, &masterdata);
        assert_refused(&d, FindingCode::UnmappedCategory);
        assert!(d
            .findings
            .iter()
            .any(|f| f.message.contains(&format!("business use is {answer}"))));
    }
    let never_asked = decide_one(&with_business_use(case, None), &entity, &masterdata);
    assert_eq!(never_asked.lines.len(), 3);
}

#[test]
fn business_use_is_not_a_vat_share() {
    // "full" leaves the receipt's own VAT amount on the VAT line, to the öre;
    // "partial" splits nothing — it posts nothing.
    let (cases, entity) = load("use-vat", V13);
    let masterdata = md();
    let case = subject(&cases, "Skogsvård");
    let SourceFacts::Receipt { vat, .. } = &case.facts else {
        panic!("receipt");
    };
    let d = decide_one(case, &entity, &masterdata);
    let vat_line = d
        .lines
        .iter()
        .find(|l| l.role == LineRole::InputVat)
        .expect("vat line");
    assert_eq!(vat_line.debit.0, vat.0);
    let partial = decide_one(
        &with_business_use(case, Some("partial")),
        &entity,
        &masterdata,
    );
    assert!(partial.lines.is_empty());
}

#[test]
fn a_snapshot_without_business_use_posts_no_receipt_whose_case_requires_it() {
    // Schema 1.2 never asked. The cases that require the answer post nothing;
    // the others are untouched by the fact.
    let (cases, entity) = load("use-12", V12);
    let decisions = decide(&cases, &entity, &md_requiring_full_use("bransle.default"));
    let plain = decide(&cases, &entity, &md());
    for ((c, d), before) in cases.iter().zip(&decisions).zip(&plain) {
        if c.source != CaseSource::Receipt {
            continue;
        }
        if c.subject.as_deref() == Some("Bränsle") {
            assert_eq!(before.lines.len(), 3);
            assert!(d.lines.is_empty(), "{d:?}");
            assert_eq!(d.status, DecisionStatus::Manual);
        } else {
            assert_eq!(d.lines, before.lines);
        }
    }
}

// ---------------------------------------------------------------------------
// Conditions and the choice of rule case
// ---------------------------------------------------------------------------

#[test]
fn a_free_text_condition_nobody_verified_is_refused_with_its_question() {
    // grus_och_material.default is Conditional by its author and names no
    // structured requirement. Its account and VAT rule are complete; before
    // this change that was enough for a voucher.
    let (cases, entity) = load("free-text", V13);
    let masterdata = md();
    let case = cases
        .iter()
        .find(|c| {
            c.subject.as_deref() == Some("Grus och material")
                && matches!(&c.facts, SourceFacts::Receipt { payment_method: Some(m), .. } if m == "company_account")
        })
        .expect("grus row");
    let d = decide_one(case, &entity, &masterdata);
    assert_refused(&d, FindingCode::UnmappedCategory);
    assert_eq!(d.rule_case_id.as_deref(), Some("grus_och_material.default"));
    let f = d
        .findings
        .iter()
        .find(|f| f.code == FindingCode::UnmappedCategory)
        .expect("finding");
    assert!(f.message.contains("not machine-verifiable"), "{f:?}");
    assert_eq!(
        f.question.as_deref(),
        Some("Underhåll eller ny anläggning?")
    );
}

#[test]
fn a_case_downgraded_by_the_draft_build_is_not_a_condition() {
    // bransle.default is Automatic in the workbook; the draft build made it
    // Conditional. That says "not approved yet", not "has a condition".
    let masterdata = md();
    let case = masterdata.case_by_id("bransle.default").expect("case");
    assert_eq!(case.automation, "Conditional");
    assert!(case.downgraded_from_automatic);
    assert!(!case.has_unverifiable_condition());
    let grus = masterdata
        .case_by_id("grus_och_material.default")
        .expect("case");
    assert!(grus.has_unverifiable_condition());
}

#[test]
fn a_default_case_with_an_unconfirmed_requirement_is_refused_and_names_it() {
    let (cases, entity) = load("req-default", V13);
    let mut masterdata = md();
    let default = masterdata
        .ruleset
        .cases
        .iter_mut()
        .find(|c| c.case_id == "bransle.default")
        .expect("case");
    default.requires = vec![requirement("fuel_use", "machine")];
    default.question = Some("Vad användes bränslet till?".to_string());
    let d = decide_one(subject(&cases, "Bränsle"), &entity, &masterdata);
    assert_refused(&d, FindingCode::UnmappedCategory);
    let f = &d.findings[0];
    assert!(f.message.contains("fuel_use=machine"), "{f:?}");
    assert_eq!(f.question.as_deref(), Some("Vad användes bränslet till?"));
}

#[test]
fn a_confirmed_requirement_selects_its_case_within_the_category() {
    let (cases, entity) = load("req-select", V13);
    let mut masterdata = md();
    let mut private = masterdata
        .case_by_id("bransle.default")
        .expect("case")
        .clone();
    private.case_id = "bransle.privat_betalt".to_string();
    private.is_default = false;
    private.account = Some("5180".to_string());
    private.requires = vec![requirement("payment_method", "private")];
    masterdata.ruleset.cases.push(private);

    let case = subject(&cases, "Bränsle");
    // Paid from the company account: the requirement is not confirmed, the
    // default case applies as before.
    let d = decide_one(case, &entity, &masterdata);
    assert_eq!(d.rule_case_id.as_deref(), Some("bransle.default"));
    assert_eq!(lines(&d)[0].0, "5360");
    // Paid privately: the specific case, its account, the private counter row.
    let d = decide_one(&with_payment_method(case, "private"), &entity, &masterdata);
    assert_eq!(d.rule_case_id.as_deref(), Some("bransle.privat_betalt"));
    assert_eq!(
        lines(&d),
        vec![
            ("5180", LineRole::Expense, 500_000, 0),
            ("2640", LineRole::InputVat, 125_000, 0),
            ("2013", LineRole::Counter, 0, 625_000),
        ]
    );
}

#[test]
fn a_specific_case_without_requirements_is_never_selected() {
    let (cases, entity) = load("req-none", V13);
    let mut masterdata = md();
    let mut other = masterdata
        .case_by_id("bransle.default")
        .expect("case")
        .clone();
    other.case_id = "bransle.annat".to_string();
    other.is_default = false;
    other.account = Some("5180".to_string());
    masterdata.ruleset.cases.push(other);
    let d = decide_one(subject(&cases, "Bränsle"), &entity, &masterdata);
    assert_eq!(d.rule_case_id.as_deref(), Some("bransle.default"));
}

#[test]
fn two_confirmed_specific_cases_are_an_error_not_a_precedence() {
    let (cases, entity) = load("req-two", V13);
    let mut masterdata = md();
    for id in ["bransle.a", "bransle.b"] {
        let mut c = masterdata
            .case_by_id("bransle.default")
            .expect("case")
            .clone();
        c.case_id = id.to_string();
        c.is_default = false;
        c.requires = vec![requirement("payment_method", "company_account")];
        masterdata.ruleset.cases.push(c);
    }
    let case = subject(&cases, "Bränsle").clone();
    let err = assess_cases(std::slice::from_ref(&case), &entity, &masterdata)
        .expect_err("must be refused");
    assert!(
        matches!(err, EngineError::AmbiguousRuleCase { candidates: 2, .. }),
        "{err}"
    );
}

// ---------------------------------------------------------------------------
// VAT rules: validity period and the rate-0 classification
// ---------------------------------------------------------------------------

#[test]
fn a_vat_rule_with_a_validity_period_is_applied_to_no_row_without_a_tax_point() {
    let (cases, entity) = load("vat-period", V13);
    let mut masterdata = md();
    let rule = masterdata
        .vat
        .rules
        .iter_mut()
        .find(|r| r.id == "ing25")
        .expect("rule");
    // The receipt's own date lies inside the period. It is still not a
    // verified tax point, so the rule is not applied.
    rule.valid_from = Some("2026-01-01".to_string());
    rule.valid_to = Some("2026-12-31".to_string());
    let d = decide_one(subject(&cases, "Bränsle"), &entity, &masterdata);
    assert_refused(&d, FindingCode::UnresolvedVat);
    assert!(d
        .findings
        .iter()
        .any(|f| f.message.contains("no verified tax point")));
}

fn fixture_json(prefix: &str) -> serde_json::Value {
    let dir = repo(SYNTHETIC_ROOT);
    let path = fs::read_dir(&dir)
        .expect("root")
        .map(|e| e.expect("entry").path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
        })
        .expect("file");
    serde_json::from_slice(&fs::read(path).expect("read")).expect("json")
}

#[test]
fn vat_rule_validity_and_classification_are_validated_at_load() {
    let base = fixture_json("vat-rules-");
    let with = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut doc = base.clone();
        edit(&mut doc["rules"][0]);
        parse_vat_rules(&serde_json::to_vec(&doc).expect("bytes"))
    };
    assert!(with(&|_| {}).is_ok());
    assert!(with(&|r| r["valid_from"] = "2026-04-01".into()).is_ok());
    assert!(with(&|r| r["valid_from"] = "2026-4-1".into()).is_err());
    assert!(with(&|r| {
        r["valid_from"] = "2026-04-01".into();
        r["valid_to"] = "2026-03-31".into();
    })
    .is_err());
    // "No VAT" is never one anonymous bucket: a rate-0 rule says which kind.
    let zero = with(&|r| r["rates"] = serde_json::json!(["0"]));
    assert!(zero
        .expect_err("must be refused")
        .to_string()
        .contains("classification"));
    let classified = with(&|r| {
        r["rates"] = serde_json::json!(["0"]);
        r["classification"] = "undantagen".into();
    })
    .expect("loads");
    assert_eq!(
        classified.rules[0].classification.as_deref(),
        Some("undantagen")
    );
}

#[test]
fn a_rate_0_rule_never_posts_a_row_that_states_vat() {
    // ZERO-VAT-01 replaced "a rate-0 rule posts nothing": a classified rate-0
    // rule now posts a row WITHOUT VAT (tests/decide.rs). This row states
    // VAT, which contradicts the rule, so it is still never posted — now
    // with the finding that says why. Without a classification the rule
    // says nothing about which "no VAT" it is, and is not applied at all.
    let (cases, entity) = load("vat-zero", V13);
    let mut masterdata = md();
    let rule = masterdata
        .vat
        .rules
        .iter_mut()
        .find(|r| r.id == "ing25")
        .expect("rule");
    rule.rates = vec!["0".to_string()];
    rule.classification = Some("undantagen".to_string());
    let d = decide_one(subject(&cases, "Bränsle"), &entity, &masterdata);
    assert_refused(&d, FindingCode::VatMismatch);
    assert!(d
        .findings
        .iter()
        .any(|f| f.message.contains("carries no VAT")));

    let rule = masterdata
        .vat
        .rules
        .iter_mut()
        .find(|r| r.id == "ing25")
        .expect("rule");
    rule.classification = None;
    let d = decide_one(subject(&cases, "Bränsle"), &entity, &masterdata);
    assert_refused(&d, FindingCode::UnresolvedVat);
    assert!(d
        .findings
        .iter()
        .any(|f| f.message.contains("no classification")));
}

#[test]
fn requirements_are_validated_at_load() {
    let base = fixture_json("ruleset-");
    let with = |requires: serde_json::Value| {
        let mut doc = base.clone();
        doc["cases"][0]["requires"] = requires;
        parse_ruleset(&serde_json::to_vec(&doc).expect("bytes"))
    };
    assert!(with(serde_json::json!([{"fact": "business_use", "equals": "full"}])).is_ok());
    assert!(with(serde_json::json!([{"fact": "Business use", "equals": "full"}])).is_err());
    assert!(with(serde_json::json!([{"fact": "business_use", "equals": " "}])).is_err());
    assert!(with(serde_json::json!([
        {"fact": "business_use", "equals": "full"},
        {"fact": "business_use", "equals": "partial"}
    ]))
    .is_err());
    // A ruleset written before the field existed has none.
    assert!(parse_ruleset(&serde_json::to_vec(&base).expect("bytes"))
        .expect("loads")
        .cases
        .iter()
        .all(|c| c.requires.is_empty()));
}

// ---------------------------------------------------------------------------
// Snapshot 1.3 and the workspace
// ---------------------------------------------------------------------------

fn snapshot_with(fixture: &str, edit: &dyn Fn(&mut serde_json::Value)) -> Vec<u8> {
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(repo(fixture)).expect("fixture")).expect("json");
    edit(&mut doc);
    serde_json::to_vec(&doc).expect("bytes")
}

#[test]
fn the_two_facts_exist_in_schema_1_3_only_and_take_contract_values_only() {
    let ok = parse_snapshot(&fs::read(repo(V13)).expect("fixture")).expect("1.3 parses");
    assert!(ok
        .receipts
        .iter()
        .all(|r| r.business_use.as_deref() == Some("full")));
    assert_eq!(
        ok.income_entries
            .iter()
            .filter(|e| e.payment_destination.as_deref() == Some("company_account"))
            .count(),
        5
    );
    // Absent and null both mean "never asked".
    let silent = snapshot_with(V13, &|d| {
        d["receipts"][0]
            .as_object_mut()
            .expect("row")
            .remove("business_use");
        d["income_entries"][0]["payment_destination"] = serde_json::Value::Null;
    });
    let parsed = parse_snapshot(&silent).expect("parses");
    assert_eq!(parsed.receipts[0].business_use, None);
    assert_eq!(parsed.income_entries[0].payment_destination, None);

    let refused = [
        snapshot_with(V12, &|d| d["receipts"][0]["business_use"] = "full".into()),
        snapshot_with(V12, &|d| {
            d["income_entries"][0]["payment_destination"] = "company_account".into()
        }),
        snapshot_with(V13, &|d| d["receipts"][0]["business_use"] = "50".into()),
        snapshot_with(V13, &|d| {
            d["income_entries"][0]["payment_destination"] = "1930".into()
        }),
    ];
    for raw in refused {
        assert!(parse_snapshot(&raw).is_err());
    }
    // A destination belongs to a payment.
    let unpaid = snapshot_with(V13, &|d| {
        let rows = d["income_entries"].as_array_mut().expect("rows");
        let row = rows
            .iter_mut()
            .find(|e| e["payment_date"].is_null())
            .expect("an unpaid income");
        row["payment_destination"] = "company_account".into();
    });
    assert!(parse_snapshot(&unpaid).is_err());
}

#[test]
fn a_run_on_confirmed_facts_persists_and_verifies() {
    let db = TempDb::new("run-13");
    let mut ws = workspace(&db, V13);
    let evidence = run_engine(&mut ws, &md()).expect("run");
    let meta = ws.verify_run().expect("verifies");
    assert_eq!(meta.decision_sha256, evidence.run.decision_sha256);
    let keys: Vec<String> = ws
        .read_cases()
        .expect("cases")
        .into_iter()
        .filter(|c| c.source == "income")
        .filter_map(|c| c.counter_key)
        .collect();
    assert!(keys.iter().any(|k| k == "company_account"));
    assert!(keys.iter().all(|k| k != "betald"));
}

#[test]
fn a_workspace_written_before_the_facts_existed_is_refused() {
    let db = TempDb::new("old-file");
    let ws = workspace(&db, V12);
    ws.connection()
        .execute_batch("ALTER TABLE income_entries DROP COLUMN payment_destination")
        .expect("drop");
    ws.close().expect("close");
    let err = Workspace::open(&db.0).expect_err("must be refused");
    assert!(matches!(err, WorkspaceError::Corrupt(_)), "{err}");
    assert!(err.to_string().contains("older build"), "{err}");
}

// ---------------------------------------------------------------------------
// Named answers: the row's answers to control questions, by the name a rule
// case's requirement uses. The engine gives no name a meaning.
// ---------------------------------------------------------------------------

fn with_named(case: &EngineCase, json: Option<&str>) -> EngineCase {
    let mut c = case.clone();
    match &mut c.facts {
        SourceFacts::Receipt {
            confirmed_facts, ..
        }
        | SourceFacts::Income {
            confirmed_facts, ..
        } => *confirmed_facts = json.map(str::to_string),
    }
    c
}

fn md_requiring(case_id: &str, requires: Vec<Requirement>) -> Masterdata {
    let mut masterdata = md();
    masterdata
        .ruleset
        .cases
        .iter_mut()
        .find(|c| c.case_id == case_id)
        .expect("case")
        .requires = requires;
    masterdata
}

#[test]
fn a_control_question_is_confirmed_only_by_the_rows_own_named_answer() {
    let (cases, entity) = load("named-13", V13);
    let masterdata = md_requiring(
        "bransle.default",
        vec![
            requirement("business_use", "full"),
            requirement("forestry_of_business", "yes"),
        ],
    );
    let case = subject(&cases, "Bränsle");

    // Never asked, answered no, answered "don't know", another question
    // answered, a value that only looks alike: no voucher in any of them.
    for named in [
        None,
        Some(r#"{"forestry_of_business":"no"}"#),
        Some(r#"{"forestry_of_business":"unknown"}"#),
        Some(r#"{"equipment_for_business_work":"yes"}"#),
        Some(r#"{"forestry_of_business":"Yes"}"#),
        Some(r#"{"forestry_of_business":"yes "}"#),
        Some("not json"),
        Some(r#"["forestry_of_business","yes"]"#),
    ] {
        let d = decide_one(&with_named(case, named), &entity, &masterdata);
        assert_refused(&d, FindingCode::UnmappedCategory);
        assert!(
            d.findings
                .iter()
                .any(|f| f.message.contains("forestry_of_business=yes")),
            "{named:?}: {d:?}"
        );
    }

    let yes = with_named(case, Some(r#"{"forestry_of_business":"yes"}"#));
    let d = decide_one(&yes, &entity, &masterdata);
    assert_eq!(
        lines(&d),
        vec![
            ("5360", LineRole::Expense, 500_000, 0),
            ("2640", LineRole::InputVat, 125_000, 0),
            ("1930", LineRole::Counter, 0, 625_000),
        ]
    );
    // The named answer confirms its own question only: the business use is
    // still the row's own field.
    let d = decide_one(
        &with_business_use(&yes, Some("partial")),
        &entity,
        &masterdata,
    );
    assert_refused(&d, FindingCode::UnmappedCategory);
}

#[test]
fn a_named_answer_never_stands_in_for_a_field_of_the_row() {
    let (cases, entity) = load("named-reserved", V13);
    let masterdata = md_requiring("bransle.default", vec![requirement("business_use", "full")]);
    let case = with_business_use(subject(&cases, "Bränsle"), None);
    // The row was never asked; a named answer with the field's name is not it.
    let d = decide_one(
        &with_named(&case, Some(r#"{"business_use":"full"}"#)),
        &entity,
        &masterdata,
    );
    assert_refused(&d, FindingCode::UnmappedCategory);

    let paid = cases
        .iter()
        .find(|c| {
            matches!(
                &c.facts,
                SourceFacts::Income {
                    payment_date: Some(_),
                    ..
                }
            )
        })
        .expect("paid income");
    let silent = with_named(
        &with_destination(paid, None),
        Some(r#"{"payment_destination":"company_account"}"#),
    );
    assert_refused(
        &decide_one(&silent, &entity, &md()),
        FindingCode::UnresolvedCounterAccount,
    );
}

#[test]
fn named_answers_are_part_of_schema_1_3_only_and_are_plain_names_and_values() {
    let ok = snapshot_with(V13, &|d| {
        d["receipts"][0]["confirmed_facts"] = serde_json::json!({"forestry_of_business": "yes"});
        d["income_entries"][0]["confirmed_facts"] =
            serde_json::json!({"amounts_match_statement": "no"});
    });
    let parsed = parse_snapshot(&ok).expect("1.3 with named answers parses");
    assert_eq!(
        parsed.receipts[0]
            .confirmed_facts
            .get("forestry_of_business"),
        Some(&"yes".to_string())
    );
    assert!(parsed.receipts[1].confirmed_facts.is_empty());
    assert_eq!(parsed.income_entries[0].confirmed_facts.len(), 1);

    let bad: [serde_json::Value; 9] = [
        serde_json::json!({"Forestry": "yes"}),
        serde_json::json!({"1st": "yes"}),
        serde_json::json!({"": "yes"}),
        serde_json::json!({"forestry of business": "yes"}),
        serde_json::json!({"business_use": "full"}),
        serde_json::json!({"payment_destination": "company_account"}),
        serde_json::json!({"paid": "yes"}),
        serde_json::json!({"forestry_of_business": ""}),
        serde_json::json!({"forestry_of_business": " yes"}),
    ];
    for facts in bad {
        for table in ["receipts", "income_entries"] {
            let raw = snapshot_with(V13, &|d| d[table][0]["confirmed_facts"] = facts.clone());
            assert!(parse_snapshot(&raw).is_err(), "{table}: {facts}");
        }
    }
    for value in [
        serde_json::json!("yes"),
        serde_json::json!(["a"]),
        serde_json::json!({"a": 1}),
    ] {
        let raw = snapshot_with(V13, &|d| {
            d["receipts"][0]["confirmed_facts"] = value.clone()
        });
        assert!(parse_snapshot(&raw).is_err(), "{value}");
    }
    // An older snapshot that carries named answers is refused, not read.
    let older = snapshot_with(V12, &|d| {
        d["receipts"][0]["confirmed_facts"] = serde_json::json!({"forestry_of_business": "yes"});
    });
    assert!(parse_snapshot(&older).is_err());
    let empty = snapshot_with(V12, &|d| {
        d["receipts"][0]["confirmed_facts"] = serde_json::json!({})
    });
    assert!(parse_snapshot(&empty).is_ok(), "an empty map says nothing");
}

#[test]
fn named_answers_reach_the_decision_through_the_workspace_and_the_run_verifies() {
    let db = TempDb::new("named-run");
    let raw = snapshot_with(V13, &|d| {
        let rows = d["receipts"].as_array_mut().expect("receipts");
        for row in rows.iter_mut() {
            if row["category"] == "Bränsle" {
                row["confirmed_facts"] =
                    serde_json::json!({"forestry_of_business": "yes", "a_second": "no"});
            }
        }
    });
    let mut ws = Workspace::create(&db.0).expect("create");
    ws.ingest(&raw).expect("ingest");
    let stored = ws
        .read_receipts()
        .expect("receipts")
        .into_iter()
        .find(|r| r.category.as_deref() == Some("Bränsle"))
        .expect("row");
    assert_eq!(
        stored.confirmed_facts.as_deref(),
        Some(r#"{"a_second":"no","forestry_of_business":"yes"}"#),
        "sorted names, one spelling"
    );
    let masterdata = md_requiring(
        "bransle.default",
        vec![requirement("forestry_of_business", "yes")],
    );
    let cases = project_cases(&ws).expect("project");
    let entity = ws.read_entity().expect("entity");
    let d = decide_one(subject(&cases, "Bränsle"), &entity, &masterdata);
    assert_eq!(lines(&d).len(), 3, "{d:?}");
    run_engine(&mut ws, &masterdata).expect("run");
    drop(ws);
    Workspace::open(&db.0).expect("the stored run verifies on open");
}

// ---------------------------------------------------------------------------
// Found by the positive synthetic chain 2026-12-15: a row with several reasons
// for having no usable rule case carried UNMAPPED_CATEGORY more than once, and
// the workspace then refused the whole stored run as corrupt.
// ---------------------------------------------------------------------------

#[test]
fn a_row_with_several_reasons_for_no_rule_carries_the_code_once_and_the_run_is_stored() {
    for answer in ["partial", "unknown"] {
        let db = TempDb::new(&format!("one-code-{answer}"));
        let raw = snapshot_with(V13, &|d| {
            for row in d["receipts"].as_array_mut().expect("receipts").iter_mut() {
                // Every receipt: the ones under a case that requires a full use
                // (two reasons), the ones whose case has no account (two
                // reasons), and the rest (one reason).
                row["business_use"] = answer.into();
            }
        });
        let mut ws = Workspace::create(&db.0).expect("create");
        ws.ingest(&raw).expect("ingest");
        let masterdata = md_requiring_full_use("bransle.default");
        let cases = project_cases(&ws).expect("project");
        let entity = ws.read_entity().expect("entity");
        let mut two_reasons = 0;
        for case in cases
            .iter()
            .filter(|c| matches!(c.facts, SourceFacts::Receipt { .. }))
        {
            let d = decide_one(case, &entity, &masterdata);
            let codes: Vec<_> = d.findings.iter().map(|f| f.code).collect();
            let mut unique = codes.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(codes.len(), unique.len(), "{answer}: {d:?}");
            assert_refused(&d, FindingCode::UnmappedCategory);
            let f = d
                .findings
                .iter()
                .find(|f| f.code == FindingCode::UnmappedCategory)
                .expect("finding");
            assert!(
                f.message.contains(&format!("business use is {answer}")),
                "{f:?}"
            );
            if f.message.contains("; ") {
                two_reasons += 1;
            }
        }
        assert!(
            two_reasons >= 2,
            "{answer}: both two-reason shapes are in the fixture"
        );
        run_engine(&mut ws, &masterdata).expect("run");
        drop(ws);
        Workspace::open(&db.0).expect("the stored run verifies on open");
    }
}
