//! M1 — proof tests for the eleven engine requirements K1–K11 that SkogsKvitto's
//! ledger work rests on. Tests only: nothing here changes what the engine does.
//!
//! M2-DECIDE-01 added the `decide` command (`docs/decisions-contract.md`) beside
//! `export-sie`, whose behaviour and bytes are unchanged. Eight of the sixteen
//! known gaps below were closed by it and their tests replaced by proofs on the
//! decision document. M2-DECIDE-02 closed two more — a fingerprint per decision
//! and the binary's statement of its version and commit; the other six stand
//! untouched.
//!
//! Each test names the requirement it belongs to. Every row, name and amount is
//! invented: the base is the synthetic Testgården snapshot 1.2 and the tracked
//! synthetic masterdata, and the small snapshots below replace its rows with
//! made-up ones. No customer data, no real masterdata.
//!
//! Two kinds of test live here:
//!
//! * `m1_kNN_…` proves a property the requirement relies on.
//! * `m1_kNN_documents_known_gap_…` records what the engine does TODAY where a
//!   requirement is not met, or where the present behaviour has not been
//!   decided. Such a test states a fact, not a rule and not a wish. When the
//!   gap is closed on purpose the test is expected to fail, and it is then
//!   replaced by a proof of the new behaviour — the engine is not changed to
//!   make it pass. Every assertion in such a test says so when it fails.
//!
//! What is here, by requirement:
//!
//! * K1 — proven: same input, same bytes; an existing workspace or output file
//!   is refused, leaving no SI file and no manifest; an unknown option is
//!   refused; `decide` writes one decision document and nothing else. Gap: a
//!   late refusal of `export-sie` leaves the workspace file behind (`decide`
//!   removes the one it created: `tests/decide.rs`, M2-DECIDE-02).
//! * K2 — proven: the lines per source key, their order and sides; voucher
//!   numbers start at 1 in every export (also K10); the decision document
//!   carries the lines per source key, the same as the SI file's. (The export
//!   manifest still carries no lines; the format guard under K8 holds that.)
//! * K3 — proven: the cash method books a paid income on its payment date, the
//!   invoicing method on the row's date; the method is the same in the export
//!   context and the entity context; every `#VER` date is `booking_date`; the
//!   decision document carries the booking date and the rule that gave it.
//!   Gap: an unknown method value is accepted.
//! * K4 — proven, for `decide`: a payment outside the fiscal period stops only
//!   its own row, with a stable code and the row's key; one stop code concerns
//!   the period. `export-sie` still refuses the whole run, and those tests say
//!   so. Gap: the same rows are exported under the invoicing method.
//! * K5 — proven: a blocking finding excludes only its own row. Gap: one
//!   broken row stops the whole run.
//! * K6 — gaps only: a file built from draft rules carries no marker; an
//!   entity not registered for VAT gets no vouchers.
//! * K7 — proven: customer free text never becomes a voucher text or reaches
//!   an output of a successful run.
//! * K8 — proven: the digests on stdout are the digests of the files; the key
//!   sets of stdout and the manifest (one format guard); the decision document
//!   carries all nine provenance fields of the run; the bytes of the masterdata
//!   are inside the decision document's provenance; every decision has a
//!   fingerprint of its own beside the run's digest.
//! * K9 — proven: a rule account that may not be proposed stops the run; the
//!   writer refuses masterdata other than the run names.
//! * K10 — proven: a row alone gets the same decision as in the full year.
//! * K11 — proven: the golden values; the binary states its version and the
//!   commit its build stated.
//!
//! Not covered here:
//!
//! * That the booking date stands outside `decision_sha256`: the digest covers
//!   the dates the day is computed from, not the rule that computes it. Showing
//!   it needs two builds with different rules, which one test build cannot be.
//! * K3 with a missing method or a missing accounting profile.
//! * K4 for a receipt, or for a row whose own date is outside the period.
//! * Free text in the error path: `tests/cli_privacy.rs` owns that.
//! * The approved-rules path, and the Unix private-directory check.
//!
//! Notes:
//!
//! * For the integrator: the command line removes the file name and the file
//!   stem of every path it was given from its error text. A caller that names
//!   its files `snapshot.json`, `workspace.duckdb` or `export.SI` can therefore
//!   see those words of an engine error replaced or the detail redacted. Not
//!   pinned by a test here; the files below are named `m1-…` to stay clear of it.
//! * Most tests run the real compiled binary (`export-sie`, and `decide` where a
//!   proof is about the decision document), because that is the boundary
//!   SkogsKvitto uses. The ones that need a view the command line does
//!   not give (rule ids, the provenance check, the bound context) use the library.
//! * Each engine run leaves a workspace of several megabytes in the test's own
//!   temporary directory until the test ends (about 80 runs in the whole file).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chrono::NaiveDate;
use serde_json::{json, Value};
use sieverk::completeness::{completeness_report, CaseOutcome};
use sieverk::decode_sie_bytes;
use sieverk::engine::{run_engine, Exclusion};
use sieverk::export_context::VerifiedExportContext;
use sieverk::money::Ore;
use sieverk::ruleset::{load_masterdata, Masterdata};
use sieverk::sie_writer::{
    booking_date, write_sie4i, ExportMetadata, ProgramId, SieExport, SieWriteError,
};
use sieverk::vouchers::parse_vouchers;
use sieverk::workspace::{canonical_snapshot_bytes, Workspace};

const BIN: &str = env!("CARGO_BIN_EXE_sieverk");
const CRATE: &str = env!("CARGO_MANIFEST_DIR");
const SYNTHETIC_ROOT: &str = "fixtures/masterdata/synthetic/generated";
const TESTGARDEN: &str = "fixtures/snapshots/testgarden-2026-1.2.json";

/// The Testgården export (synthetic masterdata, `--generated-on 2026-09-10`).
const GOLDEN_SI_BYTES: usize = 789;
const GOLDEN_SI_SHA256: &str = "97a4447b2663d0df482ca7861d4508b8f21e36bed17786fd045dd18b4fc92440";
/// CONDITIONAL-RULES-01 changed this value on purpose (it was
/// `658908eb…668f`): receipt:18 and income:4 carry one more finding, and
/// receipt:18 is excluded as BLOCKING_FINDINGS instead of
/// ROUNDING_NOT_IMPLEMENTED. The SI file — size and digest above — is
/// byte-identical: the same four vouchers.
const GOLDEN_MANIFEST_SHA256: &str =
    "a87fdb8cf5eee739034da08b18f505e6b2c54549b35b94f74eacca5800faecc8";

/// Said by every assertion of a `documents_known_gap` test when it fails.
const GAP: &str = "this test documents a KNOWN GAP: what the engine does today. \
If it fails because the gap is being closed on purpose, the failure is expected: \
do not change the engine to make it pass, replace this test with a proof of the new behaviour";

/// Every key `export-sie` prints on success, in order.
const STDOUT_KEYS: [&str; 16] = [
    "snapshot_sha256",
    "decision_sha256",
    "entity_type",
    "identifier_kind",
    "fiscal_period",
    "vouchers",
    "accounts",
    "bytes",
    "si_sha256",
    "cases",
    "receipts",
    "income_entries",
    "excluded",
    "silent",
    "coverage",
    "manifest_sha256",
];
const MANIFEST_TOP_KEYS: [&str; 11] = [
    "cases",
    "chart_id",
    "decision_sha256",
    "engine_version",
    "format",
    "ruleset_status",
    "ruleset_version",
    "si_bytes",
    "si_sha256",
    "snapshot_sha256",
    "summary",
];
const MANIFEST_CASE_KEYS: [&str; 9] = [
    "amount_ore",
    "case_seq",
    "finding_codes",
    "outcome",
    "reason",
    "source",
    "source_key",
    "status",
    "ver_no",
];
/// Every key `decide` prints on success, in order.
const DECIDE_STDOUT_KEYS: [&str; 13] = [
    "snapshot_sha256",
    "masterdata_sha256",
    "decision_sha256",
    "engine_version",
    "engine_commit",
    "ruleset_version",
    "ruleset_status",
    "rows",
    "decisions",
    "stops",
    "body_sha256",
    "decisions_bytes",
    "decisions_sha256",
];
/// Every stop code a row of the decision document can carry.
const STOP_CODES: [&str; 6] = [
    "BLOCKING_FINDINGS",
    "BOOKING_DATE_OUTSIDE_FISCAL_PERIOD",
    "ENTITY_NOT_VAT_REGISTERED",
    "MANUAL_AUTOMATION",
    "ROUNDING_NOT_IMPLEMENTED",
    "VAT_BRANCH_NOT_IMPLEMENTED",
];
const PERIOD_STOP: &str = "BOOKING_DATE_OUTSIDE_FISCAL_PERIOD";
const EXCLUSION_REASONS: [&str; 5] = [
    "BLOCKING_FINDINGS",
    "ENTITY_NOT_VAT_REGISTERED",
    "MANUAL_AUTOMATION",
    "ROUNDING_NOT_IMPLEMENTED",
    "VAT_BRANCH_NOT_IMPLEMENTED",
];

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A fresh directory per test; removed on drop.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sieverk-m1-proofs-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("sandbox");
        // SIE-OUT-01: export-sie writes only into private directories.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        }
        Self { dir }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
    /// A copy of the tracked synthetic masterdata root, for tests that edit it.
    fn masterdata_copy(&self, name: &str) -> PathBuf {
        let to = self.path(name);
        fs::create_dir_all(&to).expect("md dir");
        for entry in fs::read_dir(repo(SYNTHETIC_ROOT)).expect("synthetic root") {
            let entry = entry.expect("entry");
            fs::copy(entry.path(), to.join(entry.file_name())).expect("copy md");
        }
        to
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn repo(rel: &str) -> PathBuf {
    Path::new(CRATE).join(rel)
}

fn masterdata() -> Masterdata {
    load_masterdata(&repo(SYNTHETIC_ROOT)).expect("synthetic masterdata")
}

fn testgarden_bytes() -> Vec<u8> {
    fs::read(repo(TESTGARDEN)).expect("fixture")
}

fn testgarden() -> Value {
    serde_json::from_slice(&testgarden_bytes()).expect("json")
}

fn to_bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).expect("serialise")
}

/// An invented receipt in the shape of the Testgården rows.
fn receipt(id: i64, category: &str, date: &str, net: &str, vat: &str, total: &str) -> Value {
    json!({
        "area": "ovrigt",
        "category": category,
        "category_context": {
            "investment_risk": false,
            "requires_business_share": true,
            "sensitive": false,
            "vat_check": false
        },
        "confirmed_at": "2026-09-30T12:00:00+02:00",
        "date": date,
        "entry_type": "expense",
        "has_image": false,
        "id": id,
        "net_amount": net,
        "note": "Invented receipt",
        "ordinal_number": id - 100,
        "payment_method": "company_account",
        "property_id": 1,
        "rounding_amount": "0.00",
        "source_key": format!("receipt:{id}"),
        "total_amount": total,
        "vat_amount": vat,
        "vendor": "Invented Supplier AB"
    })
}

/// An invented income entry in the shape of the Testgården rows.
fn income(id: i64, date: &str, paid: Option<&str>, ex: &str, vat: &str, inc: &str) -> Value {
    json!({
        "amount_ex_vat": ex,
        "amount_inc_vat": inc,
        "buyer_name": "Invented Buyer AB",
        "date": date,
        "description": "Invented delivery",
        "document_count": 0,
        "id": id,
        "income_type": "leveransvirke",
        "invoice_number": format!("INV-{id}"),
        "payment_date": paid,
        "property_id": 1,
        "source_key": format!("income:{id}"),
        "vat_amount": vat
    })
}

fn r1() -> Value {
    receipt(101, "Bränsle", "2026-03-14", "800.00", "200.00", "1000.00")
}
fn r2() -> Value {
    receipt(
        102,
        "Skogsvård",
        "2026-06-09",
        "12000.00",
        "3000.00",
        "15000.00",
    )
}
fn i1() -> Value {
    income(
        201,
        "2026-04-20",
        Some("2026-05-05"),
        "40000.00",
        "10000.00",
        "50000.00",
    )
}

/// The small invented snapshot: Testgården's entity and properties with two
/// receipts (101 Bränsle, 102 Skogsvård) and one paid income (201), then `edit`.
fn mini(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut v = testgarden();
    v["receipts"] = json!([r1(), r2()]);
    v["income_entries"] = json!([i1()]);
    edit(&mut v);
    to_bytes(&v)
}

fn set_method(v: &mut Value, method: &str) {
    v["entity"]["accounting_profile"]["bookkeeping_method"] = method.into();
}

/// Testgården with exactly one row left.
fn testgarden_single(kind: &str, row: &Value) -> Vec<u8> {
    let mut v = testgarden();
    v["receipts"] = json!([]);
    v["income_entries"] = json!([]);
    v[kind] = json!([row.clone()]);
    to_bytes(&v)
}

type Line = (String, i64);
/// (number, date, text, lines) of one `#VER`.
type VoucherView = (String, String, String, Vec<Line>);

fn line(account: &str, ore: i64) -> Line {
    (account.to_string(), ore)
}

fn lines_r1() -> Vec<Line> {
    vec![
        line("5360", 80_000),
        line("2640", 20_000),
        line("1930", -100_000),
    ]
}
fn lines_r2() -> Vec<Line> {
    vec![
        line("4470", 1_200_000),
        line("2640", 300_000),
        line("1930", -1_500_000),
    ]
}
fn lines_i1() -> Vec<Line> {
    vec![
        line("1930", 5_000_000),
        line("3420", -4_000_000),
        line("2610", -1_000_000),
    ]
}

/// The three vouchers of the small snapshot, with the income booked on `income_day`.
fn mini_vouchers(income_day: &str) -> Vec<VoucherView> {
    vec![
        ("1".into(), "20260314".into(), "Bränsle".into(), lines_r1()),
        (
            "2".into(),
            "20260609".into(),
            "Skogsvård".into(),
            lines_r2(),
        ),
        (
            "3".into(),
            income_day.into(),
            "leveransvirke".into(),
            lines_i1(),
        ),
    ]
}

fn voucher_views(si: &[u8]) -> Vec<VoucherView> {
    let text = decode_sie_bytes(si.to_vec());
    parse_vouchers(&text)
        .vouchers
        .iter()
        .map(|v| {
            assert_eq!(v.series, "", "blank series");
            (
                v.number.clone(),
                v.date.clone(),
                v.text.clone().unwrap_or_default(),
                v.rows
                    .iter()
                    .map(|t| (t.account.clone(), t.amount.0))
                    .collect(),
            )
        })
        .collect()
}

/// One `export-sie` process and everything it left behind.
struct Export {
    success: bool,
    stdout: String,
    stderr: String,
    workspace: PathBuf,
    out: PathBuf,
    manifest: PathBuf,
}

impl Export {
    fn si(&self) -> Vec<u8> {
        fs::read(&self.out).expect("SI file")
    }
    fn manifest_bytes(&self) -> Vec<u8> {
        fs::read(&self.manifest).expect("manifest file")
    }
    fn manifest_json(&self) -> Value {
        serde_json::from_slice(&self.manifest_bytes()).expect("manifest JSON")
    }
    fn kv(&self, key: &str) -> String {
        let prefix = format!("{key}=");
        self.stdout
            .lines()
            .find_map(|l| l.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("{key} missing on stdout: {}", self.stdout))
            .to_string()
    }
    fn vouchers(&self) -> Vec<VoucherView> {
        voucher_views(&self.si())
    }
    /// Success, with both files written.
    fn ok(self) -> Self {
        assert!(
            self.success,
            "expected success\n{}\n{}",
            self.stdout, self.stderr
        );
        assert!(self.stderr.is_empty(), "stderr on success: {}", self.stderr);
        assert!(self.out.exists() && self.manifest.exists(), "both outputs");
        self
    }
    /// `refused`, in a known-gap test: says what a success here would mean.
    fn refused_as_known_gap(self) -> Self {
        assert!(!self.success, "the run succeeded: {GAP}");
        self.refused()
    }
    /// Failure: nothing on stdout, a reason on stderr, neither output file.
    fn refused(self) -> Self {
        assert!(!self.success, "expected failure\n{}", self.stdout);
        assert!(self.stdout.is_empty(), "stdout on failure: {}", self.stdout);
        assert!(!self.stderr.is_empty(), "a failure explains itself");
        assert!(!self.out.exists(), "no SI file on failure");
        assert!(!self.manifest.exists(), "no manifest on failure");
        self
    }
}

fn run<I, S>(args: I, cwd: &Path) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(BIN)
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn sieverk")
}

fn export_args(snapshot: &Path, root: &Path, e: &Export) -> Vec<std::ffi::OsString> {
    vec![
        "export-sie".into(),
        "--snapshot".into(),
        snapshot.into(),
        "--root".into(),
        root.into(),
        "--workspace".into(),
        e.workspace.clone().into(),
        "--out".into(),
        e.out.clone().into(),
        "--manifest".into(),
        e.manifest.clone().into(),
        "--generated-on".into(),
        "2026-09-10".into(),
    ]
}

/// The paths one run named `tag` uses inside the sandbox (nothing is created).
///
/// The names carry an `m1-` prefix on purpose: the command line scrubs the file
/// name and the file stem of every path it was given out of its error text
/// (case-insensitively, from three characters), so a file called `out.SI` turns
/// "outside the fiscal period" into a redacted message. A stem like `m1-after`
/// occurs in no message, so the tests below see the engine's own wording.
fn planned(sb: &Sandbox, tag: &str) -> Export {
    Export {
        success: false,
        stdout: String::new(),
        stderr: String::new(),
        workspace: sb.path(&format!("m1-{tag}.duckdb")),
        out: sb.path(&format!("m1-{tag}.SI")),
        manifest: sb.path(&format!("m1-{tag}.manifest.json")),
    }
}

/// `export-sie` on `snapshot` with masterdata `root`; every run gets its own
/// workspace and output names, so no workspace is ever reused.
fn export_with(sb: &Sandbox, tag: &str, snapshot: &[u8], root: &Path) -> Export {
    let snap = sb.path(&format!("m1-{tag}.snapshot.json"));
    fs::write(&snap, snapshot).expect("write snapshot");
    let mut e = planned(sb, tag);
    let out = run(export_args(&snap, root, &e), &sb.dir);
    e.success = out.status.success();
    e.stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    e.stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    e
}

fn export(sb: &Sandbox, tag: &str, snapshot: &[u8]) -> Export {
    export_with(sb, tag, snapshot, &repo(SYNTHETIC_ROOT))
}

/// One `decide` process and everything it left behind.
struct Decide {
    success: bool,
    stdout: String,
    stderr: String,
    workspace: PathBuf,
    decisions: PathBuf,
}

impl Decide {
    /// Success, with the decision document written.
    fn ok(self) -> Self {
        assert!(
            self.success,
            "expected success\n{}\n{}",
            self.stdout, self.stderr
        );
        assert!(self.stderr.is_empty(), "stderr on success: {}", self.stderr);
        assert!(self.decisions.exists(), "the decision document");
        self
    }
    fn bytes(&self) -> Vec<u8> {
        fs::read(&self.decisions).expect("decision document")
    }
    fn doc(&self) -> Value {
        serde_json::from_slice(&self.bytes()).expect("decision document JSON")
    }
    fn kv(&self, key: &str) -> String {
        let prefix = format!("{key}=");
        self.stdout
            .lines()
            .find_map(|l| l.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("{key} missing on stdout: {}", self.stdout))
            .to_string()
    }
}

/// `decide` on `snapshot` with masterdata `root`; its own workspace and output.
fn decide_with(sb: &Sandbox, tag: &str, snapshot: &[u8], root: &Path) -> Decide {
    let snap = sb.path(&format!("m1-{tag}.decide-input.json"));
    fs::write(&snap, snapshot).expect("write snapshot");
    let workspace = sb.path(&format!("m1-{tag}.decide.duckdb"));
    let decisions = sb.path(&format!("m1-{tag}.decisions.json"));
    let out = run(
        [
            OsStr::new("decide"),
            OsStr::new("--snapshot"),
            snap.as_os_str(),
            OsStr::new("--root"),
            root.as_os_str(),
            OsStr::new("--workspace"),
            workspace.as_os_str(),
            OsStr::new("--decisions"),
            decisions.as_os_str(),
        ],
        &sb.dir,
    );
    Decide {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        workspace,
        decisions,
    }
}

fn decide(sb: &Sandbox, tag: &str, snapshot: &[u8]) -> Decide {
    decide_with(sb, tag, snapshot, &repo(SYNTHETIC_ROOT))
}

/// The row of `source_key` in a decision document.
fn doc_row<'a>(doc: &'a Value, source_key: &str) -> &'a Value {
    doc["body"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["source_key"] == source_key)
        .unwrap_or_else(|| panic!("{source_key} not in the decision document"))
}

/// An amount of the decision document: a string with exactly two decimals.
fn doc_ore(v: &Value) -> i64 {
    let text = v.as_str().expect("an amount is a string");
    let (_, decimals) = text.split_once('.').expect("two decimals");
    assert_eq!(decimals.len(), 2, "{text}");
    Ore::parse(text).expect("amount").0
}

/// The lines of a decision row as the SI file writes them (debit +, credit −).
fn doc_lines(row: &Value) -> Vec<Line> {
    row["decision"]["lines"]
        .as_array()
        .unwrap_or_else(|| panic!("{row} has no decision"))
        .iter()
        .map(|l| {
            let (debit, credit) = (doc_ore(&l["debit"]), doc_ore(&l["credit"]));
            assert!(
                (debit > 0) != (credit > 0),
                "exactly one side is positive: {l}"
            );
            (
                l["account"].as_str().expect("account").to_string(),
                debit - credit,
            )
        })
        .collect()
}

fn manifest_case<'a>(manifest: &'a Value, source_key: &str) -> &'a Value {
    manifest["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|c| c["source_key"] == source_key)
        .unwrap_or_else(|| panic!("{source_key} not in the manifest"))
}

fn keys_of(v: &Value) -> Vec<String> {
    v.as_object().expect("object").keys().cloned().collect()
}

fn sorted(keys: &[&str]) -> Vec<String> {
    let mut k: Vec<String> = keys.iter().map(|s| s.to_string()).collect();
    k.sort();
    k
}

/// The lines of the voucher the manifest assigns to `source_key`.
fn lines_of(manifest: &Value, vouchers: &[VoucherView], source_key: &str) -> Vec<Line> {
    let no = manifest_case(manifest, source_key)["ver_no"]
        .as_u64()
        .unwrap_or_else(|| panic!("{source_key} has no voucher"))
        .to_string();
    vouchers
        .iter()
        .find(|v| v.0 == no)
        .unwrap_or_else(|| panic!("voucher {no} not in the file"))
        .3
        .clone()
}

/// SHA-256 through DuckDB, the same function the engine uses for its digests
/// (the crate has no hashing dependency and gets none here).
struct Sha256(Workspace);

impl Sha256 {
    fn new(sb: &Sandbox) -> Self {
        Self(Workspace::create(&sb.path("m1-sha256-helper.duckdb")).expect("helper workspace"))
    }
    fn hex(&self, bytes: &[u8]) -> String {
        self.0.sha256_hex(bytes).expect("sha256")
    }
}

/// The library path: create → ingest → engine → bind.
fn run_lib(db: &Path, raw: &[u8], md: &Masterdata) -> (Workspace, VerifiedExportContext) {
    let mut ws = Workspace::create(db).expect("create");
    let ingested = ws.ingest_snapshot(raw).expect("ingest_snapshot");
    run_engine(&mut ws, md).expect("run_engine");
    let ctx = VerifiedExportContext::bind(&ingested, &ws).expect("bind");
    (ws, ctx)
}

fn meta() -> ExportMetadata {
    ExportMetadata {
        generated_on: NaiveDate::from_ymd_opt(2026, 9, 10).expect("date"),
        program: ProgramId {
            name: "SIEverk".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
    }
}

fn write(ws: &Workspace, md: &Masterdata, ctx: &VerifiedExportContext) -> SieExport {
    write_sie4i(ws, md, ctx, &meta()).expect("export")
}

fn edit_json(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut v: Value = serde_json::from_slice(&fs::read(path).expect("read json")).expect("json");
    edit(&mut v);
    fs::write(path, serde_json::to_vec_pretty(&v).expect("serialise")).expect("write json");
}

fn chart_file(root: &Path) -> PathBuf {
    fs::read_dir(root)
        .expect("masterdata root")
        .map(|e| e.expect("entry").path())
        .find(|p| {
            p.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.starts_with("chart-"))
        })
        .expect("chart file")
}

// ---------------------------------------------------------------------------
// K1 — the command boundary (a future `decide` must keep these properties)
// ---------------------------------------------------------------------------

// K1. `decide` is a command of its own: it writes one decision document and
// nothing else — no SI file, no manifest — and prints evidence only. (Replaces
// the known gap "there is no `decide` command".) Invented data.
#[test]
fn m1_k01_decide_writes_one_decision_document_and_nothing_else() {
    let sb = Sandbox::new("k01-decide");
    let d = decide(&sb, "run", &mini(|_| {})).ok();
    let keys: Vec<&str> = d
        .stdout
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
        .collect();
    assert_eq!(keys, DECIDE_STDOUT_KEYS);
    assert_eq!(d.kv("rows"), "3");
    assert_eq!(d.kv("decisions"), "3");
    assert_eq!(d.kv("stops"), "0");
    assert_eq!(d.kv("engine_version"), env!("CARGO_PKG_VERSION"));

    let doc = d.doc();
    assert_eq!(doc["format"], "sieverk-decisions/1");
    assert_eq!(
        keys_of(&doc),
        sorted(&["body", "format", "provenance"]),
        "the top level"
    );
    let rows = doc["body"]["rows"].as_array().expect("rows");
    let row_keys: Vec<&str> = rows
        .iter()
        .map(|r| r["source_key"].as_str().expect("source_key"))
        .collect();
    assert_eq!(row_keys, ["receipt:101", "receipt:102", "income:201"]);

    // Nothing but the input, the workspace (and DuckDB's own side files next
    // to it) and the decision document: no SI file, no manifest.
    let workspace_name = d.workspace.file_name().expect("name").to_string_lossy();
    let mut others: Vec<String> = fs::read_dir(&sb.dir)
        .expect("sandbox")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with(workspace_name.as_ref()))
        .collect();
    others.sort();
    assert_eq!(
        others,
        ["m1-run.decide-input.json", "m1-run.decisions.json"],
        "files left by decide"
    );
}

// K1. Known gap: a LATE refusal leaves the workspace file behind. The workspace
// is created before the snapshot is read and nothing removes it, so what a
// refusal guarantees is "no SI file and no manifest" — not "nothing on disk".
// The refusal used here is the one in K4 (a payment outside the fiscal period).
// This is `export-sie`, unchanged; `decide` removes the workspace it created
// (`d02_a_refused_run_removes_its_own_work_files_and_nothing_else`).
// Invented data.
#[test]
fn m1_k01_documents_known_gap_a_late_refusal_leaves_the_workspace_file_behind() {
    let sb = Sandbox::new("k01-late");
    let late = paid_outside(202, "2026-12-18", "2027-01-08");
    let raw = mini(|v| v["income_entries"] = json!([i1(), late]));
    let e = export(&sb, "run", &raw).refused_as_known_gap();
    assert!(
        e.workspace.exists(),
        "no workspace file is left after a late refusal: {GAP}"
    );
}

// K1 (and the review's "same input, same bytes"): two independent runs of the
// same input give byte-identical SI file, manifest and stdout. Synthetic data.
#[test]
fn m1_k01_same_input_gives_the_same_bytes_in_two_independent_runs() {
    let sb = Sandbox::new("k01-determinism");
    for (tag, raw) in [("full", testgarden_bytes()), ("mini", mini(|_| {}))] {
        let a = export(&sb, &format!("{tag}-a"), &raw).ok();
        let b = export(&sb, &format!("{tag}-b"), &raw).ok();
        assert_eq!(a.si(), b.si(), "{tag}: SI bytes");
        assert_eq!(a.manifest_bytes(), b.manifest_bytes(), "{tag}: manifest");
        assert_eq!(a.stdout, b.stdout, "{tag}: stdout");
    }
}

// K1. A file that already exists at the workspace path is refused; no SI file
// and no manifest are written and the file is left as it was. The placeholder is plain text, not
// a workspace from an earlier run. Invented data.
#[test]
fn m1_k01_an_existing_file_at_the_workspace_path_is_refused_and_nothing_is_written() {
    let sb = Sandbox::new("k01-workspace");
    let placeholder = b"placeholder - not a workspace\n";
    fs::write(planned(&sb, "run").workspace, placeholder).expect("placeholder");
    let e = export(&sb, "run", &mini(|_| {})).refused();
    assert!(
        e.stderr
            .contains("the workspace already exists — refusing to reuse or overwrite it"),
        "{}",
        e.stderr
    );
    assert_eq!(fs::read(&e.workspace).expect("placeholder"), placeholder);
}

// K1. An existing output file is never overwritten (`create_new`), and the
// manifest is not left behind either. Invented data.
#[test]
fn m1_k01_an_existing_output_file_is_never_overwritten_and_no_manifest_is_left() {
    let sb = Sandbox::new("k01-out");
    let placeholder = b"placeholder - an existing file\n";
    fs::write(planned(&sb, "run").out, placeholder).expect("placeholder");
    let e = export(&sb, "run", &mini(|_| {}));
    assert!(!e.success && e.stdout.is_empty(), "{}", e.stdout);
    assert!(
        e.stderr.starts_with("could not create the output file: "),
        "{}",
        e.stderr
    );
    assert_eq!(fs::read(&e.out).expect("placeholder"), placeholder);
    assert!(!e.manifest.exists(), "no manifest");
}

// K1. An unknown option is refused; nothing is written. Invented data.
#[test]
fn m1_k01_an_unknown_option_is_refused() {
    let sb = Sandbox::new("k01-option");
    let snap = sb.path("m1-input.json");
    fs::write(&snap, mini(|_| {})).expect("snapshot");
    let e = planned(&sb, "run");
    let mut args = export_args(&snap, &repo(SYNTHETIC_ROOT), &e);
    args.push("--company-name".into());
    args.push("Invented Name".into());
    let out = run(args, &sb.dir);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("usage: sieverk export-sie"),
        "usage: {stderr}"
    );
    assert!(!e.workspace.exists() && !e.out.exists() && !e.manifest.exists());
}

// ---------------------------------------------------------------------------
// K2 — lines per source key
// ---------------------------------------------------------------------------

// K2. The lines of each decision, per source key, in line order and with sign
// (debit +, credit −); every voucher balances and its debit side is the
// manifest's amount. Synthetic Testgården.
#[test]
fn m1_k02_lines_per_source_key() {
    let sb = Sandbox::new("k02-testgarden");
    let e = export(&sb, "run", &testgarden_bytes()).ok();
    let manifest = e.manifest_json();
    let vouchers = e.vouchers();

    let expected: [(&str, Vec<Line>); 4] = [
        (
            "receipt:1",
            vec![
                line("5360", 500_000),
                line("2640", 125_000),
                line("1930", -625_000),
            ],
        ),
        (
            "receipt:4",
            vec![
                line("4470", 2_500_000),
                line("2640", 625_000),
                line("1930", -3_125_000),
            ],
        ),
        (
            "income:2",
            vec![
                line("1930", 12_000_000),
                line("3420", -9_600_000),
                line("2610", -2_400_000),
            ],
        ),
        (
            "income:6",
            vec![
                line("1930", 4_750_000),
                line("3420", -3_800_000),
                line("2610", -950_000),
            ],
        ),
    ];
    for (key, lines) in &expected {
        assert_eq!(&lines_of(&manifest, &vouchers, key), lines, "{key}");
    }
    let with_voucher: BTreeSet<&str> = manifest["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .filter(|c| c["outcome"] == "voucher")
        .map(|c| c["source_key"].as_str().expect("source_key"))
        .collect();
    assert_eq!(
        with_voucher,
        expected.iter().map(|(k, _)| *k).collect::<BTreeSet<_>>()
    );

    // Every voucher balances, and its debit side is the manifest's amount.
    for v in &vouchers {
        assert_eq!(v.3.iter().map(|l| l.1).sum::<i64>(), 0, "voucher {}", v.0);
        let debit: i64 = v.3.iter().map(|l| l.1).filter(|o| *o > 0).sum();
        let case = manifest["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|c| c["ver_no"].as_u64().map(|n| n.to_string()) == Some(v.0.clone()))
            .expect("case of the voucher");
        assert_eq!(case["amount_ore"].as_i64(), Some(debit), "voucher {}", v.0);
    }
}

// K2. The decision document carries the lines of every decision under its
// source key — account, role, debit and credit as exact decimal strings — and
// they are the lines of the `#VER` that `export-sie` writes for the same row.
// (Replaces the known gap "the manifest carries no lines": the export manifest
// is unchanged and still carries none; the format guard under K8 holds its
// keys.) Synthetic Testgården.
#[test]
fn m1_k02_the_decision_document_carries_the_lines_per_source_key() {
    let sb = Sandbox::new("k02-decide");
    let raw = testgarden_bytes();
    let doc = decide(&sb, "run", &raw).ok().doc();
    let e = export(&sb, "run", &raw).ok();
    let manifest = e.manifest_json();
    let vouchers = e.vouchers();

    // (account, role, debit, credit) per line.
    type DocLine = (&'static str, &'static str, &'static str, &'static str);
    let expected: [(&str, [DocLine; 3]); 4] = [
        (
            "receipt:1",
            [
                ("5360", "expense", "5000.00", "0.00"),
                ("2640", "input_vat", "1250.00", "0.00"),
                ("1930", "counter", "0.00", "6250.00"),
            ],
        ),
        (
            "receipt:4",
            [
                ("4470", "expense", "25000.00", "0.00"),
                ("2640", "input_vat", "6250.00", "0.00"),
                ("1930", "counter", "0.00", "31250.00"),
            ],
        ),
        (
            "income:2",
            [
                ("1930", "counter", "120000.00", "0.00"),
                ("3420", "income", "0.00", "96000.00"),
                ("2610", "output_vat", "0.00", "24000.00"),
            ],
        ),
        (
            "income:6",
            [
                ("1930", "counter", "47500.00", "0.00"),
                ("3420", "income", "0.00", "38000.00"),
                ("2610", "output_vat", "0.00", "9500.00"),
            ],
        ),
    ];
    for (key, lines) in &expected {
        let row = doc_row(&doc, key);
        assert_eq!(row["outcome"], "decision", "{key}");
        let found: Vec<(String, String, String, String)> = row["decision"]["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .enumerate()
            .map(|(i, l)| {
                assert_eq!(l["line_no"], i, "{key}: line order");
                let text = |k: &str| l[k].as_str().expect("a string").to_string();
                (text("account"), text("role"), text("debit"), text("credit"))
            })
            .collect();
        let wanted: Vec<(String, String, String, String)> = lines
            .iter()
            .map(|(a, r, d, c)| (a.to_string(), r.to_string(), d.to_string(), c.to_string()))
            .collect();
        assert_eq!(found, wanted, "{key}");
        // The same lines as the voucher of this row in the SI file.
        assert_eq!(
            doc_lines(row),
            lines_of(&manifest, &vouchers, key),
            "{key}: decide and export-sie"
        );
    }
    // Exactly the rows with a voucher have a decision; every other row is a stop.
    for row in doc["body"]["rows"].as_array().expect("rows") {
        let key = row["source_key"].as_str().expect("source_key");
        let has_voucher = manifest_case(&manifest, key)["outcome"] == "voucher";
        assert_eq!(row["outcome"] == "decision", has_voucher, "{key}");
        assert_eq!(row["decision"].is_null(), !has_voucher, "{key}");
        assert_eq!(row["stop"].is_null(), has_voucher, "{key}");
    }
}

// K2. Line order and sides on invented rows: a receipt is cost D, input VAT D,
// counter account C; an income is counter account D, revenue C, output VAT C.
#[test]
fn m1_k02_line_order_and_sides_for_receipts_and_income() {
    let sb = Sandbox::new("k02-mini");
    let e = export(&sb, "run", &mini(|_| {})).ok();
    assert_eq!(e.kv("vouchers"), "3");
    assert_eq!(e.kv("excluded"), "0");
    assert_eq!(e.kv("coverage"), "full");
    let manifest = e.manifest_json();
    let vouchers = e.vouchers();
    assert_eq!(lines_of(&manifest, &vouchers, "receipt:101"), lines_r1());
    assert_eq!(lines_of(&manifest, &vouchers, "receipt:102"), lines_r2());
    assert_eq!(lines_of(&manifest, &vouchers, "income:201"), lines_i1());
}

// ---------------------------------------------------------------------------
// K3 — the booking date
// ---------------------------------------------------------------------------

// K3 (and the review's "booking-date rule under the cash method"): a paid
// income is booked on its payment date; receipts keep their own date.
// Invented data.
#[test]
fn m1_k03_cash_method_books_a_paid_income_on_its_payment_date() {
    let sb = Sandbox::new("k03-cash");
    let e = export(&sb, "run", &mini(|_| {})).ok();
    assert_eq!(e.vouchers(), mini_vouchers("20260505"));
}

// K3. The same rows under the invoicing method: the income is booked on its
// own date; the lines are the same. Invented data.
#[test]
fn m1_k03_invoice_method_books_the_same_income_on_its_own_date() {
    let sb = Sandbox::new("k03-invoice");
    let e = export(&sb, "run", &mini(|v| set_method(v, "invoice"))).ok();
    assert_eq!(e.vouchers(), mini_vouchers("20260420"));
}

// K3. Known gap (an observation, not a rule): a method value the engine does
// not know is accepted, and the rows are then booked on their own dates.
// Whether an unknown value should be accepted at all has not been decided; the
// test only records what happens today. Invented data.
#[test]
fn m1_k03_documents_known_gap_an_unknown_method_value_is_accepted() {
    let sb = Sandbox::new("k03-unknown");
    let e = export(&sb, "run", &mini(|v| set_method(v, "invented-method")));
    assert!(e.success, "an unknown method value was refused: {GAP}");
    assert_eq!(
        e.vouchers(),
        mini_vouchers("20260420"),
        "the rows are not booked on their own dates: {GAP}"
    );
}

// K3. The decision document carries the booking date of every decision and the
// rule that gave it, and the date is the one on the row's `#VER`. (Replaces the
// known gap "the booking date is only in the SI file": stdout and the manifest
// of `export-sie` are unchanged and still carry no day.) Invented data.
#[test]
fn m1_k03_the_decision_document_carries_the_booking_date_and_its_rule() {
    let sb = Sandbox::new("k03-decide");
    for (method, income_day, income_rule) in [
        ("cash", "2026-05-05", "SIE-DATE-01.payment_date"),
        ("invoice", "2026-04-20", "SIE-DATE-01.row_date"),
    ] {
        let raw = mini(|v| set_method(v, method));
        let doc = decide(&sb, method, &raw).ok().doc();
        let e = export(&sb, method, &raw).ok();
        let manifest = e.manifest_json();
        let vouchers = e.vouchers();
        for (key, day, rule) in [
            ("receipt:101", "2026-03-14", "SIE-DATE-01.row_date"),
            ("receipt:102", "2026-06-09", "SIE-DATE-01.row_date"),
            ("income:201", income_day, income_rule),
        ] {
            let decision = &doc_row(&doc, key)["decision"];
            assert_eq!(decision["booking_date"], day, "{method}: {key}");
            assert_eq!(decision["booking_date_rule"], rule, "{method}: {key}");
            let no = manifest_case(&manifest, key)["ver_no"]
                .as_u64()
                .expect("ver_no")
                .to_string();
            let voucher = vouchers.iter().find(|v| v.0 == no).expect("voucher");
            assert_eq!(voucher.1, day.replace('-', ""), "{method}: {key}: #VER");
        }
        // The outputs of `export-sie` still carry no day.
        let manifest_text = String::from_utf8(e.manifest_bytes()).expect("utf8");
        assert!(!manifest_text.contains(income_day) && !e.stdout.contains(income_day));
    }
}

// K3. The bookkeeping method in the bound export context is always the value
// in the workspace's entity context — the two sources a future `decide` could
// read the method from never disagree. Synthetic Testgården.
#[test]
fn m1_k03_method_in_the_export_context_equals_the_method_in_the_entity_context() {
    let sb = Sandbox::new("k03-method");
    let md = masterdata();
    for method in ["cash", "invoice", "invented-method"] {
        let mut v = testgarden();
        set_method(&mut v, method);
        let (ws, ctx) = run_lib(&sb.path(&format!("{method}.duckdb")), &to_bytes(&v), &md);
        let entity = ws.read_entity().expect("entity");
        assert_eq!(ctx.bookkeeping_method(), Some(method));
        assert_eq!(entity.bookkeeping_method.as_deref(), Some(method));
    }
}

// K3. The date on every `#VER` is exactly `booking_date` of the case the
// voucher comes from — the value a decision document must repeat.
// Synthetic Testgården, both methods.
#[test]
fn m1_k03_every_ver_date_is_the_booking_date_of_its_case() {
    let sb = Sandbox::new("k03-ver");
    let md = masterdata();
    for method in ["cash", "invoice"] {
        let mut v = testgarden();
        set_method(&mut v, method);
        let (ws, ctx) = run_lib(&sb.path(&format!("{method}.duckdb")), &to_bytes(&v), &md);
        let out = write(&ws, &md, &ctx);
        let cases = ws.read_cases().expect("cases");
        let vouchers = voucher_views(&out.bytes);
        assert_eq!(vouchers.len(), out.voucher_case_seqs.len(), "{method}");
        assert!(!vouchers.is_empty(), "{method}");
        for (voucher, seq) in vouchers.iter().zip(&out.voucher_case_seqs) {
            let case = cases
                .iter()
                .find(|c| c.case_seq == *seq)
                .expect("case of the voucher");
            let day = booking_date(case, ctx.bookkeeping_method())
                .format("%Y%m%d")
                .to_string();
            assert_eq!(voucher.1, day, "{method}: case_seq {seq}");
        }
    }
}

// ---------------------------------------------------------------------------
// K4 — outside the fiscal period
// ---------------------------------------------------------------------------

fn paid_outside(id: i64, date: &str, paid: &str) -> Value {
    income(id, date, Some(paid), "8000.00", "2000.00", "10000.00")
}

// K4. In `decide`, one income paid outside the fiscal period under the cash
// method stops only its own row: the other three rows get their decisions.
// (Replaces the known gap "a payment outside the fiscal period stops the whole
// run". `export-sie` is unchanged: it still refuses the whole run, with no SI
// file and no manifest, and the last lines say so.) Invented data.
#[test]
fn m1_k04_a_payment_outside_the_fiscal_period_stops_only_its_own_row_in_decide() {
    let sb = Sandbox::new("k04-outside");
    for (tag, row, key) in [
        (
            "after",
            paid_outside(202, "2026-12-18", "2027-01-08"),
            "income:202",
        ),
        (
            "before",
            paid_outside(203, "2026-01-07", "2025-12-30"),
            "income:203",
        ),
    ] {
        let raw = mini(|v| v["income_entries"] = json!([i1(), row]));
        let d = decide(&sb, tag, &raw).ok();
        assert_eq!(d.kv("rows"), "4", "{tag}");
        assert_eq!(d.kv("decisions"), "3", "{tag}");
        assert_eq!(d.kv("stops"), "1", "{tag}");
        let doc = d.doc();
        let stopped = doc_row(&doc, key);
        assert_eq!(stopped["outcome"], "stop", "{tag}");
        assert_eq!(stopped["stop"]["code"], PERIOD_STOP, "{tag}");
        assert!(stopped["decision"].is_null(), "{tag}: no lines for the row");
        assert_eq!(doc_lines(doc_row(&doc, "receipt:101")), lines_r1(), "{tag}");
        assert_eq!(doc_lines(doc_row(&doc, "receipt:102")), lines_r2(), "{tag}");
        assert_eq!(doc_lines(doc_row(&doc, "income:201")), lines_i1(), "{tag}");

        // Unchanged: the export refuses the whole run and names the fourth row.
        let e = export(&sb, tag, &raw).refused();
        assert!(e.stderr.starts_with("case 3: "), "{tag}: {}", e.stderr);
    }
}

// K4. In `decide` the period stop is data a program can branch on: a stable
// code, the row's source key, and the day and rule that put the row outside the
// period — no free text. (Replaces the known gap "the period refusal gives its
// reason as free text only". `export-sie` is unchanged: its refusal is still
// the writer's fixed sentence, and the last lines say so.) Invented data.
#[test]
fn m1_k04_the_period_stop_has_a_stable_code_and_names_its_row() {
    let sb = Sandbox::new("k04-reason");
    let late = paid_outside(202, "2026-12-18", "2027-01-08");
    let raw = mini(|v| v["income_entries"] = json!([i1(), late]));
    let doc = decide(&sb, "run", &raw).ok().doc();
    let row = doc_row(&doc, "income:202");
    assert_eq!(row["source"], "income");
    assert_eq!(row["case_seq"], 3);
    assert_eq!(
        row["stop"],
        json!({
            "booking_date": "2027-01-08",
            "booking_date_rule": "SIE-DATE-01.payment_date",
            "code": PERIOD_STOP,
        })
    );
    assert_eq!(doc["body"]["summary"]["stops"], 1);
    assert_eq!(doc["body"]["summary"]["stops_by_code"][PERIOD_STOP], 1);
    assert_eq!(
        doc["body"]["snapshot"]["fiscal_period"],
        json!({"end": "2026-12-31", "start": "2026-01-01"})
    );

    let e = export(&sb, "run", &raw).refused();
    assert_eq!(
        e.stderr.trim_end(),
        "case 3: voucher date is outside the fiscal period"
    );
}

// K4. Known gap (an observation, not a rule): under the invoicing method the
// same rows are exported, each on its own date — so an income settled in
// December and paid in January is booked in the settlement year. Whether that
// is right at a year end is an open accounting question which this test does
// not answer; it only records what the engine does today, and shows that the
// stop above comes from the booking day, not from the row. Invented data.
#[test]
fn m1_k04_documents_known_gap_the_same_rows_are_exported_under_the_invoicing_method() {
    let sb = Sandbox::new("k04-invoice");
    let late = paid_outside(202, "2026-12-18", "2027-01-08");
    let raw = mini(|v| {
        set_method(v, "invoice");
        v["income_entries"] = json!([i1(), late]);
    });
    let e = export(&sb, "run", &raw);
    assert!(e.success, "the rows are no longer exported: {GAP}");
    assert_eq!(e.kv("vouchers"), "4", "{GAP}");
    let days: Vec<(String, String)> = e.vouchers().into_iter().map(|v| (v.0, v.1)).collect();
    assert_eq!(
        days.get(2),
        Some(&("3".to_string(), "20260420".to_string())),
        "{GAP}"
    );
    assert_eq!(
        days.get(3),
        Some(&("4".to_string(), "20261218".to_string())),
        "{GAP}"
    );
}

// K4. One stop code of the decision document concerns the fiscal period, and
// the set of stop codes is exactly six: the engine's five exclusion reasons and
// that one. (Replaces the known gap "no exclusion reason concerns the fiscal
// period". The engine's exclusion reasons and the reasons the export manifest
// prints are unchanged — still five, none about the period.) Invented data.
#[test]
fn m1_k04_one_stop_code_concerns_the_fiscal_period() {
    let sb = Sandbox::new("k04-reasons");
    let raw = mini(|_| {});
    let doc = decide(&sb, "run", &raw).ok().doc();
    let by_code = &doc["body"]["summary"]["stops_by_code"];
    assert_eq!(keys_of(by_code), sorted(&STOP_CODES));
    let about_the_period: Vec<&str> = STOP_CODES
        .iter()
        .copied()
        .filter(|c| c.to_lowercase().contains("period"))
        .collect();
    assert_eq!(about_the_period, [PERIOD_STOP]);
    for code in STOP_CODES {
        assert_eq!(by_code[code], 0, "{code}: nothing is stopped here");
    }

    // Unchanged: the engine's reasons, and those the export manifest prints.
    let e = export(&sb, "run", &raw).ok();
    let printed = keys_of(&e.manifest_json()["summary"]["excluded_by_reason"]);
    let known: Vec<String> = Exclusion::ALL
        .iter()
        .map(|r| r.as_str().to_string())
        .collect();
    assert_eq!(printed, sorted(&EXCLUSION_REASONS));
    for reason in printed.iter().chain(known.iter()) {
        assert!(STOP_CODES.contains(&reason.as_str()), "{reason}");
        assert!(!reason.to_lowercase().contains("period"), "{reason}");
    }
}

// ---------------------------------------------------------------------------
// K5 — one broken row
// ---------------------------------------------------------------------------

// K5. Known gap: one structurally broken row stops the whole run; the sound
// rows next to it are not exported. Three of the four refusals come from
// reading the snapshot, before the engine runs; the wrong source key is
// refused by the engine. Invented data.
#[test]
fn m1_k05_documents_known_gap_one_broken_row_stops_the_whole_run() {
    let sb = Sandbox::new("k05-broken");
    let mut broken_sum = r2();
    broken_sum["total_amount"] = "15000.01".into();
    let mut unknown_property = r2();
    unknown_property["property_id"] = 99.into();
    let mut wrong_key = r2();
    wrong_key["source_key"] = "receipt:999".into();
    let broken_income = income(
        201,
        "2026-04-20",
        Some("2026-05-05"),
        "40000.00",
        "10000.00",
        "50000.01",
    );

    let cases: [(&str, Vec<u8>, &str); 4] = [
        (
            "sum",
            mini(|v| v["receipts"] = json!([r1(), broken_sum])),
            "ingest failed: snapshot rejected: receipts[1].net_amount: receipt:102 ",
        ),
        (
            "property",
            mini(|v| v["receipts"] = json!([r1(), unknown_property])),
            "ingest failed: snapshot rejected: receipts[1].property_id: receipt:102 ",
        ),
        (
            "key",
            mini(|v| v["receipts"] = json!([r1(), wrong_key])),
            "case 1: source_key \"receipt:999\" is not the canonical \"receipt:102\"",
        ),
        (
            "income",
            mini(|v| v["income_entries"] = json!([broken_income])),
            "ingest failed: snapshot rejected: income_entries[0].amount_inc_vat: income:201 ",
        ),
    ];
    for (tag, raw, prefix) in &cases {
        let e = export(&sb, tag, raw).refused_as_known_gap();
        assert!(e.stderr.starts_with(*prefix), "{tag}: {}: {GAP}", e.stderr);
    }
}

// K5. The contrast: a blocking finding does NOT stop the run. The row becomes
// an explicit exclusion and the others are exported. Invented data.
#[test]
fn m1_k05_a_blocking_finding_excludes_only_its_own_row() {
    let sb = Sandbox::new("k05-finding");
    // The sums agree, but the VAT is not 25 % of the net amount.
    let mut odd_vat = r2();
    odd_vat["vat_amount"] = "2999.00".into();
    odd_vat["total_amount"] = "14999.00".into();
    let e = export(
        &sb,
        "run",
        &mini(|v| v["receipts"] = json!([r1(), odd_vat])),
    )
    .ok();
    assert_eq!(e.kv("vouchers"), "2");
    assert_eq!(e.kv("excluded"), "1");
    assert_eq!(e.kv("silent"), "0");
    assert_eq!(e.kv("coverage"), "partial");
    let manifest = e.manifest_json();
    let excluded = manifest_case(&manifest, "receipt:102");
    assert_eq!(excluded["status"], "Manual");
    assert_eq!(excluded["outcome"], "excluded");
    assert_eq!(excluded["reason"], "BLOCKING_FINDINGS");
    assert!(excluded["ver_no"].is_null());
    assert!(
        excluded["finding_codes"]
            .as_array()
            .expect("codes")
            .contains(&json!("VAT_MISMATCH")),
        "{excluded}"
    );
    assert_eq!(manifest_case(&manifest, "receipt:101")["ver_no"], 1);
    assert_eq!(manifest_case(&manifest, "income:201")["ver_no"], 2);
}

// ---------------------------------------------------------------------------
// K6 — status, draft rules, bookability
// ---------------------------------------------------------------------------

// K6. Known gap: a file built from DRAFT rules looks like any other file. The
// manifest says `ruleset_status: draft` and no decision is Automatic — but the
// decisions that are not Manual are written as vouchers, and no word in the SI
// file marks them as coming from draft rules. Whether such decisions may be
// booked is not decided here; the test only records what the file looks like.
// Synthetic Testgården.
#[test]
fn m1_k06_documents_known_gap_a_file_built_from_draft_rules_carries_no_marker() {
    let sb = Sandbox::new("k06-draft");
    let e = export(&sb, "run", &testgarden_bytes()).ok();
    let manifest = e.manifest_json();
    assert_eq!(manifest["ruleset_status"], "draft", "the fixture is draft");
    assert_eq!(
        e.kv("vouchers"),
        "4",
        "draft rules no longer give these vouchers: {GAP}"
    );

    for c in manifest["cases"].as_array().expect("cases") {
        assert!(c["status"] != "Automatic", "the fixture is draft: {c}");
        // A voucher is written exactly when the status is not Manual.
        assert_eq!(
            c["outcome"] == "voucher",
            c["status"] != "Manual",
            "{c}: {GAP}"
        );
    }

    let lower = decode_sie_bytes(e.si()).to_lowercase();
    for word in ["draft", "utkast"] {
        assert!(!lower.contains(word), "the SI file says {word}: {GAP}");
    }
}

// K6. Known gap: an entity that is not registered for VAT gets no voucher at
// all — every row is an explicit exclusion with the same reason. Invented data.
#[test]
fn m1_k06_documents_known_gap_an_entity_not_registered_for_vat_gets_no_vouchers() {
    let sb = Sandbox::new("k06-vat");
    let raw = mini(|v| v["entity"]["accounting_profile"]["vat_registered"] = "no".into());
    let e = export(&sb, "run", &raw).ok();
    assert_eq!(e.kv("vouchers"), "0", "{GAP}");
    assert_eq!(e.kv("excluded"), "3", "{GAP}");
    assert_eq!(e.kv("silent"), "0");
    let manifest = e.manifest_json();
    for key in ["receipt:101", "receipt:102", "income:201"] {
        let c = manifest_case(&manifest, key);
        assert_eq!(c["status"], "Manual", "{key}: {GAP}");
        assert_eq!(c["reason"], "ENTITY_NOT_VAT_REGISTERED", "{key}: {GAP}");
    }
    assert!(e.vouchers().is_empty(), "{GAP}");
}

// ---------------------------------------------------------------------------
// K7 — the voucher text
// ---------------------------------------------------------------------------

// K7. The customer's free text never becomes a voucher text and reaches no
// output. A receipt with a free-text category gets no voucher; the texts in the
// file are masterdata names only; and none of seven free-text values (category,
// vendor, note, buyer, description, invoice number, display name) appears in
// the SI file, the manifest, stdout or stderr. Invented data.
#[test]
fn m1_k07_customer_free_text_never_becomes_a_voucher_text_or_reaches_any_output() {
    const FREE_TEXT: [&str; 7] = [
        "FREETEXT-CATEGORY-4711",
        "SECRET-VENDOR-8842",
        "SECRET-NOTE-5519",
        "SECRET-BUYER-3307",
        "SECRET-DESCRIPTION-6621",
        "SECRET-INVOICE-9917",
        "SECRET-DISPLAY-NAME-1203",
    ];
    let sb = Sandbox::new("k07");
    let free = receipt(
        103,
        "FREETEXT-CATEGORY-4711 bought for the neighbour",
        "2026-07-02",
        "400.00",
        "100.00",
        "500.00",
    );
    let raw = mini(|v| {
        v["entity"]["display_name"] = "SECRET-DISPLAY-NAME-1203".into();
        let mut first = r1();
        first["vendor"] = "SECRET-VENDOR-8842".into();
        first["note"] = "SECRET-NOTE-5519".into();
        v["receipts"] = json!([first, r2(), free]);
        v["income_entries"][0]["buyer_name"] = "SECRET-BUYER-3307".into();
        v["income_entries"][0]["description"] = "SECRET-DESCRIPTION-6621".into();
        v["income_entries"][0]["invoice_number"] = "SECRET-INVOICE-9917".into();
    });
    let e = export(&sb, "run", &raw).ok();
    assert_eq!(e.kv("vouchers"), "3");
    assert_eq!(e.kv("excluded"), "1");

    let manifest = e.manifest_json();
    let excluded = manifest_case(&manifest, "receipt:103");
    assert_eq!(excluded["status"], "Manual");
    assert!(excluded["ver_no"].is_null());
    assert!(
        excluded["finding_codes"]
            .as_array()
            .expect("codes")
            .contains(&json!("UNMAPPED_CATEGORY")),
        "{excluded}"
    );

    // Every voucher text is a category or income type of the masterdata.
    let md = masterdata();
    let names: BTreeSet<String> = md
        .ruleset
        .cases
        .iter()
        .filter_map(|c| c.category.clone().or_else(|| c.income_type.clone()))
        .collect();
    for v in e.vouchers() {
        assert!(names.contains(&v.2), "voucher text {:?}", v.2);
    }

    let si = decode_sie_bytes(e.si());
    let manifest_text = String::from_utf8(e.manifest_bytes()).expect("utf8");
    for needle in FREE_TEXT {
        for (place, text) in [
            ("SI file", &si),
            ("manifest", &manifest_text),
            ("stdout", &e.stdout),
            ("stderr", &e.stderr),
        ] {
            assert!(!text.contains(needle), "{needle} in the {place}");
        }
    }
}

// ---------------------------------------------------------------------------
// K8 — provenance and digests
// ---------------------------------------------------------------------------

// K8. The digests a caller reads are the digests of what was written: stdout
// and the manifest agree with the files, and with the run in the workspace.
// `snapshot_sha256` is the digest of the CANONICAL snapshot (without
// `generated_at`), not of the file's bytes. Invented data.
#[test]
fn m1_k08_digests_on_stdout_and_in_the_manifest_are_the_digests_of_the_files() {
    let sb = Sandbox::new("k08-digests");
    let raw = mini(|_| {});
    let e = export(&sb, "run", &raw).ok();
    let manifest = e.manifest_json();
    assert_eq!(manifest["format"], "sieverk-completeness/1");
    assert_eq!(manifest["engine_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest["chart_id"], "SYNTHETIC_K1");
    assert_eq!(manifest["ruleset_version"], "2026.1");
    assert_eq!(manifest["ruleset_status"], "draft");

    let sha = Sha256::new(&sb);
    let si = e.si();
    assert_eq!(e.kv("si_sha256"), sha.hex(&si));
    assert_eq!(manifest["si_sha256"], sha.hex(&si));
    assert_eq!(e.kv("bytes"), si.len().to_string());
    assert_eq!(manifest["si_bytes"], si.len());
    assert_eq!(e.kv("manifest_sha256"), sha.hex(&e.manifest_bytes()));
    assert_eq!(manifest["decision_sha256"], e.kv("decision_sha256"));
    assert_eq!(manifest["snapshot_sha256"], e.kv("snapshot_sha256"));
    let canonical = canonical_snapshot_bytes(&raw).expect("canonical");
    assert_eq!(e.kv("snapshot_sha256"), sha.hex(&canonical));
    assert_ne!(e.kv("snapshot_sha256"), sha.hex(&raw), "not the raw bytes");

    // The manifest repeats the run in the workspace the command left.
    let ws = Workspace::open(&e.workspace).expect("open");
    let run = ws.read_run_meta().expect("run");
    let p = &run.provenance;
    assert_eq!(run.decision_sha256, e.kv("decision_sha256"));
    assert_eq!(p.snapshot_sha256, e.kv("snapshot_sha256"));
    assert_eq!(manifest["engine_version"], p.engine_version.as_str());
    assert_eq!(manifest["chart_id"], p.chart_id.as_str());
    assert_eq!(manifest["ruleset_version"], p.ruleset_version.as_str());
    assert_eq!(manifest["ruleset_status"], p.ruleset_status.as_str());
}

// K8. The decision document carries all nine provenance fields of the run it
// was built from, and the run's digest. (Replaces the known gap "four
// provenance fields are not in the manifest": the export manifest is unchanged
// and still carries five; the format guard below holds its keys.) Invented data.
#[test]
fn m1_k08_the_decision_document_carries_all_nine_provenance_fields() {
    let sb = Sandbox::new("k08-provenance");
    let d = decide(&sb, "run", &mini(|_| {})).ok();
    let doc = d.doc();
    let ws = Workspace::open(&d.workspace).expect("open");
    let run = ws.read_run_meta().expect("run");
    let p = &run.provenance;
    assert_eq!(p.workbook_sha256.len(), 64);
    assert!(!p.generator_version.is_empty());
    assert!(!p.chart_version.is_empty() && !p.taxonomy_version.is_empty());

    let body = &doc["body"];
    let md = &body["masterdata"];
    assert_eq!(body["snapshot"]["sha256"], p.snapshot_sha256.as_str());
    assert_eq!(body["engine"]["version"], p.engine_version.as_str());
    assert_eq!(md["chart_id"], p.chart_id.as_str());
    assert_eq!(md["chart_version"], p.chart_version.as_str());
    assert_eq!(md["ruleset_version"], p.ruleset_version.as_str());
    assert_eq!(md["ruleset_status"], p.ruleset_status.as_str());
    assert_eq!(md["taxonomy_version"], p.taxonomy_version.as_str());
    assert_eq!(md["workbook_sha256"], p.workbook_sha256.as_str());
    assert_eq!(md["generator_version"], p.generator_version.as_str());
    assert_eq!(body["run"]["decision_sha256"], run.decision_sha256.as_str());

    // The provenance block repeats the three digests and adds the body's own.
    let prov = &doc["provenance"];
    assert_eq!(
        keys_of(prov),
        sorted(&[
            "body_sha256",
            "decision_sha256",
            "masterdata_sha256",
            "snapshot_sha256"
        ])
    );
    assert_eq!(prov["snapshot_sha256"], p.snapshot_sha256.as_str());
    assert_eq!(prov["decision_sha256"], run.decision_sha256.as_str());
    assert_eq!(prov["masterdata_sha256"], md["sha256"]);
    assert_eq!(d.kv("snapshot_sha256"), p.snapshot_sha256);
    assert_eq!(d.kv("decision_sha256"), run.decision_sha256);
    assert_eq!(prov["body_sha256"], d.kv("body_sha256").as_str());
    assert_eq!(
        prov["masterdata_sha256"],
        d.kv("masterdata_sha256").as_str()
    );
}

// K8 (and K4, K6). The format guard: the exact keys of stdout, of the manifest
// and of its cases, and the exact set of exclusion reasons the manifest prints.
// Here the exact set IS the property — the manifest is `sieverk-completeness/1`
// and a new key or reason changes the manifest of every export. This is the
// only test that holds these sets; a deliberate change of the format changes
// this one test. Invented data.
#[test]
fn m1_k08_format_guard_the_keys_of_stdout_and_of_the_manifest() {
    let sb = Sandbox::new("k08-format");
    let e = export(&sb, "run", &mini(|_| {})).ok();
    let keys: Vec<&str> = e
        .stdout
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
        .collect();
    assert_eq!(keys, STDOUT_KEYS);
    let manifest = e.manifest_json();
    assert_eq!(manifest["format"], "sieverk-completeness/1");
    assert_eq!(keys_of(&manifest), sorted(&MANIFEST_TOP_KEYS));
    for c in manifest["cases"].as_array().expect("cases") {
        assert_eq!(keys_of(c), sorted(&MANIFEST_CASE_KEYS), "{c}");
    }
    let by_reason = &manifest["summary"]["excluded_by_reason"];
    assert_eq!(keys_of(by_reason), sorted(&EXCLUSION_REASONS));
    let mut reasons: Vec<&str> = Exclusion::ALL.iter().map(|e| e.as_str()).collect();
    reasons.sort_unstable();
    assert_eq!(reasons, EXCLUSION_REASONS);
}

// K8 / K10. A decision has a fingerprint of its own beside the run's digest.
// Two snapshots that differ only in a free-text note on one receipt give the
// same SI bytes, another snapshot digest and therefore another run digest
// (`decision_sha256`, unchanged: it identifies the run) — and the same
// decision fingerprint on every row, while only the changed row gets another
// source fingerprint. (Replaces the known gap "there is no digest per
// decision".) Invented data.
#[test]
fn m1_k08_a_decision_has_its_own_fingerprint_beside_the_runs_digest() {
    let sb = Sandbox::new("k08-per-decision");
    let noted = mini(|v| v["receipts"][0]["note"] = "Invented receipt, another note".into());
    let a = export(&sb, "a", &mini(|_| {})).ok();
    let b = export(&sb, "b", &noted).ok();
    assert_eq!(a.si(), b.si(), "the same decisions, the same file");
    assert_ne!(a.kv("snapshot_sha256"), b.kv("snapshot_sha256"));
    assert_ne!(a.kv("decision_sha256"), b.kv("decision_sha256"));

    let a = decide(&sb, "da", &mini(|_| {})).ok().doc();
    let b = decide(&sb, "db", &noted).ok().doc();
    assert_ne!(
        a["body"]["run"]["decision_sha256"],
        b["body"]["run"]["decision_sha256"]
    );
    let rows = |doc: &Value| doc["body"]["rows"].as_array().expect("rows").clone();
    assert_eq!(rows(&a).len(), 3);
    for (ra, rb) in rows(&a).iter().zip(&rows(&b)) {
        let key = ra["source_key"].as_str().expect("source_key");
        let fingerprint = &ra["decision"]["decision_fingerprint"];
        assert_eq!(fingerprint.as_str().map(str::len), Some(64), "{key}");
        assert_eq!(
            fingerprint, &rb["decision"]["decision_fingerprint"],
            "{key}"
        );
        assert_eq!(
            ra["source_fingerprint"] == rb["source_fingerprint"],
            key != "receipt:101",
            "{key}: only the changed row is another source"
        );
    }
}

/// The identity of a masterdata root as SkogsKvitto computes it: the SHA-256 of
/// one line per file, sorted by file name, `<sha256 of the bytes>  <name>\n`.
fn masterdata_set_sha256(sha: &Sha256, root: &Path) -> String {
    let mut names: Vec<String> = fs::read_dir(root)
        .expect("masterdata root")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let listing: String = names
        .iter()
        .map(|n| {
            let bytes = fs::read(root.join(n)).expect("masterdata file");
            format!("{}  {n}\n", sha.hex(&bytes))
        })
        .collect();
    sha.hex(listing.as_bytes())
}

// K8 / K9. The bytes of the masterdata are inside the decision document's
// provenance: `masterdata_sha256` is the identity of the root's files (the
// same formula SkogsKvitto binds its masterdata with), and a copy in which only
// the NAME of account 1930 differs gives another `masterdata_sha256` and
// another `body_sha256` — with the same decisions. (Replaces the known gap
// "masterdata bytes are outside decision_sha256". The run digest
// `decision_sha256` is unchanged and still does not see the difference; the
// last assertion says so.) The copy is a test variant. Invented data.
#[test]
fn m1_k08_masterdata_bytes_are_inside_the_decision_documents_provenance() {
    let sb = Sandbox::new("k08-masterdata");
    let raw = mini(|_| {});
    let base = decide(&sb, "base", &raw).ok();

    let root = sb.masterdata_copy("md-renamed");
    edit_json(&chart_file(&root), |v| {
        let account = v["accounts"]
            .as_array_mut()
            .expect("accounts")
            .iter_mut()
            .find(|a| a["number"] == "1930")
            .expect("1930");
        account["name"] = "Invented bank account".into();
    });
    let renamed = decide_with(&sb, "renamed", &raw, &root).ok();

    let sha = Sha256::new(&sb);
    assert_eq!(
        base.kv("masterdata_sha256"),
        masterdata_set_sha256(&sha, &repo(SYNTHETIC_ROOT))
    );
    assert_eq!(
        renamed.kv("masterdata_sha256"),
        masterdata_set_sha256(&sha, &root)
    );
    assert_ne!(
        base.kv("masterdata_sha256"),
        renamed.kv("masterdata_sha256")
    );
    assert_ne!(base.kv("body_sha256"), renamed.kv("body_sha256"));
    assert_ne!(base.kv("decisions_sha256"), renamed.kv("decisions_sha256"));
    let (a, b) = (base.doc(), renamed.doc());
    assert_eq!(a["body"]["rows"], b["body"]["rows"], "the same decisions");
    assert_eq!(base.kv("snapshot_sha256"), renamed.kv("snapshot_sha256"));
    // Unchanged: the run digest covers the masterdata's headers, not its bytes.
    assert_eq!(base.kv("decision_sha256"), renamed.kv("decision_sha256"));
}

// ---------------------------------------------------------------------------
// K9 — the account checks
// ---------------------------------------------------------------------------

// K9. A rule account that is inactive, or that the engine may not propose,
// stops the whole run before a workspace is even created: the masterdata
// reader refuses the root. The copies are test variants. Invented data.
#[test]
fn m1_k09_a_rule_account_that_may_not_be_proposed_stops_the_whole_run() {
    let sb = Sandbox::new("k09-account");
    for (tag, number, role, message) in [
        (
            "proposable",
            "5360",
            "engine_proposable",
            "account 5360 is not engine_proposable",
        ),
        ("active", "4470", "active", "account 4470 is inactive"),
    ] {
        let root = sb.masterdata_copy(&format!("md-{tag}"));
        edit_json(&chart_file(&root), |v| {
            let account = v["accounts"]
                .as_array_mut()
                .expect("accounts")
                .iter_mut()
                .find(|a| a["number"] == number)
                .expect("account");
            account["roles"][role] = false.into();
        });
        let e = export_with(&sb, tag, &mini(|_| {}), &root).refused();
        assert!(
            e.stderr.starts_with("masterdata invalid: "),
            "{tag}: {}",
            e.stderr
        );
        assert!(e.stderr.contains(message), "{tag}: {}", e.stderr);
        assert!(!e.workspace.exists(), "{tag}: no workspace is created");
    }
}

// K9. The writer refuses masterdata other than the one the run names — for
// each of the seven provenance fields it compares. (The command line cannot
// reach this: it loads the masterdata once per process.) A future `decide`
// must make the same check. Synthetic Testgården.
#[test]
fn m1_k09_the_writer_refuses_masterdata_other_than_the_run_names() {
    let sb = Sandbox::new("k09-provenance");
    let md = masterdata();
    let (ws, ctx) = run_lib(&sb.path("run.duckdb"), &testgarden_bytes(), &md);
    write(&ws, &md, &ctx);

    type Change = fn(&mut Masterdata);
    let changes: [(&str, Change); 7] = [
        ("chart_id", |m| m.chart.chart_id = "OTHER".to_string()),
        ("chart_version", |m| m.chart.version = "2027.1".to_string()),
        ("workbook_sha256", |m| {
            m.chart.header.workbook_sha256 = "0".repeat(64)
        }),
        ("generator_version", |m| {
            m.chart.header.generator_version = "other-gen/9".to_string()
        }),
        ("ruleset_version", |m| {
            m.ruleset.ruleset_version = "2027.1".to_string()
        }),
        ("ruleset_status", |m| {
            m.ruleset.review_status = "approved".to_string()
        }),
        ("taxonomy_version", |m| {
            m.ruleset.taxonomy_version = "9.9".to_string()
        }),
    ];
    for (expected, change) in changes {
        let mut other = masterdata();
        change(&mut other);
        let e = write_sie4i(&ws, &other, &ctx, &meta()).expect_err(expected);
        match &e {
            SieWriteError::ChartProvenanceMismatch { field, .. } => {
                assert_eq!(*field, expected, "{e}")
            }
            _ => panic!("{expected}: {e}"),
        }
    }
}

// ---------------------------------------------------------------------------
// K10 — one row alone
// ---------------------------------------------------------------------------

/// A decision without what necessarily differs between two snapshots
/// (`case_seq`, the voucher number, the digests).
#[derive(Debug, PartialEq)]
struct DecisionView {
    status: String,
    /// `voucher`, or `excluded: <reason>` — from the completeness report.
    outcome: String,
    amount_ore: i64,
    subject: Option<String>,
    booking_day: NaiveDate,
    rule_case_id: Option<String>,
    vat_rule_id: Option<String>,
    counter_key: Option<String>,
    findings: Vec<(String, String)>,
    lines: Vec<(String, String, i64, i64)>,
}

/// One full run (create → ingest → engine → bind → write → completeness
/// report) and the view of every decision in it, by source key.
fn decisions_of(db: &Path, raw: &[u8], md: &Masterdata) -> BTreeMap<String, DecisionView> {
    let mut ws = Workspace::create(db).expect("create");
    let ingested = ws.ingest_snapshot(raw).expect("ingest_snapshot");
    run_engine(&mut ws, md).expect("run_engine");
    let ctx = VerifiedExportContext::bind(&ingested, &ws).expect("bind");
    let export = write(&ws, md, &ctx);
    let report = completeness_report(
        &ws,
        md,
        ingested.snapshot(),
        ingested.snapshot_sha256(),
        &export,
    )
    .expect("complete");
    let method = ctx.bookkeeping_method();
    let findings = ws.read_findings().expect("findings");
    let lines = ws.read_decision_lines().expect("lines");
    ws.read_cases()
        .expect("cases")
        .iter()
        .map(|c| {
            let reported = report
                .cases
                .iter()
                .find(|a| a.source_key == c.source_key)
                .expect("the case is in the completeness report");
            let outcome = match &reported.outcome {
                CaseOutcome::Voucher { .. } => "voucher".to_string(),
                CaseOutcome::Excluded { reason } => format!("excluded: {}", reason.as_str()),
            };
            let view = DecisionView {
                status: c.status.clone(),
                outcome,
                amount_ore: reported.amount.0,
                subject: c.subject.clone(),
                booking_day: booking_date(c, method),
                rule_case_id: c.rule_case_id.clone(),
                vat_rule_id: c.vat_rule_id.clone(),
                counter_key: c.counter_key.clone(),
                findings: findings
                    .iter()
                    .filter(|f| f.case_seq == c.case_seq)
                    .map(|f| (f.code.clone(), f.severity.clone()))
                    .collect(),
                lines: lines
                    .iter()
                    .filter(|l| l.case_seq == c.case_seq)
                    .map(|l| (l.account.clone(), l.role.clone(), l.debit.0, l.credit.0))
                    .collect(),
            };
            (c.source_key.clone(), view)
        })
        .collect()
}

// K10. Every row gets the same decision alone in a snapshot as in the full
// year: status, outcome with its exclusion reason, amount, text, booking day,
// rule, VAT rule, counter key, findings and lines. `case_seq`, voucher numbers
// and digests are left out on purpose. Limits of the proof: one fixture, the
// cash method, draft rules, and only four of the 27 rows have lines.
// Synthetic Testgården.
#[test]
fn m1_k10_every_row_alone_gets_the_same_decision_as_in_the_full_year() {
    let sb = Sandbox::new("k10");
    let md = masterdata();
    let full = decisions_of(&sb.path("full.duckdb"), &testgarden_bytes(), &md);
    assert_eq!(full.len(), 27);
    assert_eq!(full.values().filter(|d| !d.lines.is_empty()).count(), 4);
    assert_eq!(full.values().filter(|d| d.outcome == "voucher").count(), 4);

    let snapshot = testgarden();
    let mut compared = 0;
    for kind in ["receipts", "income_entries"] {
        for row in snapshot[kind].as_array().expect("rows") {
            let key = row["source_key"].as_str().expect("source_key");
            let db = sb.path(&format!("{}.duckdb", key.replace(':', "-")));
            let alone = decisions_of(&db, &testgarden_single(kind, row), &md);
            assert_eq!(alone.len(), 1, "{key}");
            assert_eq!(alone.get(key), full.get(key), "{key}");
            compared += 1;
        }
    }
    assert_eq!(compared, 27);
}

// ---------------------------------------------------------------------------
// K11 — the golden values and the binary's identity
// ---------------------------------------------------------------------------

// K11. The golden values a pin of this engine carries: the SI file's size and
// digest and the manifest's digest for Testgården 1.2 with the synthetic
// masterdata, generated on 2026-09-10. A change that is not meant to alter
// output must leave all three as they are. Synthetic Testgården.
#[test]
fn m1_k11_golden_values_of_the_testgarden_export() {
    let sb = Sandbox::new("k11-golden");
    let e = export(&sb, "run", &testgarden_bytes()).ok();
    assert_eq!(e.kv("bytes"), GOLDEN_SI_BYTES.to_string());
    assert_eq!(e.kv("si_sha256"), GOLDEN_SI_SHA256);
    assert_eq!(e.kv("manifest_sha256"), GOLDEN_MANIFEST_SHA256);
    for (key, value) in [
        ("vouchers", "4"),
        ("accounts", "6"),
        ("cases", "27"),
        ("receipts", "21"),
        ("income_entries", "6"),
        ("excluded", "23"),
        ("silent", "0"),
        ("coverage", "partial"),
    ] {
        assert_eq!(e.kv(key), value, "{key}");
    }
    let sha = Sha256::new(&sb);
    assert_eq!(e.si().len(), GOLDEN_SI_BYTES);
    assert_eq!(sha.hex(&e.si()), GOLDEN_SI_SHA256);
    assert_eq!(sha.hex(&e.manifest_bytes()), GOLDEN_MANIFEST_SHA256);
}

// K11 / K8. The binary says what it is: `version` prints one line of JSON
// with the package version and the commit the build stated in
// `SIEVERK_BUILD_COMMIT` — `null` when it stated none, never a guess — and the
// decision document carries the same two values. (Replaces the known gap "the
// binary cannot report its version or commit".) `--version` is not a command.
#[test]
fn m1_k11_the_binary_states_its_version_and_commit() {
    let sb = Sandbox::new("k11-version");
    let out = run(["version"], &sb.dir);
    assert!(out.status.success() && out.stderr.is_empty());
    let stated: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(stated["name"], "SIEverk");
    assert_eq!(stated["version"], env!("CARGO_PKG_VERSION"));
    match option_env!("SIEVERK_BUILD_COMMIT") {
        Some(commit) => assert_eq!(stated["commit"], commit),
        None => assert!(stated["commit"].is_null(), "a commit nobody stated"),
    }
    let doc = decide(&sb, "run", &mini(|_| {})).ok().doc();
    assert_eq!(doc["body"]["engine"]["version"], stated["version"]);
    assert_eq!(doc["body"]["engine"]["commit"], stated["commit"]);

    let out = run(["--version"], &sb.dir);
    assert!(!out.status.success() && out.stdout.is_empty());
}

// ---------------------------------------------------------------------------
// Voucher numbers
// ---------------------------------------------------------------------------

// K2 / K10. Voucher numbers start at 1 in EVERY
// export and run without holes, whatever the snapshot holds — the number is a
// position in one file, never an identity of the row. The same income is
// voucher 3 in the full year and voucher 1 alone. Synthetic and invented data.
#[test]
fn m1_k02_voucher_numbers_start_at_1_in_every_export() {
    let sb = Sandbox::new("numbers");
    let full = testgarden();
    let income_2 = full["income_entries"]
        .as_array()
        .expect("incomes")
        .iter()
        .find(|i| i["source_key"] == "income:2")
        .expect("income:2")
        .clone();
    let snapshots: [(&str, Vec<u8>, usize); 4] = [
        ("full", testgarden_bytes(), 4),
        ("mini", mini(|_| {}), 3),
        (
            "mini-invoice",
            mini(|v| {
                set_method(v, "invoice");
                v["receipts"] = json!([r2()]);
            }),
            2,
        ),
        ("alone", testgarden_single("income_entries", &income_2), 1),
    ];
    for (tag, raw, count) in &snapshots {
        let e = export(&sb, tag, raw).ok();
        let numbers: Vec<String> = e.vouchers().into_iter().map(|v| v.0).collect();
        let expected: Vec<String> = (1..=*count).map(|n| n.to_string()).collect();
        assert_eq!(numbers, expected, "{tag}");
        assert_eq!(e.kv("vouchers"), count.to_string(), "{tag}");
    }

    let in_full = export(&sb, "full-again", &testgarden_bytes()).ok();
    let alone = export(
        &sb,
        "alone-again",
        &testgarden_single("income_entries", &income_2),
    )
    .ok();
    assert_eq!(
        manifest_case(&in_full.manifest_json(), "income:2")["ver_no"],
        3
    );
    assert_eq!(
        manifest_case(&alone.manifest_json(), "income:2")["ver_no"],
        1
    );
}
