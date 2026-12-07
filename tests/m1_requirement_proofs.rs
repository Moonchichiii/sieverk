//! M1 — proof tests for the eleven engine requirements K1–K11 that SkogsKvitto's
//! ledger work rests on. Tests only: nothing here changes what the engine does.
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
//!   refused. Gaps: there is no `decide` command; a late refusal leaves the
//!   workspace file behind.
//! * K2 — proven: the lines per source key, their order and sides; voucher
//!   numbers start at 1 in every export (also K10). Gap: the manifest carries
//!   no lines.
//! * K3 — proven: the cash method books a paid income on its payment date, the
//!   invoicing method on the row's date; the method is the same in the export
//!   context and the entity context; every `#VER` date is `booking_date`.
//!   Gaps: the date exists only in the SI file; an unknown method value is
//!   accepted.
//! * K4 — gaps only: a payment outside the fiscal period stops the whole run;
//!   the reason is free text; the same rows are exported under the invoicing
//!   method; no exclusion reason concerns the period.
//! * K5 — proven: a blocking finding excludes only its own row. Gap: one
//!   broken row stops the whole run.
//! * K6 — gaps only: a file built from draft rules carries no marker; an
//!   entity not registered for VAT gets no vouchers.
//! * K7 — proven: customer free text never becomes a voucher text or reaches
//!   an output of a successful run.
//! * K8 — proven: the digests on stdout are the digests of the files; the key
//!   sets of stdout and the manifest (one format guard). Gaps: four provenance
//!   fields are not in the manifest; the decision digest is per run and does
//!   not cover the masterdata's bytes.
//! * K9 — proven: a rule account that may not be proposed stops the run; the
//!   writer refuses masterdata other than the run names.
//! * K10 — proven: a row alone gets the same decision as in the full year.
//! * K11 — proven: the golden values. Gap: the binary cannot report its
//!   version or commit.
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
//! * Most tests run the real compiled binary (`export-sie`), because that is the
//!   boundary SkogsKvitto uses. The ones that need a view the command line does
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
const GOLDEN_MANIFEST_SHA256: &str =
    "658908eb2ad97d719ed16542182c0c7d5ca3ef4cdb0e42ee7c85744028be668f";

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

// K1. Known gap: there is no `decide` command; the call is a usage error and
// writes nothing. Invented data.
#[test]
fn m1_k01_documents_known_gap_there_is_no_decide_command() {
    let sb = Sandbox::new("k01-decide");
    let snap = sb.path("m1-input.json");
    fs::write(&snap, mini(|_| {})).expect("snapshot");
    let ws = sb.path("m1-decide.duckdb");
    let doc = sb.path("m1-decide.json");
    let out = run(
        [
            OsStr::new("decide"),
            OsStr::new("--snapshot"),
            snap.as_os_str(),
            OsStr::new("--root"),
            repo(SYNTHETIC_ROOT).as_os_str(),
            OsStr::new("--workspace"),
            ws.as_os_str(),
            OsStr::new("--decisions"),
            doc.as_os_str(),
        ],
        &sb.dir,
    );
    assert!(!out.status.success(), "`decide` succeeded: {GAP}");
    assert!(out.stdout.is_empty(), "`decide` printed on stdout: {GAP}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("usage: sieverk"), "{stderr}: {GAP}");
    assert!(
        !ws.exists() && !doc.exists(),
        "`decide` wrote a file: {GAP}"
    );
}

// K1. Known gap: a LATE refusal leaves the workspace file behind. The workspace
// is created before the snapshot is read and nothing removes it, so what a
// refusal guarantees is "no SI file and no manifest" — not "nothing on disk".
// The refusal used here is the one in K4 (a payment outside the fiscal period).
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

// K2. Known gap: the manifest carries no lines. No case holds a nested object
// or a list other than its finding codes, and no account number of the file's
// vouchers occurs in the manifest — the lines reach a caller only by pairing
// `ver_no` with the `#VER` in the SI file. Synthetic Testgården.
#[test]
fn m1_k02_documents_known_gap_the_manifest_carries_no_lines() {
    let sb = Sandbox::new("k02-gap");
    let e = export(&sb, "run", &testgarden_bytes()).ok();
    let manifest = e.manifest_json();
    for c in manifest["cases"].as_array().expect("cases") {
        for (key, value) in c.as_object().expect("case object") {
            assert!(
                !value.is_object() && (key == "finding_codes" || !value.is_array()),
                "case field {key} holds structured data: {GAP}"
            );
        }
    }
    let text = String::from_utf8(e.manifest_bytes()).expect("utf8");
    let vouchers = e.vouchers();
    assert!(!vouchers.is_empty(), "the export has vouchers");
    for v in &vouchers {
        for (account, _) in &v.3 {
            assert!(
                !text.contains(&format!("\"{account}\"")),
                "account {account} is in the manifest: {GAP}"
            );
        }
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

// K3. Known gap: the booking date exists only in the SI file. Neither stdout
// nor the manifest carries the day of any decision. Invented data.
#[test]
fn m1_k03_documents_known_gap_the_booking_date_is_only_in_the_si_file() {
    let sb = Sandbox::new("k03-gap");
    let e = export(&sb, "run", &mini(|_| {})).ok();
    // The file has the day; the two things a caller reads as data do not.
    assert_eq!(e.vouchers(), mini_vouchers("20260505"));
    let manifest = String::from_utf8(e.manifest_bytes()).expect("utf8");
    for day in ["2026-05-05", "20260505", "2026-04-20", "20260420"] {
        assert!(!manifest.contains(day), "{day} is in the manifest: {GAP}");
        assert!(!e.stdout.contains(day), "{day} is on stdout: {GAP}");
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

// K4. Known gap: under the cash method one income paid outside the fiscal
// period stops the WHOLE run — no SI file, no manifest — although the other
// three rows are sound. There is no outcome per row. Invented data.
#[test]
fn m1_k04_documents_known_gap_a_payment_outside_the_fiscal_period_stops_the_whole_run() {
    let sb = Sandbox::new("k04-outside");
    for (tag, row) in [
        ("after", paid_outside(202, "2026-12-18", "2027-01-08")),
        ("before", paid_outside(203, "2026-01-07", "2025-12-30")),
    ] {
        let raw = mini(|v| v["income_entries"] = json!([i1(), row]));
        let e = export(&sb, tag, &raw).refused_as_known_gap();
        // case_seq 3 is the fourth row: two receipts, then the two incomes.
        assert!(
            e.stderr.starts_with("case 3: "),
            "{tag}: {}: {GAP}",
            e.stderr
        );
    }
}

// K4. Known gap (an observation, not a rule): the refusal gives its reason as
// free text only — the case and the writer's fixed wording. There is no code a
// program could branch on, and whether there should be one has not been
// decided. Invented data.
#[test]
fn m1_k04_documents_known_gap_the_period_refusal_gives_its_reason_as_free_text_only() {
    let sb = Sandbox::new("k04-reason");
    let late = paid_outside(202, "2026-12-18", "2027-01-08");
    let raw = mini(|v| v["income_entries"] = json!([i1(), late]));
    let e = export(&sb, "run", &raw).refused_as_known_gap();
    assert_eq!(
        e.stderr.trim_end(),
        "case 3: voucher date is outside the fiscal period",
        "the refusal's text changed: {GAP}"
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

// K4. Known gap: no exclusion reason concerns the fiscal period — neither among
// the engine's reasons nor among those the manifest prints. (That the set of
// reasons is exactly five is a property of the format; the format guard under
// K8 holds it.) Invented data.
#[test]
fn m1_k04_documents_known_gap_no_exclusion_reason_concerns_the_fiscal_period() {
    let sb = Sandbox::new("k04-reasons");
    let e = export(&sb, "run", &mini(|_| {})).ok();
    let printed = keys_of(&e.manifest_json()["summary"]["excluded_by_reason"]);
    let known: Vec<String> = Exclusion::ALL
        .iter()
        .map(|r| r.as_str().to_string())
        .collect();
    for reason in printed.iter().chain(known.iter()) {
        let lower = reason.to_lowercase();
        assert!(
            !lower.contains("period") && !lower.contains("fiscal"),
            "the reason {reason} concerns the fiscal period: {GAP}"
        );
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

// K8. Known gap: the run has nine provenance fields and the manifest carries
// five of them. Chart version, taxonomy version, workbook digest and generator
// version are in the workspace only. Invented data.
#[test]
fn m1_k08_documents_known_gap_four_provenance_fields_are_not_in_the_manifest() {
    let sb = Sandbox::new("k08-provenance");
    let e = export(&sb, "run", &mini(|_| {})).ok();
    let ws = Workspace::open(&e.workspace).expect("open");
    let run = ws.read_run_meta().expect("run");
    let p = &run.provenance;
    // The run has them …
    assert_eq!(p.workbook_sha256.len(), 64);
    assert!(!p.generator_version.is_empty());
    assert!(!p.chart_version.is_empty() && !p.taxonomy_version.is_empty());
    // … and the manifest does not, under any name.
    let text = String::from_utf8(e.manifest_bytes()).expect("utf8");
    assert!(
        !text.contains(&p.workbook_sha256),
        "the workbook digest is in the manifest: {GAP}"
    );
    assert!(
        !text.contains(&p.generator_version),
        "the generator version is in the manifest: {GAP}"
    );
    for absent in ["chart_version", "taxonomy_version"] {
        assert!(!text.contains(absent), "{absent} is in the manifest: {GAP}");
    }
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

// K8 / K10. Known gap: `decision_sha256` identifies the run, not a decision.
// Two snapshots that differ only in a free-text note on one receipt give the
// same SI bytes but another snapshot digest and therefore another decision
// digest. There is no digest per decision. Invented data.
#[test]
fn m1_k08_documents_known_gap_decision_sha256_is_per_run_not_per_decision() {
    let sb = Sandbox::new("k08-per-run");
    let a = export(&sb, "a", &mini(|_| {})).ok();
    let b = export(
        &sb,
        "b",
        &mini(|v| v["receipts"][0]["note"] = "Invented receipt, another note".into()),
    )
    .ok();
    assert_eq!(a.si(), b.si(), "the same decisions, the same file");
    assert_ne!(a.kv("snapshot_sha256"), b.kv("snapshot_sha256"));
    assert_ne!(
        a.kv("decision_sha256"),
        b.kv("decision_sha256"),
        "the digest no longer changes with an unrelated note: {GAP}"
    );
}

// K8 / K9. Known gap: the bytes of the masterdata are outside the engine's
// digest. A copy of the synthetic masterdata in which only the NAME of account
// 1930 differs (headers untouched) gives the same `decision_sha256` and
// another SI file. The copy is a test variant, not a proposal. Invented data.
#[test]
fn m1_k08_documents_known_gap_masterdata_bytes_are_outside_decision_sha256() {
    let sb = Sandbox::new("k08-masterdata");
    let raw = mini(|_| {});
    let base = export(&sb, "base", &raw).ok();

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
    let renamed = export_with(&sb, "renamed", &raw, &root).ok();

    assert_eq!(
        base.kv("decision_sha256"),
        renamed.kv("decision_sha256"),
        "the digest now changes with the masterdata's bytes: {GAP}"
    );
    assert_eq!(base.kv("snapshot_sha256"), renamed.kv("snapshot_sha256"));
    assert_ne!(base.kv("si_sha256"), renamed.kv("si_sha256"));
    assert!(decode_sie_bytes(renamed.si()).contains("#KONTO 1930 \"Invented bank account\""));
    assert_eq!(base.vouchers(), renamed.vouchers(), "the same vouchers");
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

// K11 / K8. Known gap: the binary cannot say what it is. There is no version
// command; the only version it ever states is the package version in
// `#PROGRAM` and in the manifest, which does not change with every change of
// behaviour.
#[test]
fn m1_k11_documents_known_gap_the_binary_cannot_report_its_version_or_commit() {
    let sb = Sandbox::new("k11-version");
    for arg in ["--version", "version"] {
        let out = run([arg], &sb.dir);
        assert!(!out.status.success(), "`{arg}` succeeded: {GAP}");
        assert!(out.stdout.is_empty(), "`{arg}` printed on stdout: {GAP}");
    }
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
