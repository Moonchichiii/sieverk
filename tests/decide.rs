//! M2-DECIDE-01 — the `decide` command and its decision document
//! (`sieverk-decisions/1`, `docs/decisions-contract.md`).
//!
//! Everything here runs the real compiled binary, because the command line is
//! the boundary a caller uses. Every row, name and amount is invented: the base
//! is the synthetic Testgården snapshot 1.2 and the tracked synthetic
//! masterdata, which is DRAFT — so every decision below is a draft decision and
//! the tests say so. No customer data, no real masterdata.
//!
//! What is proven, by the requirement it belongs to (K1–K11 as in
//! `tests/m1_requirement_proofs.rs`, which holds the proofs that replaced a
//! known gap):
//!
//! * K1 — same input, same bytes; an existing workspace or decision document
//!   is refused and left as it was; an unknown option is refused; a whole-run
//!   refusal carries a stable code and writes no document.
//! * K2 — every decision balances, in exact decimal strings and no JSON float;
//!   every line's amount is the source row's own amount; every line names the
//!   rule that gave it; decisions and the vouchers of `export-sie` agree line
//!   for line, date for date and text for text on every snapshot that exports.
//! * K5/K6 — a row without a decision is a stop with a code, never an omission.
//! * K6 — a decision from draft rules says `draft` on every line.
//! * K7 — customer free text never reaches the decision document.
//! * K8 — `body_sha256` is the digest of the canonical body, and stdout's
//!   digests are the digests of the file.
//! * K10 — a row alone gets the same row in the document as in the full year.
//! * E3 — a rounding line, with a TEST-ONLY rounding account.
//! * M2-DECIDE-02 — every row carries the fingerprint of its snapshot row and
//!   every decision the fingerprint of its booking, both recomputed here
//!   independently; the decision fingerprint follows the booking and nothing
//!   else; the shared contract vectors (`fixtures/decisions/`) hold in the
//!   engine; `version` states the engine in one canonical line; a refused run
//!   removes its own work files and nothing else.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};
use sieverk::decision::{
    decision_fingerprint_preimage, is_commit_id, masterdata_identity, source_fingerprint_preimage,
    Line, MasterdataFile,
};
use sieverk::decode_sie_bytes;
use sieverk::money::Ore;
use sieverk::vouchers::parse_vouchers;
use sieverk::workspace::{canonical_json_bytes, Workspace};

const BIN: &str = env!("CARGO_BIN_EXE_sieverk");
const CRATE: &str = env!("CARGO_MANIFEST_DIR");
const SYNTHETIC_ROOT: &str = "fixtures/masterdata/synthetic/generated";
const TESTGARDEN: &str = "fixtures/snapshots/testgarden-2026-1.2.json";

const STOP_CODES: [&str; 6] = [
    "BLOCKING_FINDINGS",
    "BOOKING_DATE_OUTSIDE_FISCAL_PERIOD",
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
        let dir = std::env::temp_dir().join(format!("sieverk-decide-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("sandbox");
        // SIE-OUT-01: the commands write only into private directories.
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

/// One `decide` process and everything it left behind.
struct Decide {
    success: bool,
    stdout: String,
    stderr: String,
    workspace: PathBuf,
    decisions: PathBuf,
}

impl Decide {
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
    /// Failure with `code`: nothing on stdout, no decision document.
    fn refused(self, code: &str) -> Self {
        assert!(!self.success, "expected failure\n{}", self.stdout);
        assert!(self.stdout.is_empty(), "stdout on failure: {}", self.stdout);
        let prefix = format!("decide refused [{code}]: ");
        assert!(self.stderr.starts_with(&prefix), "{}", self.stderr);
        assert!(!self.decisions.exists(), "no decision document on failure");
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

/// The paths one `decide` run named `tag` uses (nothing is created). The names
/// carry a `dc-` prefix because the command line scrubs the file names and
/// stems of its paths out of its error text.
fn planned(sb: &Sandbox, tag: &str) -> Decide {
    Decide {
        success: false,
        stdout: String::new(),
        stderr: String::new(),
        workspace: sb.path(&format!("dc-{tag}.duckdb")),
        decisions: sb.path(&format!("dc-{tag}.decisions.json")),
    }
}

fn decide_args(snapshot: &Path, root: &Path, d: &Decide) -> Vec<OsString> {
    vec![
        "decide".into(),
        "--snapshot".into(),
        snapshot.into(),
        "--root".into(),
        root.into(),
        "--workspace".into(),
        d.workspace.clone().into(),
        "--decisions".into(),
        d.decisions.clone().into(),
    ]
}

fn decide_with(sb: &Sandbox, tag: &str, snapshot: &[u8], root: &Path) -> Decide {
    let snap = sb.path(&format!("dc-{tag}.input.json"));
    fs::write(&snap, snapshot).expect("write snapshot");
    let mut d = planned(sb, tag);
    let out = run(decide_args(&snap, root, &d), &sb.dir);
    d.success = out.status.success();
    d.stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    d.stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    d
}

fn decide(sb: &Sandbox, tag: &str, snapshot: &[u8]) -> Decide {
    decide_with(sb, tag, snapshot, &repo(SYNTHETIC_ROOT))
}

/// (success, stderr, SI bytes, manifest) of one `export-sie` run.
struct Export {
    success: bool,
    stderr: String,
    si: Option<Vec<u8>>,
    manifest: Option<Value>,
}

fn export_with(sb: &Sandbox, tag: &str, snapshot: &[u8], root: &Path) -> Export {
    let snap = sb.path(&format!("ex-{tag}.input.json"));
    fs::write(&snap, snapshot).expect("write snapshot");
    let out_path = sb.path(&format!("ex-{tag}.SI"));
    let manifest_path = sb.path(&format!("ex-{tag}.manifest.json"));
    let out = run(
        [
            OsStr::new("export-sie"),
            OsStr::new("--snapshot"),
            snap.as_os_str(),
            OsStr::new("--root"),
            root.as_os_str(),
            OsStr::new("--workspace"),
            sb.path(&format!("ex-{tag}.duckdb")).as_os_str(),
            OsStr::new("--out"),
            out_path.as_os_str(),
            OsStr::new("--manifest"),
            manifest_path.as_os_str(),
            OsStr::new("--generated-on"),
            OsStr::new("2026-09-10"),
        ],
        &sb.dir,
    );
    Export {
        success: out.status.success(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        si: fs::read(&out_path).ok(),
        manifest: fs::read(&manifest_path)
            .ok()
            .map(|b| serde_json::from_slice(&b).expect("manifest JSON")),
    }
}

/// (date, text, lines as (account, signed öre)) of one `#VER`.
type VoucherView = (String, String, Vec<(String, i64)>);

/// The vouchers of an SI file by voucher number.
fn vouchers_by_number(si: &[u8]) -> BTreeMap<String, VoucherView> {
    let text = decode_sie_bytes(si.to_vec());
    parse_vouchers(&text)
        .vouchers
        .iter()
        .map(|v| {
            (
                v.number.clone(),
                (
                    v.date.clone(),
                    v.text.clone().unwrap_or_default(),
                    v.rows
                        .iter()
                        .map(|t| (t.account.clone(), t.amount.0))
                        .collect(),
                ),
            )
        })
        .collect()
}

fn rows(doc: &Value) -> &Vec<Value> {
    doc["body"]["rows"].as_array().expect("rows")
}

fn row<'a>(doc: &'a Value, source_key: &str) -> &'a Value {
    rows(doc)
        .iter()
        .find(|r| r["source_key"] == source_key)
        .unwrap_or_else(|| panic!("{source_key} not in the decision document"))
}

/// An amount of the document: a string of digits with exactly two decimals,
/// never negative.
fn ore(v: &Value) -> i64 {
    let text = v.as_str().unwrap_or_else(|| panic!("{v} is not a string"));
    let (kronor, decimals) = text.split_once('.').expect("a decimal point");
    assert!(
        !kronor.is_empty()
            && kronor.bytes().all(|b| b.is_ascii_digit())
            && decimals.len() == 2
            && decimals.bytes().all(|b| b.is_ascii_digit()),
        "{text} is not an exact amount with two decimals"
    );
    Ore::parse(text).expect("amount").0
}

fn lines(row: &Value) -> &Vec<Value> {
    row["decision"]["lines"]
        .as_array()
        .unwrap_or_else(|| panic!("{row} has no decision"))
}

/// (account, signed öre) per line: debit +, credit −, as the SI file writes it.
fn signed_lines(row: &Value) -> Vec<(String, i64)> {
    lines(row)
        .iter()
        .map(|l| {
            (
                l["account"].as_str().expect("account").to_string(),
                ore(&l["debit"]) - ore(&l["credit"]),
            )
        })
        .collect()
}

/// SHA-256 through DuckDB (the crate has no hashing dependency).
struct Sha256(Workspace);

impl Sha256 {
    fn new(sb: &Sandbox) -> Self {
        Self(Workspace::create(&sb.path("dc-sha256-helper.duckdb")).expect("helper workspace"))
    }
    fn hex(&self, bytes: &[u8]) -> String {
        self.0.sha256_hex(bytes).expect("sha256")
    }
}

/// The canonical form the contract names, written here independently of the
/// engine: keys sorted, no whitespace, UTF-8 without ASCII escaping.
fn canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend(serde_json::to_vec(key).expect("key"));
                out.push(b':');
                canonical(&map[key.as_str()], out);
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                canonical(item, out);
            }
            out.push(b']');
        }
        scalar => out.extend(serde_json::to_vec(scalar).expect("scalar")),
    }
}

fn canonical_bytes(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    canonical(value, &mut out);
    out
}

fn edit_json(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut v: Value = serde_json::from_slice(&fs::read(path).expect("read json")).expect("json");
    edit(&mut v);
    fs::write(path, serde_json::to_vec_pretty(&v).expect("serialise")).expect("write json");
}

fn masterdata_file(root: &Path, prefix: &str) -> PathBuf {
    fs::read_dir(root)
        .expect("masterdata root")
        .map(|e| e.expect("entry").path())
        .find(|p| {
            p.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.starts_with(prefix))
        })
        .expect("masterdata file")
}

/// Every snapshot the agreement and balance proofs run on: name and bytes.
fn exporting_snapshots() -> Vec<(&'static str, Vec<u8>)> {
    let mut invoice = testgarden();
    set_method(&mut invoice, "invoice");
    // The sums agree, but the VAT is not 25 % of the net amount.
    let mut odd_vat = r2();
    odd_vat["vat_amount"] = "2999.00".into();
    odd_vat["total_amount"] = "14999.00".into();
    vec![
        ("testgarden-cash", testgarden_bytes()),
        ("testgarden-invoice", to_bytes(&invoice)),
        ("mini-cash", mini(|_| {})),
        ("mini-invoice", mini(|v| set_method(v, "invoice"))),
        (
            "mini-blocking",
            mini(|v| v["receipts"] = json!([r1(), odd_vat])),
        ),
        (
            "mini-not-vat-registered",
            mini(|v| v["entity"]["accounting_profile"]["vat_registered"] = "no".into()),
        ),
    ]
}

// ---------------------------------------------------------------------------
// K1 — the command boundary
// ---------------------------------------------------------------------------

// K1. Two independent runs of the same input give a byte-identical decision
// document and stdout — also when the masterdata is a byte-identical copy in
// another directory and the snapshot differs only in `generated_at`.
#[test]
fn k01_same_input_gives_the_same_decision_document_in_independent_runs() {
    let sb = Sandbox::new("k01-determinism");
    for (tag, raw) in [("full", testgarden_bytes()), ("mini", mini(|_| {}))] {
        let a = decide(&sb, &format!("{tag}-a"), &raw).ok();
        let b = decide(&sb, &format!("{tag}-b"), &raw).ok();
        assert_eq!(a.bytes(), b.bytes(), "{tag}: the document");
        assert_eq!(a.stdout, b.stdout, "{tag}: stdout");

        let copy = sb.masterdata_copy(&format!("md-{tag}"));
        let mut later: Value = serde_json::from_slice(&raw).expect("json");
        later["generated_at"] = "2027-01-01T00:00:00+01:00".into();
        let c = decide_with(&sb, &format!("{tag}-c"), &to_bytes(&later), &copy).ok();
        assert_eq!(a.bytes(), c.bytes(), "{tag}: another time, another place");
        assert_eq!(a.stdout, c.stdout, "{tag}: stdout");
    }
}

// K1. The document is canonical JSON and nothing in it is a clock, a path or
// a float: the file is the canonical form of what it parses to plus one line
// feed, and every number in it is an integer.
#[test]
fn k01_the_document_is_canonical_json_without_floats() {
    fn assert_no_float(v: &Value, path: &str) {
        match v {
            Value::Number(n) => assert!(n.is_i64() || n.is_u64(), "{path} is a float: {n}"),
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    assert_no_float(item, &format!("{path}[{i}]"));
                }
            }
            Value::Object(map) => {
                for (k, item) in map {
                    assert_no_float(item, &format!("{path}.{k}"));
                }
            }
            _ => {}
        }
    }
    let sb = Sandbox::new("k01-canonical");
    let d = decide(&sb, "run", &testgarden_bytes()).ok();
    let bytes = d.bytes();
    let doc = d.doc();
    let mut expected = canonical_bytes(&doc);
    expected.push(b'\n');
    assert_eq!(bytes, expected, "the file is its own canonical form");
    assert_no_float(&doc, "$");
    let text = String::from_utf8(bytes).expect("utf8");
    assert!(!text.contains("generated_at"), "no clock");
    let dir = sb.dir.to_string_lossy().replace('\\', "\\\\");
    assert!(!text.contains(dir.as_str()), "no path");
}

// K1. An existing file at the decision document's path is refused and left as
// it was (`create_new`); an existing file at the workspace path is refused and
// no document is written.
#[test]
fn k01_existing_files_are_refused_and_left_as_they_were() {
    let sb = Sandbox::new("k01-existing");
    let placeholder = b"placeholder - an existing file\n";

    fs::write(planned(&sb, "doc").decisions, placeholder).expect("placeholder");
    let snap = sb.path("dc-doc.input.json");
    fs::write(&snap, mini(|_| {})).expect("snapshot");
    let d = planned(&sb, "doc");
    let out = run(decide_args(&snap, &repo(SYNTHETIC_ROOT), &d), &sb.dir);
    assert!(!out.status.success() && out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("decide refused [OUTPUT_REFUSED]: could not create the output file: "),
        "{stderr}"
    );
    assert_eq!(fs::read(&d.decisions).expect("placeholder"), placeholder);

    fs::write(planned(&sb, "ws").workspace, placeholder).expect("placeholder");
    let d = decide(&sb, "ws", &mini(|_| {})).refused("WORKSPACE_REFUSED");
    assert!(
        d.stderr
            .contains("the workspace already exists — refusing to reuse or overwrite it"),
        "{}",
        d.stderr
    );
    assert_eq!(fs::read(&d.workspace).expect("placeholder"), placeholder);
}

// K1. An unknown option, a missing option and a repeated option are refused
// with the usage line; nothing is written.
#[test]
fn k01_wrong_options_are_refused_and_nothing_is_written() {
    let sb = Sandbox::new("k01-options");
    let snap = sb.path("dc-input.json");
    fs::write(&snap, mini(|_| {})).expect("snapshot");
    let d = planned(&sb, "run");
    let good = decide_args(&snap, &repo(SYNTHETIC_ROOT), &d);

    let mut unknown = good.clone();
    unknown.push("--generated-on".into());
    unknown.push("2026-09-10".into());
    let missing: Vec<OsString> = good[..7].to_vec();
    let mut repeated = good.clone();
    repeated.push("--decisions".into());
    repeated.push(d.decisions.clone().into());

    for (what, args) in [
        ("unknown", unknown),
        ("missing", missing),
        ("repeated", repeated),
    ] {
        let out = run(args, &sb.dir);
        assert!(!out.status.success(), "{what}");
        assert!(out.stdout.is_empty(), "{what}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("usage: sieverk decide --snapshot"),
            "{what}: {stderr}"
        );
        assert!(!d.workspace.exists() && !d.decisions.exists(), "{what}");
    }
}

// K1 / K5. A refusal of the whole run carries a stable code in a fixed place,
// prints nothing on stdout and writes no decision document. Three of them:
// a structurally broken row (the snapshot is rejected as a whole), masterdata
// that does not load (no workspace is created), and a snapshot without an
// accounting identity and fiscal period (schema 1.1).
#[test]
fn k01_a_refusal_of_the_whole_run_carries_a_stable_code() {
    let sb = Sandbox::new("k01-refusals");

    let mut broken_sum = r2();
    broken_sum["total_amount"] = "15000.01".into();
    let raw = mini(|v| v["receipts"] = json!([r1(), broken_sum]));
    let d = decide(&sb, "row", &raw).refused("SNAPSHOT_REJECTED");
    assert!(
        d.stderr.starts_with(
            "decide refused [SNAPSHOT_REJECTED]: ingest failed: snapshot rejected: \
             receipts[1].net_amount: receipt:102 "
        ),
        "{}",
        d.stderr
    );

    let root = sb.masterdata_copy("md-inactive");
    edit_json(&masterdata_file(&root, "chart-"), |v| {
        let account = v["accounts"]
            .as_array_mut()
            .expect("accounts")
            .iter_mut()
            .find(|a| a["number"] == "4470")
            .expect("4470");
        account["roles"]["active"] = false.into();
    });
    let d = decide_with(&sb, "masterdata", &mini(|_| {}), &root).refused("MASTERDATA_INVALID");
    assert!(
        d.stderr.contains("account 4470 is inactive"),
        "{}",
        d.stderr
    );
    assert!(!d.workspace.exists(), "no workspace is created");

    let old = fs::read(repo("fixtures/snapshots/testgarden-2026-1.1.json")).expect("fixture");
    let d = decide(&sb, "context", &old).refused("EXPORT_CONTEXT_REFUSED");
    assert_eq!(
        d.stderr.trim_end(),
        "decide refused [EXPORT_CONTEXT_REFUSED]: the snapshot carries no accounting identity"
    );
}

// ---------------------------------------------------------------------------
// K2 — balanced, exact, from the source row, and the same as the SI file
// ---------------------------------------------------------------------------

// K2. Every decision balances: the debit lines and the credit lines both sum
// to the totals the decision states, the totals are equal, each line has
// exactly one positive side, and every amount is an exact decimal string.
#[test]
fn k02_every_decision_balances_in_exact_decimal_strings() {
    let sb = Sandbox::new("k02-balance");
    let mut decisions = 0;
    for (tag, raw) in exporting_snapshots() {
        let doc = decide(&sb, tag, &raw).ok().doc();
        for r in rows(&doc) {
            if r["outcome"] != "decision" {
                continue;
            }
            decisions += 1;
            let key = &r["source_key"];
            let (mut debit, mut credit) = (0i64, 0i64);
            for (i, l) in lines(r).iter().enumerate() {
                assert_eq!(l["line_no"], i, "{tag} {key}: line order");
                let (d, c) = (ore(&l["debit"]), ore(&l["credit"]));
                assert!((d > 0) != (c > 0), "{tag} {key}: one side per line: {l}");
                debit += d;
                credit += c;
            }
            assert_eq!(debit, credit, "{tag} {key}: debit = credit");
            assert_eq!(ore(&r["decision"]["debit_total"]), debit, "{tag} {key}");
            assert_eq!(ore(&r["decision"]["credit_total"]), credit, "{tag} {key}");
        }
    }
    assert_eq!(decisions, 4 + 4 + 3 + 3 + 2, "decisions checked");
}

// K2. Every line's amount is one amount of its source row, exactly as the
// snapshot states it, and the line says which: a receipt's cost is its net
// amount, its input VAT its VAT amount and its counter line its total; an
// income's counter line is the amount including VAT, its revenue the amount
// excluding VAT and its output VAT the VAT amount.
#[test]
fn k02_every_line_amount_is_an_amount_of_its_source_row() {
    let sb = Sandbox::new("k02-source");
    let expected: BTreeMap<(&str, &str), (&str, &str)> = [
        (("receipt", "expense"), ("net_amount", "debit")),
        (("receipt", "input_vat"), ("vat_amount", "debit")),
        (("receipt", "counter"), ("total_amount", "credit")),
        (("income", "counter"), ("amount_inc_vat", "debit")),
        (("income", "income"), ("amount_ex_vat", "credit")),
        (("income", "output_vat"), ("vat_amount", "credit")),
    ]
    .into_iter()
    .collect();
    let mut checked = 0;
    for (tag, raw) in exporting_snapshots() {
        let snapshot: Value = serde_json::from_slice(&raw).expect("json");
        let doc = decide(&sb, tag, &raw).ok().doc();
        for r in rows(&doc) {
            if r["outcome"] != "decision" {
                continue;
            }
            let key = r["source_key"].as_str().expect("source_key");
            let source = r["source"].as_str().expect("source");
            let kind = if source == "receipt" {
                "receipts"
            } else {
                "income_entries"
            };
            let source_row = snapshot[kind]
                .as_array()
                .expect("rows")
                .iter()
                .find(|s| s["source_key"] == key)
                .expect("the source row");
            for l in lines(r) {
                let role = l["role"].as_str().expect("role");
                let (field, side) = expected[&(source, role)];
                assert_eq!(l["amount_source"], field, "{tag} {key} {role}");
                assert_eq!(l[side], source_row[field], "{tag} {key} {role}: the amount");
                let other = if side == "debit" { "credit" } else { "debit" };
                assert_eq!(l[other], "0.00", "{tag} {key} {role}");
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 16 * 3, "lines checked");
}

// K2 / K9. Every line names the rule that gave it, and the rule's account in
// the masterdata is the line's account; the ruleset version and status stand
// on every line. Read against the masterdata files themselves.
#[test]
fn k02_every_line_names_the_rule_that_gave_its_account() {
    let sb = Sandbox::new("k02-rules");
    let root = repo(SYNTHETIC_ROOT);
    let load = |prefix: &str| -> Value {
        serde_json::from_slice(&fs::read(masterdata_file(&root, prefix)).expect("md")).expect("md")
    };
    let (ruleset, vat, counter) = (
        load("ruleset-"),
        load("vat-rules-"),
        load("counter-accounts-"),
    );
    let doc = decide(&sb, "run", &testgarden_bytes()).ok().doc();
    let mut checked = 0;
    for r in rows(&doc) {
        if r["outcome"] != "decision" {
            continue;
        }
        let decision = &r["decision"];
        for l in lines(r) {
            let kind = l["rule_kind"].as_str().expect("rule_kind");
            let account = match kind {
                "accounting_case" => {
                    assert_eq!(l["rule_id"], decision["rule_case_id"]);
                    ruleset["cases"]
                        .as_array()
                        .expect("cases")
                        .iter()
                        .find(|c| c["case_id"] == l["rule_id"])
                        .expect("the rule case")["account"]
                        .clone()
                }
                "vat_rule" => {
                    assert_eq!(l["rule_id"], decision["vat_rule_id"]);
                    vat["rules"]
                        .as_array()
                        .expect("rules")
                        .iter()
                        .find(|c| c["id"] == l["rule_id"])
                        .expect("the VAT rule")["vat_account"]
                        .clone()
                }
                "counter_rule" => {
                    assert!(l["rule_id"].is_null(), "a counter row has no id");
                    let named = &decision["counter_rule"];
                    counter["rows"]
                        .as_array()
                        .expect("rows")
                        .iter()
                        .find(|c| {
                            c["source"] == named["source"]
                                && c["key"] == named["key"]
                                && c["bookkeeping_method"] == named["bookkeeping_method"]
                        })
                        .expect("the counter row")["account"]
                        .clone()
                }
                other => panic!("unexpected rule kind {other}"),
            };
            assert_eq!(l["account"], account, "{}: {kind}", r["source_key"]);
            assert_eq!(l["ruleset_version"], ruleset["ruleset_version"]);
            assert_eq!(l["ruleset_status"], ruleset["review_status"]);
            let expected_kind = match l["role"].as_str().expect("role") {
                "expense" | "income" => "accounting_case",
                "input_vat" | "output_vat" => "vat_rule",
                "counter" => "counter_rule",
                other => panic!("unexpected role {other}"),
            };
            assert_eq!(kind, expected_kind);
            checked += 1;
        }
    }
    assert_eq!(checked, 12);
    let receipt_1 = &row(&doc, "receipt:1")["decision"];
    assert_eq!(receipt_1["rule_case_id"], "bransle.default");
    assert_eq!(
        receipt_1["counter_rule"],
        json!({"bookkeeping_method": null, "key": "company_account", "source": "receipt"})
    );
}

// K2 / K3 / K5. ONE decision path: on every snapshot that exports, the rows
// with a decision are exactly the rows `export-sie` writes a voucher for, with
// the same lines in the same order, the same date and the same text; every
// other row is a stop whose code is the manifest's exclusion reason, with the
// same finding codes; and both commands name the same run.
#[test]
fn k02_decisions_and_the_vouchers_of_export_sie_agree_line_for_line() {
    let sb = Sandbox::new("k02-agree");
    let (mut vouchers_seen, mut stops_seen) = (0, 0);
    for (tag, raw) in exporting_snapshots() {
        let d = decide(&sb, tag, &raw).ok();
        let doc = d.doc();
        let e = export_with(&sb, tag, &raw, &repo(SYNTHETIC_ROOT));
        assert!(e.success, "{tag}: {}", e.stderr);
        let manifest = e.manifest.expect("manifest");
        let vouchers = vouchers_by_number(&e.si.expect("SI file"));

        assert_eq!(
            doc["provenance"]["decision_sha256"], manifest["decision_sha256"],
            "{tag}"
        );
        assert_eq!(
            doc["provenance"]["snapshot_sha256"], manifest["snapshot_sha256"],
            "{tag}"
        );
        let cases = manifest["cases"].as_array().expect("cases");
        assert_eq!(rows(&doc).len(), cases.len(), "{tag}: every row once");
        for (r, c) in rows(&doc).iter().zip(cases) {
            let key = &r["source_key"];
            assert_eq!(r["source_key"], c["source_key"], "{tag}");
            assert_eq!(r["case_seq"], c["case_seq"], "{tag} {key}");
            assert_eq!(r["source"], c["source"], "{tag} {key}");
            let codes: Vec<Value> = r["findings"]
                .as_array()
                .expect("findings")
                .iter()
                .map(|f| f["code"].clone())
                .collect();
            assert_eq!(Value::Array(codes), c["finding_codes"], "{tag} {key}");
            if c["outcome"] == "voucher" {
                let no = c["ver_no"].as_u64().expect("ver_no").to_string();
                let (date, text, voucher_lines) = &vouchers[&no];
                assert_eq!(r["outcome"], "decision", "{tag} {key}");
                assert_eq!(&signed_lines(r), voucher_lines, "{tag} {key}: lines");
                let day = r["decision"]["booking_date"].as_str().expect("date");
                assert_eq!(&day.replace('-', ""), date, "{tag} {key}: date");
                assert_eq!(r["decision"]["text"], text.as_str(), "{tag} {key}: text");
                assert_eq!(r["decision"]["status"], c["status"], "{tag} {key}");
                assert_eq!(
                    ore(&r["decision"]["debit_total"]),
                    c["amount_ore"].as_i64().expect("amount"),
                    "{tag} {key}: the manifest's amount"
                );
                vouchers_seen += 1;
            } else {
                assert_eq!(r["outcome"], "stop", "{tag} {key}");
                assert_eq!(r["stop"]["code"], c["reason"], "{tag} {key}");
                assert!(r["decision"].is_null(), "{tag} {key}");
                stops_seen += 1;
            }
        }
        let summary = &doc["body"]["summary"];
        assert_eq!(summary["rows"], manifest["summary"]["cases"], "{tag}");
        assert_eq!(
            summary["decisions"], manifest["summary"]["vouchers"],
            "{tag}"
        );
        assert_eq!(summary["stops"], manifest["summary"]["excluded"], "{tag}");
    }
    assert_eq!(vouchers_seen, 16);
    assert_eq!(stops_seen, 23 + 23 + 1 + 3);

    // And where `export-sie` refuses a snapshot for what it lacks, so does `decide`.
    for name in ["minimal-1.0.json", "minimal-1.1.json"] {
        let raw = fs::read(repo("fixtures/snapshots").join(name)).expect("fixture");
        let tag = name.replace('.', "-");
        let e = export_with(&sb, &tag, &raw, &repo(SYNTHETIC_ROOT));
        assert!(!e.success && e.si.is_none(), "{name}");
        let d = decide(&sb, &tag, &raw).refused("EXPORT_CONTEXT_REFUSED");
        assert!(
            d.stderr
                .trim_end()
                .ends_with(&format!("]: {}", e.stderr.trim_end())),
            "{name}: {} / {}",
            d.stderr,
            e.stderr
        );
    }
}

// ---------------------------------------------------------------------------
// K5 / K6 — a row without a decision is a stop, never an omission
// ---------------------------------------------------------------------------

// K5 / K6. Every source row is in the document exactly once, in snapshot
// order, as a decision or as a stop with one of the six codes; the summary
// counts them. Synthetic Testgården: 4 decisions, 23 stops.
#[test]
fn k05_every_source_row_is_a_decision_or_a_stop_never_an_omission() {
    let sb = Sandbox::new("k05-rows");
    let raw = testgarden_bytes();
    let snapshot = testgarden();
    let d = decide(&sb, "run", &raw).ok();
    let doc = d.doc();
    let expected: Vec<Value> = ["receipts", "income_entries"]
        .iter()
        .flat_map(|kind| snapshot[*kind].as_array().expect("rows").iter())
        .map(|r| r["source_key"].clone())
        .collect();
    let found: Vec<Value> = rows(&doc).iter().map(|r| r["source_key"].clone()).collect();
    assert_eq!(found, expected);
    assert_eq!(found.len(), 27);

    let mut by_code: BTreeMap<String, u64> =
        STOP_CODES.iter().map(|c| (c.to_string(), 0)).collect();
    let mut decisions = 0;
    for (i, r) in rows(&doc).iter().enumerate() {
        assert_eq!(r["case_seq"], i);
        let mut keys: Vec<&str> = r
            .as_object()
            .expect("row")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "case_seq",
                "decision",
                "findings",
                "outcome",
                "source",
                "source_fingerprint",
                "source_key",
                "stop"
            ]
        );
        match r["outcome"].as_str().expect("outcome") {
            "decision" => {
                assert!(r["stop"].is_null() && r["decision"].is_object(), "{r}");
                decisions += 1;
            }
            "stop" => {
                assert!(r["decision"].is_null() && r["stop"].is_object(), "{r}");
                let code = r["stop"]["code"].as_str().expect("code");
                *by_code
                    .get_mut(code)
                    .unwrap_or_else(|| panic!("unknown stop code {code}")) += 1;
            }
            other => panic!("unexpected outcome {other}"),
        }
    }
    assert_eq!(decisions, 4);
    let summary = &doc["body"]["summary"];
    assert_eq!(summary["rows"], 27);
    assert_eq!(summary["decisions"], 4);
    assert_eq!(summary["stops"], 23);
    assert_eq!(summary["stops_by_code"], json!(by_code));
    assert_eq!(d.kv("rows"), "27");
    assert_eq!(d.kv("decisions"), "4");
    assert_eq!(d.kv("stops"), "23");
}

// K5 / K6. The stops say why, in codes: a blocking finding stops only its own
// row and the row lists its findings with their severity; an entity that is
// not registered for VAT gets a stop on every row. A stop carries no day.
#[test]
fn k05_a_stop_carries_its_code_and_the_rows_findings() {
    let sb = Sandbox::new("k05-stops");
    let mut odd_vat = r2();
    odd_vat["vat_amount"] = "2999.00".into();
    odd_vat["total_amount"] = "14999.00".into();
    let doc = decide(
        &sb,
        "blocking",
        &mini(|v| v["receipts"] = json!([r1(), odd_vat])),
    )
    .ok()
    .doc();
    let stopped = row(&doc, "receipt:102");
    assert_eq!(
        stopped["stop"],
        json!({"booking_date": null, "booking_date_rule": null, "code": "BLOCKING_FINDINGS"})
    );
    assert_eq!(
        stopped["findings"],
        json!([
            {"code": "VAT_MISMATCH", "severity": "blocking"},
            {"code": "MISSING_EVIDENCE", "severity": "warning"}
        ])
    );
    assert_eq!(row(&doc, "receipt:101")["outcome"], "decision");
    assert_eq!(row(&doc, "income:201")["outcome"], "decision");
    // A warning alone stops nothing: the decided rows carry theirs.
    assert_eq!(
        row(&doc, "receipt:101")["findings"],
        json!([{"code": "MISSING_EVIDENCE", "severity": "warning"}])
    );

    let raw = mini(|v| v["entity"]["accounting_profile"]["vat_registered"] = "no".into());
    let doc = decide(&sb, "vat", &raw).ok().doc();
    for key in ["receipt:101", "receipt:102", "income:201"] {
        assert_eq!(
            row(&doc, key)["stop"]["code"],
            "ENTITY_NOT_VAT_REGISTERED",
            "{key}"
        );
    }
    assert_eq!(doc["body"]["summary"]["decisions"], 0);
}

// ---------------------------------------------------------------------------
// K6 — draft rules
// ---------------------------------------------------------------------------

// K6. The tracked synthetic masterdata is DRAFT, and the document never
// presents a decision from it as approved: the masterdata block and every line
// say `draft`, stdout says `draft`, and no decision is `Automatic`.
#[test]
fn k06_a_decision_from_draft_rules_says_draft_on_every_line() {
    let sb = Sandbox::new("k06-draft");
    let d = decide(&sb, "run", &testgarden_bytes()).ok();
    let doc = d.doc();
    assert_eq!(doc["body"]["masterdata"]["ruleset_status"], "draft");
    assert_eq!(d.kv("ruleset_status"), "draft");
    let mut checked = 0;
    for r in rows(&doc) {
        if r["outcome"] != "decision" {
            continue;
        }
        assert_eq!(r["decision"]["status"], "Conditional", "{r}");
        for l in lines(r) {
            assert_eq!(l["ruleset_status"], "draft", "{l}");
            assert_eq!(l["ruleset_version"], "2026.1", "{l}");
            checked += 1;
        }
    }
    assert_eq!(checked, 12);
    let text = String::from_utf8(d.bytes()).expect("utf8");
    assert!(!text.contains("approved"), "nothing here is approved");
}

// ---------------------------------------------------------------------------
// K7 — free text
// ---------------------------------------------------------------------------

// K7. The customer's free text never reaches the decision document, stdout or
// stderr: none of seven free-text values, the legal name or the business
// identifier. A receipt with a free-text category is a stop, and the text of
// every decision is a category or income type of the masterdata.
#[test]
fn k07_customer_free_text_never_reaches_the_decision_document() {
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
    let snapshot: Value = serde_json::from_slice(&raw).expect("json");
    let identity = &snapshot["entity"]["accounting_identity"];
    let legal_name = identity["legal_name"].as_str().expect("legal name");
    let identifier = identity["business_identifier"]
        .as_str()
        .expect("identifier");

    let d = decide(&sb, "run", &raw).ok();
    let doc = d.doc();
    assert_eq!(
        row(&doc, "receipt:103")["stop"]["code"],
        "BLOCKING_FINDINGS"
    );
    let ruleset: Value = serde_json::from_slice(
        &fs::read(masterdata_file(&repo(SYNTHETIC_ROOT), "ruleset-")).expect("ruleset"),
    )
    .expect("ruleset");
    let names: Vec<&Value> = ruleset["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .flat_map(|c| [&c["category"], &c["income_type"]])
        .filter(|n| !n.is_null())
        .collect();
    for r in rows(&doc) {
        if r["outcome"] == "decision" {
            assert!(names.contains(&&r["decision"]["text"]), "{r}");
        }
    }

    let text = String::from_utf8(d.bytes()).expect("utf8");
    for needle in FREE_TEXT.iter().copied().chain([legal_name, identifier]) {
        for (place, hay) in [
            ("document", &text),
            ("stdout", &d.stdout),
            ("stderr", &d.stderr),
        ] {
            assert!(!hay.contains(needle), "{needle} in the {place}");
        }
    }
}

// ---------------------------------------------------------------------------
// K8 — provenance
// ---------------------------------------------------------------------------

// K8. The provenance block is checkable from outside: `body_sha256` is the
// SHA-256 of the canonical form of `body`, stdout's `decisions_sha256` and
// `decisions_bytes` are those of the file, and the engine says what it is.
#[test]
fn k08_the_body_digest_and_the_file_digest_are_what_they_say() {
    let sb = Sandbox::new("k08-digests");
    let d = decide(&sb, "run", &testgarden_bytes()).ok();
    let doc = d.doc();
    let sha = Sha256::new(&sb);
    let body = canonical_bytes(&doc["body"]);
    assert_eq!(doc["provenance"]["body_sha256"], sha.hex(&body).as_str());
    assert_eq!(d.kv("body_sha256"), sha.hex(&body));
    let bytes = d.bytes();
    assert_eq!(d.kv("decisions_sha256"), sha.hex(&bytes));
    assert_eq!(d.kv("decisions_bytes"), bytes.len().to_string());

    let engine = &doc["body"]["engine"];
    assert_eq!(engine["name"], "SIEverk");
    assert_eq!(engine["version"], env!("CARGO_PKG_VERSION"));
    // The commit is stated only when the build was given one; never guessed.
    match option_env!("SIEVERK_BUILD_COMMIT") {
        Some(commit) => assert_eq!(engine["commit"], commit),
        None => assert!(engine["commit"].is_null(), "{engine}"),
    }
    assert_eq!(doc["body"]["masterdata"]["file_count"], 6);
}

// ---------------------------------------------------------------------------
// K10 — one row alone
// ---------------------------------------------------------------------------

// K10. Every row gets the same row in the decision document alone in a
// snapshot as in the full year — outcome, stop, findings, booking date, rule,
// lines — except `case_seq`, its position. Synthetic Testgården, cash method,
// draft rules; four of the 27 rows have lines.
#[test]
fn k10_every_row_alone_gets_the_same_row_as_in_the_full_year() {
    let sb = Sandbox::new("k10");
    let full = decide(&sb, "full", &testgarden_bytes()).ok().doc();
    let snapshot = testgarden();
    let mut compared = 0;
    for kind in ["receipts", "income_entries"] {
        for source_row in snapshot[kind].as_array().expect("rows") {
            let key = source_row["source_key"].as_str().expect("source_key");
            let mut one = testgarden();
            one["receipts"] = json!([]);
            one["income_entries"] = json!([]);
            one[kind] = json!([source_row.clone()]);
            let tag = key.replace(':', "-");
            let alone = decide(&sb, &tag, &to_bytes(&one)).ok().doc();
            assert_eq!(rows(&alone).len(), 1, "{key}");
            let mut a = rows(&alone)[0].clone();
            let mut b = row(&full, key).clone();
            assert_eq!(a["case_seq"], 0, "{key}");
            a["case_seq"] = Value::Null;
            b["case_seq"] = Value::Null;
            assert_eq!(a, b, "{key}");
            compared += 1;
        }
    }
    assert_eq!(compared, 27);
}

// ---------------------------------------------------------------------------
// E3 — the rounding line
// ---------------------------------------------------------------------------

// E3. With a rounding account in the masterdata a receipt with öre rounding
// gets a fourth line with the role `rounding`, on the side of the sign, and
// the decision still balances; without one the row is a stop. Account 4470 as
// rounding account is TEST ONLY (as in `tests/e3_real_bridge.rs`) — not an
// accounting decision and not in any tracked masterdata.
#[test]
fn e3_a_rounding_line_balances_and_without_a_rounding_account_the_row_stops() {
    let sb = Sandbox::new("e3");
    let root = sb.masterdata_copy("md-rounding");
    edit_json(&masterdata_file(&root, "counter-accounts-"), |v| {
        v["rounding_account"] = "4470".into();
    });
    for (tag, rounding, total, side) in [
        ("pos", "0.30", "1000.30", "debit"),
        ("neg", "-0.30", "999.70", "credit"),
    ] {
        let mut rounded = r1();
        rounded["rounding_amount"] = rounding.into();
        rounded["total_amount"] = total.into();
        let raw = mini(|v| v["receipts"] = json!([rounded, r2()]));

        let doc = decide_with(&sb, tag, &raw, &root).ok().doc();
        let r = row(&doc, "receipt:101");
        let found = lines(r);
        assert_eq!(found.len(), 4, "{tag}");
        let fourth = &found[3];
        assert_eq!(fourth["role"], "rounding", "{tag}");
        assert_eq!(fourth["account"], "4470", "{tag}");
        assert_eq!(fourth["rule_kind"], "rounding_account", "{tag}");
        assert!(fourth["rule_id"].is_null(), "{tag}");
        assert_eq!(fourth["amount_source"], "rounding_amount", "{tag}");
        assert_eq!(fourth[side], "0.30", "{tag}");
        assert_eq!(found[2]["credit"], total, "{tag}: the counter line");
        assert_eq!(
            r["decision"]["debit_total"], r["decision"]["credit_total"],
            "{tag}"
        );
        assert_eq!(
            signed_lines(r).iter().map(|l| l.1).sum::<i64>(),
            0,
            "{tag}: balanced"
        );

        // The tracked synthetic masterdata has no rounding account.
        let doc = decide(&sb, &format!("{tag}-none"), &raw).ok().doc();
        assert_eq!(
            row(&doc, "receipt:101")["stop"]["code"],
            "ROUNDING_NOT_IMPLEMENTED",
            "{tag}"
        );
    }
}

// ---------------------------------------------------------------------------
// M2-DECIDE-02 — fingerprints, the engine's identity, work data
// ---------------------------------------------------------------------------

const SOURCE_FINGERPRINT: &str = "sieverk-source-fingerprint/1";
const DECISION_FINGERPRINT: &str = "sieverk-decision-fingerprint/1";
const VECTORS: &str = "fixtures/decisions/contract-vectors.json";
/// The ledger's tests verify a copy of the same file and pin the same digest.
const VECTORS_SHA256: &str = "ae6e79257fefe6cbfdcf686c7f99dc1a2a9a8f9862cd11cd355846e0949643bf";

fn is_sha256(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The source fingerprint, written here independently of the engine.
fn source_fingerprint(sha: &Sha256, snapshot_row: &Value) -> String {
    sha.hex(&canonical_bytes(
        &json!({ "fingerprint": SOURCE_FINGERPRINT, "row": snapshot_row }),
    ))
}

/// The decision fingerprint of a document row with a decision, written here
/// independently of the engine, from the fields a ledger stores.
fn decision_fingerprint(sha: &Sha256, row: &Value) -> String {
    let five: Vec<Value> = lines(row)
        .iter()
        .map(|l| {
            json!({
                "line_no": l["line_no"],
                "account": l["account"],
                "role": l["role"],
                "debit": l["debit"],
                "credit": l["credit"],
            })
        })
        .collect();
    sha.hex(&canonical_bytes(&json!({
        "fingerprint": DECISION_FINGERPRINT,
        "source_key": row["source_key"],
        "booking_date": row["decision"]["booking_date"],
        "lines": five,
    })))
}

/// (source fingerprint, decision fingerprint) of `source_key` in `doc`.
fn fingerprints(doc: &Value, source_key: &str) -> (String, String) {
    let r = row(doc, source_key);
    (
        r["source_fingerprint"]
            .as_str()
            .expect("source")
            .to_string(),
        r["decision"]["decision_fingerprint"]
            .as_str()
            .expect("decision")
            .to_string(),
    )
}

// M2-DECIDE-02. Every row — a decision or a stop — carries the fingerprint of
// the row exactly as the snapshot carries it, and every decision carries the
// fingerprint of its booking. Both are recomputed here from the snapshot and
// from the document's own fields; the document names the two formulas.
#[test]
fn d02_every_row_carries_its_source_fingerprint_and_every_decision_its_own() {
    let sb = Sandbox::new("d02-fingerprints");
    let sha = Sha256::new(&sb);
    let (mut decided, mut stopped) = (0, 0);
    for (tag, raw) in exporting_snapshots() {
        let doc = decide(&sb, tag, &raw).ok().doc();
        assert_eq!(
            doc["body"]["fingerprints"],
            json!({ "source": SOURCE_FINGERPRINT, "decision": DECISION_FINGERPRINT }),
            "{tag}"
        );
        let snapshot: Value = serde_json::from_slice(&raw).expect("json");
        let source_rows: Vec<&Value> = ["receipts", "income_entries"]
            .iter()
            .flat_map(|kind| snapshot[*kind].as_array().expect("rows"))
            .collect();
        assert_eq!(rows(&doc).len(), source_rows.len(), "{tag}");
        for (r, source_row) in rows(&doc).iter().zip(source_rows) {
            let key = r["source_key"].as_str().expect("source_key");
            assert!(is_sha256(&r["source_fingerprint"]), "{tag} {key}");
            assert_eq!(
                r["source_fingerprint"],
                source_fingerprint(&sha, source_row).as_str(),
                "{tag} {key}"
            );
            if r["outcome"] == "decision" {
                assert_eq!(
                    r["decision"]["decision_fingerprint"],
                    decision_fingerprint(&sha, r).as_str(),
                    "{tag} {key}"
                );
                decided += 1;
            } else {
                assert!(r["decision"].is_null(), "{tag} {key}");
                assert!(
                    r["stop"].get("decision_fingerprint").is_none(),
                    "{tag} {key}"
                );
                stopped += 1;
            }
        }
    }
    assert!(
        decided > 0 && stopped > 0,
        "{decided} decisions, {stopped} stops"
    );
}

// M2-DECIDE-02. The decision fingerprint is the booking's and nothing else's:
// another time, other masterdata bytes and other free text on the row leave it
// as it was; another amount, another day or another row changes it. The source
// fingerprint follows the row: any change of the row changes it, a change of
// another row or of the masterdata does not. Draft rules, invented rows.
#[test]
fn d02_the_decision_fingerprint_follows_the_booking_and_nothing_else() {
    let sb = Sandbox::new("d02-stability");
    let base = decide(&sb, "base", &mini(|_| {})).ok().doc();
    let (r1_source, r1_decision) = fingerprints(&base, "receipt:101");
    let r2_was = fingerprints(&base, "receipt:102");
    let i1_was = fingerprints(&base, "income:201");
    assert_ne!(r1_source, r2_was.0);
    assert_ne!(r1_decision, r2_was.1);

    // Other masterdata bytes, the same accounts: every account gets a new name.
    let root = sb.masterdata_copy("md-renamed");
    edit_json(&masterdata_file(&root, "chart-"), |v| {
        for account in v["accounts"].as_array_mut().expect("accounts") {
            let name = account["name"].as_str().expect("name").to_string();
            account["name"] = format!("{name} (renamed)").into();
        }
    });
    let renamed = decide_with(&sb, "renamed", &mini(|_| {}), &root).ok().doc();
    assert_ne!(
        renamed["provenance"]["masterdata_sha256"], base["provenance"]["masterdata_sha256"],
        "the masterdata is another"
    );
    for (key, was) in [
        ("receipt:101", &(r1_source.clone(), r1_decision.clone())),
        ("receipt:102", &r2_was),
        ("income:201", &i1_was),
    ] {
        assert_eq!(
            &fingerprints(&renamed, key),
            was,
            "{key}: other masterdata bytes"
        );
    }

    // Other free text on the row: another source, the same booking.
    let reworded = mini(|v| {
        v["receipts"][0]["vendor"] = "Another Invented Supplier AB".into();
        v["receipts"][0]["note"] = "Reworded".into();
    });
    let reworded = decide(&sb, "reworded", &reworded).ok().doc();
    let (source, decision) = fingerprints(&reworded, "receipt:101");
    assert_ne!(source, r1_source, "the row changed");
    assert_eq!(decision, r1_decision, "the booking did not");
    assert_ne!(
        reworded["provenance"]["snapshot_sha256"],
        base["provenance"]["snapshot_sha256"]
    );
    assert_eq!(
        fingerprints(&reworded, "receipt:102"),
        r2_was,
        "another row"
    );
    assert_eq!(fingerprints(&reworded, "income:201"), i1_was, "another row");

    // Another amount, another day, another row id: another booking.
    let mut amount = r1();
    amount["net_amount"] = "900.00".into();
    amount["vat_amount"] = "225.00".into();
    amount["total_amount"] = "1125.00".into();
    let mut day = r1();
    day["date"] = "2026-03-15".into();
    let moved = receipt(101, "Bränsle", "2026-03-14", "800.00", "200.00", "1000.00");
    let mut moved_to_103 = moved.clone();
    moved_to_103["id"] = 103.into();
    moved_to_103["source_key"] = "receipt:103".into();
    for (tag, key, changed) in [
        ("amount", "receipt:101", amount),
        ("day", "receipt:101", day),
        ("moved", "receipt:103", moved_to_103),
    ] {
        let doc = decide(&sb, tag, &mini(|v| v["receipts"] = json!([changed, r2()])))
            .ok()
            .doc();
        let (source, decision) = fingerprints(&doc, key);
        assert_ne!(source, r1_source, "{tag}: the row");
        assert_ne!(decision, r1_decision, "{tag}: the booking");
        assert_eq!(
            fingerprints(&doc, "receipt:102"),
            r2_was,
            "{tag}: another row"
        );
    }
}

fn static_role(role: &str) -> &'static str {
    match role {
        "expense" => "expense",
        "income" => "income",
        "input_vat" => "input_vat",
        "output_vat" => "output_vat",
        "rounding" => "rounding",
        "counter" => "counter",
        other => panic!("unknown role {other}"),
    }
}

// M2-DECIDE-02. The shared contract vectors: the canonical form, the two
// fingerprint formulas and the masterdata identity, as a file the ledger's
// tests verify too (the same bytes — the digest is pinned on both sides). The
// engine's functions and this file's independent canonical form both give
// exactly what the file states.
#[test]
fn d02_the_shared_contract_vectors_hold_in_the_engine() {
    let sb = Sandbox::new("d02-vectors");
    let sha = Sha256::new(&sb);
    let bytes = fs::read(repo(VECTORS)).expect("vectors");
    assert_eq!(sha.hex(&bytes), VECTORS_SHA256, "the vectors file changed");
    let vectors: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(vectors["format"], "sieverk-contract-vectors/1");
    let text = |v: &Value| v.as_str().expect("text").as_bytes().to_vec();
    let each = |member: &str| vectors[member].as_array().expect("vectors").clone();

    for v in each("canonical") {
        let name = &v["name"];
        let engine = canonical_json_bytes(&v["value"]).expect("canonical");
        assert_eq!(engine, text(&v["canonical"]), "{name}");
        assert_eq!(canonical_bytes(&v["value"]), engine, "{name}");
        assert_eq!(
            sha.hex(&engine),
            v["sha256"].as_str().expect("sha"),
            "{name}"
        );
    }
    assert_eq!(each("canonical").len(), 9);

    for v in each("source_fingerprints") {
        let name = &v["name"];
        assert_eq!(v["formula"], SOURCE_FINGERPRINT, "{name}");
        let preimage = source_fingerprint_preimage(&v["row"]).expect("preimage");
        assert_eq!(preimage, text(&v["preimage"]), "{name}");
        assert_eq!(
            sha.hex(&preimage),
            v["sha256"].as_str().expect("sha"),
            "{name}"
        );
        assert_eq!(
            source_fingerprint(&sha, &v["row"]),
            v["sha256"].as_str().expect("sha")
        );
    }
    assert_eq!(each("source_fingerprints").len(), 5);

    for v in each("decision_fingerprints") {
        let name = &v["name"];
        assert_eq!(v["formula"], DECISION_FINGERPRINT, "{name}");
        let lines: Vec<Line> = v["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .map(|l| Line {
                line_no: i32::try_from(l["line_no"].as_i64().expect("line_no")).expect("i32"),
                account: l["account"].as_str().expect("account").to_string(),
                role: static_role(l["role"].as_str().expect("role")),
                debit: l["debit"].as_str().expect("debit").to_string(),
                credit: l["credit"].as_str().expect("credit").to_string(),
                // Not part of the fingerprint: any value gives the same one.
                amount_source: "net_amount",
                rule_kind: "accounting_case",
                rule_id: Some(format!("any-{name}")),
                ruleset_version: "any".to_string(),
                ruleset_status: "draft".to_string(),
            })
            .collect();
        let preimage = decision_fingerprint_preimage(
            v["source_key"].as_str().expect("source_key"),
            v["booking_date"].as_str().expect("booking_date"),
            &lines,
        )
        .expect("preimage");
        assert_eq!(preimage, text(&v["preimage"]), "{name}");
        assert_eq!(
            sha.hex(&preimage),
            v["sha256"].as_str().expect("sha"),
            "{name}"
        );
    }
    assert_eq!(each("decision_fingerprints").len(), 6);
    let distinct: std::collections::BTreeSet<String> = each("decision_fingerprints")
        .iter()
        .map(|v| v["sha256"].as_str().expect("sha").to_string())
        .collect();
    assert_eq!(
        distinct.len(),
        6,
        "every decision vector is another booking"
    );

    for v in each("masterdata_identity") {
        let name = &v["name"];
        let files: Vec<MasterdataFile> = v["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|f| MasterdataFile {
                name: f["name"].as_str().expect("name").to_string(),
                bytes: text(&f["text"]),
            })
            .collect();
        let identity = masterdata_identity(&sha.0, &files).expect("identity");
        assert_eq!(
            identity.sha256,
            v["sha256"].as_str().expect("sha"),
            "{name}"
        );
        assert_eq!(
            identity.file_count as u64,
            v["file_count"].as_u64().expect("n"),
            "{name}"
        );
        assert_eq!(sha.hex(&text(&v["listing"])), identity.sha256, "{name}");
    }
    assert_eq!(each("masterdata_identity").len(), 3);
}

// M2-DECIDE-02. `version` states the engine in one line of canonical JSON —
// name, version, the commit the build stated (or `null`: the engine never
// guesses one), the document format and the two fingerprint formulas — and it
// is the identity the decision document and stdout carry. Anything after
// `version` is refused.
#[test]
fn d02_version_states_the_engine_in_one_canonical_line() {
    let sb = Sandbox::new("d02-version");
    let out = run(["version"], &sb.dir);
    assert!(out.status.success() && out.stderr.is_empty());
    let stated: Value = serde_json::from_slice(&out.stdout).expect("json");
    let mut expected = canonical_bytes(&stated);
    expected.push(b'\n');
    assert_eq!(out.stdout, expected, "one canonical line");
    let commit = match option_env!("SIEVERK_BUILD_COMMIT") {
        Some(commit) => {
            assert!(is_commit_id(commit));
            Value::from(commit)
        }
        None => Value::Null,
    };
    assert_eq!(
        stated,
        json!({
            "format": "sieverk-version/1",
            "name": "SIEverk",
            "version": env!("CARGO_PKG_VERSION"),
            "commit": commit,
            "decisions_format": "sieverk-decisions/1",
            "fingerprints": { "source": SOURCE_FINGERPRINT, "decision": DECISION_FINGERPRINT },
            // CONDITIONAL-RULES-01: the schemas this build reads, so that a
            // consumer sending 1.3 can refuse a build that does not.
            "snapshot_schemas": ["1.0", "1.1", "1.2", "1.3", "1.4", "1.5"],
        })
    );
    assert_eq!(
        fs::read_dir(&sb.dir).expect("dir").count(),
        0,
        "nothing written"
    );

    let d = decide(&sb, "run", &mini(|_| {})).ok();
    let doc = d.doc();
    assert_eq!(doc["format"], stated["decisions_format"]);
    assert_eq!(doc["body"]["engine"]["commit"], stated["commit"]);
    assert_eq!(doc["body"]["engine"]["version"], stated["version"]);
    assert_eq!(doc["body"]["fingerprints"], stated["fingerprints"]);
    assert_eq!(
        d.kv("engine_commit"),
        stated["commit"].as_str().unwrap_or("unstated")
    );

    for extra in [vec!["version", "--json"], vec!["version", "x", "y"]] {
        let out = run(extra, &sb.dir);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim_end(),
            "usage: sieverk version"
        );
    }

    // The shape of a commit id: exactly 40 lowercase hex digits.
    assert!(is_commit_id("0123456789abcdef0123456789abcdef01234567"));
    for bad in [
        "",
        "0123456789abcdef0123456789abcdef0123456",
        "0123456789abcdef0123456789abcdef012345678",
        "0123456789ABCDEF0123456789abcdef01234567",
        "0123456789abcdef0123456789abcdef0123456g",
        "0123456789abcdef0123456789abcdef0123456 ",
    ] {
        assert!(!is_commit_id(bad), "{bad:?}");
    }
}

/// Every file under `dir` with its bytes.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(d) = pending.pop() {
        for entry in fs::read_dir(&d).expect("dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path.strip_prefix(dir).expect("inside").to_string_lossy();
                out.insert(name.replace('\\', "/"), fs::read(&path).expect("read"));
            }
        }
    }
    out
}

// M2-DECIDE-02. A refused run leaves no work data behind and destroys nothing:
// after each refusal the directory holds exactly the files it held before, with
// the same bytes — the snapshot, a copy of the masterdata, an existing decision
// document, an existing workspace and a side file somebody else put there. The
// workspace a refused run created itself is gone, with its side file. After a
// success the workspace is left, as after `export-sie`.
#[test]
fn d02_a_refused_run_removes_its_own_work_files_and_nothing_else() {
    let sb = Sandbox::new("d02-work-files");
    let root = sb.masterdata_copy("md");
    let placeholder = b"placeholder - somebody else's file\n";
    let side_file = |d: &Decide| {
        let mut name = d.workspace.clone().into_os_string();
        name.push(".wal");
        PathBuf::from(name)
    };
    let refusal = |tag: &str, snapshot: &[u8], prepare: &dyn Fn(&mut Decide), code: &str| {
        let snap = sb.path(&format!("dc-{tag}.input.json"));
        fs::write(&snap, snapshot).expect("snapshot");
        let mut d = planned(&sb, tag);
        prepare(&mut d);
        let before = tree(&sb.dir);
        let out = run(decide_args(&snap, &root, &d), &sb.dir);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && out.stdout.is_empty(), "{tag}");
        assert!(
            stderr.starts_with(&format!("decide refused [{code}]: ")),
            "{tag}: {stderr}"
        );
        assert_eq!(tree(&sb.dir), before, "{tag}: the directory is as it was");
        stderr
    };

    // Refused after the workspace was created: a broken row, a snapshot
    // without an accounting identity, a decision document that exists.
    let mut broken_sum = r2();
    broken_sum["total_amount"] = "15000.01".into();
    let broken = mini(|v| v["receipts"] = json!([r1(), broken_sum]));
    refusal("row", &broken, &|_| {}, "SNAPSHOT_REJECTED");
    let old = fs::read(repo("fixtures/snapshots/testgarden-2026-1.1.json")).expect("fixture");
    refusal("context", &old, &|_| {}, "EXPORT_CONTEXT_REFUSED");
    let existing_document = |d: &mut Decide| fs::write(&d.decisions, placeholder).expect("file");
    refusal(
        "document",
        &mini(|_| {}),
        &existing_document,
        "OUTPUT_REFUSED",
    );

    // Refused before anything was created: a workspace that exists, a side
    // file that exists, and paths that would collide.
    let existing_workspace = |d: &mut Decide| fs::write(&d.workspace, placeholder).expect("file");
    refusal(
        "workspace",
        &mini(|_| {}),
        &existing_workspace,
        "WORKSPACE_REFUSED",
    );
    let existing_side_file = |d: &mut Decide| fs::write(side_file(d), placeholder).expect("file");
    let stderr = refusal(
        "side",
        &mini(|_| {}),
        &existing_side_file,
        "WORKSPACE_REFUSED",
    );
    assert!(
        stderr.contains("a side file of the workspace already exists"),
        "{stderr}"
    );
    let same_path = |d: &mut Decide| d.decisions = d.workspace.clone();
    let stderr = refusal("same", &mini(|_| {}), &same_path, "WORKSPACE_REFUSED");
    assert!(stderr.contains("need different paths"), "{stderr}");
    let document_as_side_file = |d: &mut Decide| d.decisions = side_file(d);
    refusal(
        "as-side",
        &mini(|_| {}),
        &document_as_side_file,
        "WORKSPACE_REFUSED",
    );

    // A success: the document and the workspace, and the inputs as they were.
    let masterdata_before = tree(&root);
    let d = decide_with(&sb, "ok", &mini(|_| {}), &root).ok();
    assert!(
        d.workspace.exists(),
        "the workspace is left after a success"
    );
    assert_eq!(
        tree(&root),
        masterdata_before,
        "the masterdata is as it was"
    );
    assert_eq!(
        fs::read(sb.path("dc-ok.input.json")).expect("snapshot"),
        mini(|_| {}),
        "the snapshot is as it was"
    );
}

// ---------------------------------------------------------------------------
// ZERO-VAT-01 and AMOUNT-RULES-01 — through `decide` and `export-sie`
// ---------------------------------------------------------------------------

/// A copy of the synthetic root where `bransle.default` is posted under a
/// rate-0 rule. The rule, its classification and the choice of case are TEST
/// ONLY — not an accounting decision and not in any tracked masterdata.
fn zero_vat_root(sb: &Sandbox, name: &str) -> PathBuf {
    let root = sb.masterdata_copy(name);
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let mut zero = rules
            .iter()
            .find(|r| r["id"] == "ing25")
            .expect("ing25")
            .clone();
        zero["id"] = "ing0".into();
        zero["rates"] = json!(["0"]);
        zero["classification"] = "test_undantagen".into();
        zero["deductibility"] = "ingen".into();
        rules.push(zero);
    });
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        case_mut(v, "bransle.default")["vat_rule"] = "ing0".into();
    });
    root
}

fn case_mut<'a>(ruleset: &'a mut Value, case_id: &str) -> &'a mut Value {
    ruleset["cases"]
        .as_array_mut()
        .expect("cases")
        .iter_mut()
        .find(|c| c["case_id"] == case_id)
        .unwrap_or_else(|| panic!("case {case_id}"))
}

fn finding_codes(row: &Value) -> Vec<String> {
    row["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .map(|f| f["code"].as_str().expect("code").to_string())
        .collect()
}

// A receipt without VAT under a classified rate-0 rule gets two lines: the
// expense and the counter account, equal to the öre. No VAT line exists.
// The same receipt reaches the SI file as a balanced two-row voucher.
#[test]
fn zero_vat_a_receipt_without_vat_is_posted_without_a_vat_line() {
    let sb = Sandbox::new("zero-vat");
    let root = zero_vat_root(&sb, "md-zero");
    let exempt = receipt(101, "Bränsle", "2026-03-14", "1000.00", "0.00", "1000.00");
    let raw = mini(|v| v["receipts"] = json!([exempt, r2()]));

    let doc = decide_with(&sb, "posted", &raw, &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["stop"].is_null(), "{r}");
    let found = lines(r);
    assert_eq!(found.len(), 2, "{r}");
    assert_eq!(found[0]["role"], "expense");
    assert_eq!(found[0]["debit"], "1000.00");
    assert_eq!(found[0]["amount_source"], "net_amount");
    assert_eq!(found[1]["role"], "counter");
    assert_eq!(found[1]["credit"], "1000.00");
    assert!(found.iter().all(|l| l["role"] != "input_vat"));
    assert_eq!(r["decision"]["debit_total"], r["decision"]["credit_total"]);
    assert_eq!(signed_lines(r).iter().map(|l| l.1).sum::<i64>(), 0);
    // The receipt under the 25 % rule is untouched by the new branch.
    assert_eq!(lines(row(&doc, "receipt:102")).len(), 3);

    let e = export_with(&sb, "posted", &raw, &root);
    assert!(e.success, "{}", e.stderr);
    let vouchers = vouchers_by_number(&e.si.expect("SI file"));
    let two_rows: Vec<_> = vouchers.values().filter(|v| v.2.len() == 2).collect();
    assert_eq!(two_rows.len(), 1, "{vouchers:?}");
    let amounts: Vec<i64> = two_rows[0].2.iter().map(|l| l.1).collect();
    assert_eq!(amounts, vec![100_000, -100_000]);
    for v in vouchers.values() {
        assert_eq!(v.2.iter().map(|l| l.1).sum::<i64>(), 0, "{v:?}");
    }
}

// A row that states VAT contradicts a rule that carries none: it stops with
// VAT_MISMATCH and is never posted as if the VAT were not there.
#[test]
fn zero_vat_a_receipt_that_states_vat_is_never_posted_under_a_rate_0_rule() {
    let sb = Sandbox::new("zero-vat-mismatch");
    let root = zero_vat_root(&sb, "md-zero");
    let doc = decide_with(&sb, "vat", &mini(|_| {}), &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["decision"].is_null(), "{r}");
    assert_eq!(r["stop"]["code"], "BLOCKING_FINDINGS");
    assert!(
        finding_codes(r).contains(&"VAT_MISMATCH".to_string()),
        "{r}"
    );
}

// A rate-0 rule in the wrong direction stays the explicit not-implemented
// stop, and one that needs manual review stays UNRESOLVED_VAT.
#[test]
fn zero_vat_the_other_gates_of_a_vat_rule_still_hold() {
    let sb = Sandbox::new("zero-vat-gates");
    let exempt = receipt(101, "Bränsle", "2026-03-14", "1000.00", "0.00", "1000.00");
    let raw = mini(|v| v["receipts"] = json!([exempt, r2()]));

    let root = zero_vat_root(&sb, "md-direction");
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let zero = rules.iter_mut().find(|r| r["id"] == "ing0").expect("ing0");
        zero["direction"] = "utgående".into();
        zero["vat_account"] = "2610".into();
    });
    let doc = decide_with(&sb, "direction", &raw, &root).ok().doc();
    assert_eq!(
        row(&doc, "receipt:101")["stop"]["code"],
        "VAT_BRANCH_NOT_IMPLEMENTED"
    );

    let root = zero_vat_root(&sb, "md-review");
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let zero = rules.iter_mut().find(|r| r["id"] == "ing0").expect("ing0");
        zero["manual_review"] = true.into();
    });
    let doc = decide_with(&sb, "review", &raw, &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["decision"].is_null(), "{r}");
    assert!(
        finding_codes(r).contains(&"UNRESOLVED_VAT".to_string()),
        "{r}"
    );
}

// Öre rounding on a receipt without VAT: three lines, balanced to the öre on
// either sign. Account 4470 as rounding account is TEST ONLY.
#[test]
fn zero_vat_rounding_balances_to_the_ore_without_a_vat_line() {
    let sb = Sandbox::new("zero-vat-rounding");
    let root = zero_vat_root(&sb, "md-zero-rounding");
    edit_json(&masterdata_file(&root, "counter-accounts-"), |v| {
        v["rounding_account"] = "4470".into();
    });
    for (tag, rounding, total, side) in [
        ("pos", "0.49", "1000.49", "debit"),
        ("neg", "-0.01", "999.99", "credit"),
    ] {
        let mut exempt = receipt(101, "Bränsle", "2026-03-14", "1000.00", "0.00", total);
        exempt["rounding_amount"] = rounding.into();
        let raw = mini(|v| v["receipts"] = json!([exempt, r2()]));
        let doc = decide_with(&sb, tag, &raw, &root).ok().doc();
        let r = row(&doc, "receipt:101");
        let found = lines(r);
        assert_eq!(found.len(), 3, "{tag}: {r}");
        assert_eq!(found[1]["credit"], total, "{tag}: the counter line");
        assert_eq!(found[2]["role"], "rounding", "{tag}");
        assert_eq!(found[2][side], rounding.trim_start_matches('-'), "{tag}");
        assert_eq!(
            signed_lines(r).iter().map(|l| l.1).sum::<i64>(),
            0,
            "{tag}: balanced"
        );
        let e = export_with(&sb, tag, &raw, &root);
        assert!(e.success, "{tag}: {}", e.stderr);
        for v in vouchers_by_number(&e.si.expect("SI file")).values() {
            assert_eq!(v.2.iter().map(|l| l.1).sum::<i64>(), 0, "{tag}: {v:?}");
        }
    }
}

fn amount_root(sb: &Sandbox, name: &str, requires: Value) -> PathBuf {
    let root = sb.masterdata_copy(name);
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        case_mut(v, "bransle.default")["requires"] = requires;
    });
    root
}

// The bound itself: `below` excludes it, `at_least` includes it, one öre on
// either side decides. Receipt 101 has a net amount of exactly 800.00. The
// bounds are TEST ONLY — no amount limit is an accounting decision here.
#[test]
fn amount_rules_the_bound_is_exact_to_the_ore() {
    let sb = Sandbox::new("amount-bound");
    for (tag, requires, posted) in [
        (
            "below-at",
            json!([{"fact": "net_amount", "below": "800.00"}]),
            false,
        ),
        (
            "below-over",
            json!([{"fact": "net_amount", "below": "800.01"}]),
            true,
        ),
        (
            "least-at",
            json!([{"fact": "net_amount", "at_least": "800.00"}]),
            true,
        ),
        (
            "least-over",
            json!([{"fact": "net_amount", "at_least": "800.01"}]),
            false,
        ),
        (
            "range-in",
            json!([{"fact": "net_amount", "at_least": "800.00", "below": "800.01"}]),
            true,
        ),
        (
            "range-out",
            json!([{"fact": "net_amount", "at_least": "799.99", "below": "800.00"}]),
            false,
        ),
        // The amount paid is another amount than the net one: 1000.00 here.
        (
            "total-at",
            json!([{"fact": "total_amount", "below": "1000.00"}]),
            false,
        ),
        (
            "total-over",
            json!([{"fact": "total_amount", "below": "1000.01"}]),
            true,
        ),
    ] {
        let root = amount_root(&sb, &format!("md-{tag}"), requires);
        let doc = decide_with(&sb, tag, &mini(|_| {}), &root).ok().doc();
        let r = row(&doc, "receipt:101");
        if posted {
            assert!(r["stop"].is_null(), "{tag}: {r}");
            assert_eq!(lines(r).len(), 3, "{tag}");
        } else {
            assert!(r["decision"].is_null(), "{tag}: {r}");
            assert_eq!(r["stop"]["code"], "BLOCKING_FINDINGS", "{tag}");
            // The only blocking reason; the fixture row also lacks an image (a warning).
            assert_eq!(finding_codes(r)[0], "UNMAPPED_CATEGORY", "{tag}");
            assert!(!finding_codes(r).iter().any(|c| c.contains("VAT")), "{tag}");
        }
        // The other receipt's category states no amount requirement.
        assert!(row(&doc, "receipt:102")["stop"].is_null(), "{tag}");
    }
}

// An amount alone never says that a purchase stands by itself. A case for a
// purchase under a bound that also requires the customer's own answer is
// chosen only with both; without the answer the default case decides, and a
// default without an account stops the row with its question.
#[test]
fn amount_rules_a_bound_and_an_answer_select_a_case_only_together() {
    let sb = Sandbox::new("amount-case");
    let root = sb.masterdata_copy("md-two-cases");
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        let mut small = case_mut(v, "bransle.default").clone();
        small["case_id"] = "bransle.test_small".into();
        small["is_default"] = false.into();
        small["account"] = "5410".into();
        small["requires"] = json!([
            {"fact": "net_amount", "below": "1000.00"},
            {"fact": "test_stands_alone", "equals": "yes"}
        ]);
        let default = case_mut(v, "bransle.default");
        default["automation"] = "Manual".into();
        default["account"] = Value::Null;
        default["vat_rule"] = Value::Null;
        default["question"] = "TEST: hör köpet ihop med ett större?".into();
        v["cases"].as_array_mut().expect("cases").push(small);
    });
    let with_answer = |answer: Option<&str>, net: &str, vat: &str, total: &str| {
        let mut r = receipt(101, "Bränsle", "2026-03-14", net, vat, total);
        if let Some(a) = answer {
            r["confirmed_facts"] = json!({"test_stands_alone": a});
        }
        mini(|v| {
            v["schema_version"] = "1.3".into();
            v["receipts"] = json!([r, r2()]);
        })
    };

    let raw = with_answer(Some("yes"), "800.00", "200.00", "1000.00");
    let doc = decide_with(&sb, "both", &raw, &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["stop"].is_null(), "{r}");
    assert_eq!(lines(r)[0]["account"], "5410");
    assert_eq!(lines(r)[0]["rule_id"], "bransle.test_small");

    for (tag, raw) in [
        (
            "no-answer",
            with_answer(None, "800.00", "200.00", "1000.00"),
        ),
        (
            "other-answer",
            with_answer(Some("no"), "800.00", "200.00", "1000.00"),
        ),
        (
            "at-bound",
            with_answer(Some("yes"), "1000.00", "250.00", "1250.00"),
        ),
    ] {
        let doc = decide_with(&sb, tag, &raw, &root).ok().doc();
        let r = row(&doc, "receipt:101");
        assert!(r["decision"].is_null(), "{tag}: {r}");
        assert_eq!(r["stop"]["code"], "BLOCKING_FINDINGS", "{tag}");
        // The only blocking reason; the fixture row also lacks an image (a warning).
        assert_eq!(finding_codes(r)[0], "UNMAPPED_CATEGORY", "{tag}");
        assert!(!finding_codes(r).iter().any(|c| c.contains("VAT")), "{tag}");
    }
}

// A bound is read as written or not at all, and an amount is never an answer.
#[test]
fn amount_rules_malformed_requirements_and_answers_are_refused() {
    let sb = Sandbox::new("amount-refused");
    for (tag, requires) in [
        (
            "equals",
            json!([{"fact": "net_amount", "equals": "800.00"}]),
        ),
        (
            "not-amount",
            json!([{"fact": "business_use", "below": "800.00"}]),
        ),
        (
            "mixed",
            json!([{"fact": "net_amount", "equals": "x", "below": "800.00"}]),
        ),
        (
            "no-decimals",
            json!([{"fact": "net_amount", "below": "800"}]),
        ),
        (
            "one-decimal",
            json!([{"fact": "net_amount", "below": "800.0"}]),
        ),
        (
            "signed",
            json!([{"fact": "net_amount", "below": "-800.00"}]),
        ),
        ("plus", json!([{"fact": "net_amount", "below": "+800.00"}])),
        (
            "spaces",
            json!([{"fact": "net_amount", "below": " 800.00"}]),
        ),
        (
            "empty-range",
            json!([{"fact": "net_amount", "at_least": "800.00", "below": "800.00"}]),
        ),
    ] {
        let root = amount_root(&sb, &format!("md-{tag}"), requires);
        decide_with(&sb, tag, &mini(|_| {}), &root).refused("MASTERDATA_INVALID");
    }
    let mut named = r1();
    named["confirmed_facts"] = json!({"net_amount": "1.00"});
    let raw = mini(|v| {
        v["schema_version"] = "1.3".into();
        v["receipts"] = json!([named, r2()]);
    });
    decide(&sb, "named-amount", &raw).refused("SNAPSHOT_REJECTED");
}

fn forms_root(sb: &Sandbox, name: &str, rule: &str, forms: Value) -> PathBuf {
    let root = sb.masterdata_copy(name);
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let found = rules.iter_mut().find(|r| r["id"] == rule).expect("rule");
        found["amount_forms"] = forms;
    });
    root
}

// VAT-FORMS-01. A receipt often states VAT as a fifth of the price paid, and
// that amount can differ by one öre from a quarter of the net amount. The
// rule may name that formula; then exactly its result is accepted, and the
// row's own amounts are posted. One öre off both formulas is still refused.
// Which formulas a real rule names is an accounting decision — TEST ONLY.
#[test]
fn vat_forms_a_fifth_of_the_price_is_accepted_only_when_the_rule_names_it() {
    let sb = Sandbox::new("vat-forms-gross");
    // 10.02 paid: a fifth is 2.00 (2.004); a quarter of the net 8.02 is 2.01 (2.005).
    let fifth = || receipt(101, "Bränsle", "2026-03-14", "8.02", "2.00", "10.02");
    let off = || receipt(101, "Bränsle", "2026-03-14", "8.03", "1.99", "10.02");
    let plain = sb.masterdata_copy("md-plain");
    let named = forms_root(&sb, "md-gross", "ing25", json!(["gross_ore"]));

    let raw = mini(|v| v["receipts"] = json!([fifth(), r2()]));
    let r = decide_with(&sb, "plain", &raw, &plain).ok().doc();
    let r = row(&r, "receipt:101");
    assert!(r["decision"].is_null(), "{r}");
    assert!(
        finding_codes(r).contains(&"VAT_MISMATCH".to_string()),
        "{r}"
    );

    let doc = decide_with(&sb, "named", &raw, &named).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["stop"].is_null(), "{r}");
    let mut amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
    amounts.sort();
    assert_eq!(
        amounts,
        [-1002, 200, 802],
        "the row's own amounts, to the öre"
    );
    // The ordinary formula still holds beside the named one.
    assert!(row(&doc, "receipt:102")["stop"].is_null());

    let raw = mini(|v| v["receipts"] = json!([off(), r2()]));
    let doc = decide_with(&sb, "off", &raw, &named).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["decision"].is_null(), "{r}");
    assert!(
        finding_codes(r).contains(&"VAT_MISMATCH".to_string()),
        "{r}"
    );
}

// The same formula on an income: 1001.01 received, a fifth is 200.20
// (200.202); a quarter of the net 800.81 is 200.20 too, so that row needs no
// form. 1002.02 received: a fifth is 200.40 (200.404), a quarter of the net
// 801.62 is 200.41 (200.405). VAT stated in whole kronor is no formula at
// all: only the amount to pay may be rounded, never the VAT.
#[test]
fn vat_forms_an_income_follows_the_same_formula_and_whole_krona_vat_is_refused() {
    let sb = Sandbox::new("vat-forms-income");
    let plain = sb.masterdata_copy("md-plain");
    let named = forms_root(&sb, "md-gross-out", "utg25", json!(["gross_ore"]));
    let entry = |ex: &str, vat: &str, inc: &str| {
        income(201, "2026-04-20", Some("2026-05-05"), ex, vat, inc)
    };
    for (tag, ex, vat, inc, root, posted) in [
        ("plain", "801.62", "200.40", "1002.02", &plain, false),
        ("fifth", "801.62", "200.40", "1002.02", &named, true),
        ("quarter", "801.61", "200.40", "1002.01", &named, true),
        ("one-ore-off", "801.63", "200.39", "1002.02", &named, false),
        (
            "whole-krona-down",
            "1001.00",
            "250.00",
            "1251.00",
            &named,
            false,
        ),
        (
            "whole-krona-up",
            "1002.00",
            "251.00",
            "1253.00",
            &named,
            false,
        ),
    ] {
        let raw = mini(|v| v["income_entries"] = json!([entry(ex, vat, inc)]));
        let doc = decide_with(&sb, tag, &raw, root).ok().doc();
        let r = row(&doc, "income:201");
        if posted {
            assert!(r["stop"].is_null(), "{tag}: {r}");
            assert_eq!(
                signed_lines(r).iter().map(|l| l.1).sum::<i64>(),
                0,
                "{tag}: balanced"
            );
        } else {
            assert!(r["decision"].is_null(), "{tag}: {r}");
            assert!(
                finding_codes(r).contains(&"VAT_MISMATCH".to_string()),
                "{tag}: {r}"
            );
        }
    }
}

// The öre rounding of the amount paid stays outside the formula. A purchase
// of 12.47 is paid as 12.00 with a rounding of -0.47. A fifth of 12.47 is
// 2.49 and is accepted; a fifth of the 12.00 actually paid, 2.40, is not.
#[test]
fn vat_forms_the_ore_rounding_is_kept_apart_from_the_formula() {
    let sb = Sandbox::new("vat-forms-rounding");
    let named = forms_root(&sb, "md-gross-r", "ing25", json!(["gross_ore"]));
    edit_json(&masterdata_file(&named, "counter-accounts-"), |v| {
        v["rounding_account"] = "4470".into();
    });
    for (tag, net, vat, posted) in [
        ("before", "9.98", "2.49", true),
        ("after", "10.07", "2.40", false),
    ] {
        let mut paid = receipt(101, "Bränsle", "2026-03-14", net, vat, "12.00");
        paid["rounding_amount"] = "-0.47".into();
        let raw = mini(|v| v["receipts"] = json!([paid, r2()]));
        let doc = decide_with(&sb, tag, &raw, &named).ok().doc();
        let r = row(&doc, "receipt:101");
        if posted {
            assert!(r["stop"].is_null(), "{tag}: {r}");
            let mut amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
            amounts.sort();
            assert_eq!(amounts, [-1200, -47, 249, 998], "{tag}: to the öre");
        } else {
            assert!(r["decision"].is_null(), "{tag}: {r}");
            assert!(
                finding_codes(r).contains(&"VAT_MISMATCH".to_string()),
                "{tag}: {r}"
            );
        }
    }
}

// A form is a name the engine knows. An unknown name, a repeated name and a
// form on a rule without a positive rate are refused as masterdata errors.
#[test]
fn vat_forms_unknown_or_meaningless_forms_are_refused() {
    let sb = Sandbox::new("vat-forms-refused");
    for (tag, forms) in [
        ("unknown", json!(["within_one_krona"])),
        ("krona", json!(["net_krona"])),
        ("twice", json!(["gross_ore", "gross_ore"])),
    ] {
        let root = forms_root(&sb, &format!("md-{tag}"), "ing25", forms);
        decide_with(&sb, tag, &mini(|_| {}), &root).refused("MASTERDATA_INVALID");
    }
    let root = zero_vat_root(&sb, "md-zero-form");
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let zero = rules.iter_mut().find(|r| r["id"] == "ing0").expect("ing0");
        zero["amount_forms"] = json!(["gross_ore"]);
    });
    decide_with(&sb, "zero", &mini(|_| {}), &root).refused("MASTERDATA_INVALID");
}

// CASH-DATE-01. A paid invoice states, from snapshot 1.4, the day it was
// paid. Under the cash method it is booked on that day; the receipt's own
// date is kept as it is and the two are never mixed. `paid` is the payment
// date put on receipt 101 (dated 2026-03-14); the fiscal year is 2026.
fn paid_snapshot(method: &str, paid: Option<&str>, edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    mini(|v| {
        v["schema_version"] = "1.4".into();
        set_method(v, method);
        let mut invoice = r1();
        if let Some(day) = paid {
            invoice["payment_date"] = day.into();
        }
        edit(&mut invoice);
        v["receipts"] = json!([invoice, r2()]);
    })
}

#[test]
fn cash_date_a_paid_invoice_is_booked_on_the_day_it_was_paid() {
    let sb = Sandbox::new("cash-date");
    for (tag, method, paid, day, rule) in [
        // Paid on the invoice day itself.
        (
            "same-day",
            "cash",
            Some("2026-03-14"),
            "2026-03-14",
            "SIE-DATE-01.payment_date",
        ),
        // Paid later the same year: the payment day, not the invoice day.
        (
            "later",
            "cash",
            Some("2026-11-30"),
            "2026-11-30",
            "SIE-DATE-01.payment_date",
        ),
        // Paid before the invoice day (a prepayment): still the payment day.
        (
            "earlier",
            "cash",
            Some("2026-02-01"),
            "2026-02-01",
            "SIE-DATE-01.payment_date",
        ),
        // No payment date stated: the receipt's own date, as before.
        (
            "missing",
            "cash",
            None,
            "2026-03-14",
            "SIE-DATE-01.row_date",
        ),
        // The invoicing method books on the invoice day whatever was paid when.
        (
            "invoicing",
            "invoice",
            Some("2026-11-30"),
            "2026-03-14",
            "SIE-DATE-01.row_date",
        ),
    ] {
        let raw = paid_snapshot(method, paid, |_| {});
        let doc = decide(&sb, tag, &raw).ok().doc();
        let r = row(&doc, "receipt:101");
        assert!(r["stop"].is_null(), "{tag}: {r}");
        assert_eq!(r["decision"]["booking_date"], day, "{tag}");
        assert_eq!(r["decision"]["booking_date_rule"], rule, "{tag}");
        // One voucher, one VAT line, the same amounts whatever the day.
        let mut amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
        amounts.sort();
        assert_eq!(amounts, [-100000, 20000, 80000], "{tag}");
        // The other receipt states no payment date and keeps its own day.
        assert_eq!(
            row(&doc, "receipt:102")["decision"]["booking_date_rule"],
            "SIE-DATE-01.row_date",
            "{tag}"
        );
        // The file carries exactly one voucher on that day for these amounts.
        let e = export_with(&sb, tag, &raw, &repo(SYNTHETIC_ROOT));
        assert!(e.success, "{tag}: {}", e.stderr);
        let on_day: Vec<_> = vouchers_by_number(&e.si.expect("SI file"))
            .into_values()
            .filter(|v| v.2.iter().any(|l| l.1 == -100000))
            .collect();
        assert_eq!(on_day.len(), 1, "{tag}: booked once");
        assert_eq!(on_day[0].0, day.replace('-', ""), "{tag}: voucher date");
    }
}

// An invoice of this year paid after the year's end is not this year's
// voucher under the cash method. It is stopped with the payment day stated
// and never booked on the invoice day instead; the file is refused as a
// whole, so its VAT can be booked in neither year twice. What the year-end
// itself requires is a separate, unimplemented contract.
#[test]
fn cash_date_an_invoice_paid_after_the_year_end_is_never_booked_in_the_invoice_year() {
    let sb = Sandbox::new("cash-date-next-year");
    let raw = paid_snapshot("cash", Some("2027-01-10"), |_| {});
    let doc = decide(&sb, "next", &raw).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["decision"].is_null(), "{r}");
    assert_eq!(r["stop"]["code"], "BOOKING_DATE_OUTSIDE_FISCAL_PERIOD");
    assert_eq!(r["stop"]["booking_date"], "2027-01-10");
    assert_eq!(r["stop"]["booking_date_rule"], "SIE-DATE-01.payment_date");
    let e = export_with(&sb, "next", &raw, &repo(SYNTHETIC_ROOT));
    assert!(!e.success && e.si.is_none(), "no file: {}", e.stderr);
}

// An unpaid invoice has no payment day and no counter account: it stops as
// before. One that states a payment day all the same contradicts itself and
// is refused. A snapshot older than 1.4 cannot state the field at all, and a
// payment date that is no date is refused.
#[test]
fn cash_date_unpaid_and_malformed_rows_are_refused() {
    let sb = Sandbox::new("cash-date-refused");
    let unpaid = paid_snapshot("cash", None, |r| {
        r["payment_method"] = "supplier_credit".into();
    });
    let doc = decide(&sb, "unpaid", &unpaid).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["decision"].is_null(), "{r}");
    assert!(
        finding_codes(r).contains(&"UNRESOLVED_COUNTER_ACCOUNT".to_string()),
        "{r}"
    );

    let contradiction = paid_snapshot("cash", Some("2026-04-01"), |r| {
        r["payment_method"] = "supplier_credit".into();
    });
    decide(&sb, "contradiction", &contradiction).refused("SNAPSHOT_REJECTED");

    let old = mini(|v| {
        v["schema_version"] = "1.3".into();
        let mut invoice = r1();
        invoice["payment_date"] = "2026-04-01".into();
        v["receipts"] = json!([invoice, r2()]);
    });
    decide(&sb, "old-schema", &old).refused("SNAPSHOT_REJECTED");

    let no_date = paid_snapshot("cash", Some("2026-02-30"), |_| {});
    let refused = decide(&sb, "no-date", &no_date);
    assert!(!refused.success, "a day that does not exist is refused");
}

// ---------------------------------------------------------------------------
// VAT-PARTS-01. A receipt whose document states more than one VAT rate, or a
// part without VAT, carries its parts from snapshot 1.5. Each part is checked
// against the rule masterdata names for its rate on the rule case. The
// voucher keeps its form: the net on the expense account, the whole VAT on
// one VAT line, the total on the counter account.
// ---------------------------------------------------------------------------

/// A copy of the synthetic root where `bransle.default` (25 %) may also carry
/// a part at 12 % (`ing12`) and a part without VAT (`ing0`). The rate-0 rule,
/// its classification and the choice of case are TEST ONLY — not an
/// accounting decision and not in any tracked masterdata.
fn vat_parts_root(sb: &Sandbox, name: &str) -> PathBuf {
    let root = sb.masterdata_copy(name);
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let mut zero = rules
            .iter()
            .find(|r| r["id"] == "ing25")
            .expect("ing25")
            .clone();
        zero["id"] = "ing0".into();
        zero["rates"] = json!(["0"]);
        zero["classification"] = "test_undantagen".into();
        zero["deductibility"] = "ingen".into();
        rules.push(zero);
    });
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        case_mut(v, "bransle.default")["vat_part_rules"] = json!(["ing12", "ing0"]);
    });
    root
}

/// Receipt 101 (Bränsle) with `parts`, beside the untouched receipt 102.
fn parts_snapshot(schema: &str, net: &str, vat: &str, total: &str, parts: Value) -> Vec<u8> {
    mini(|v| {
        v["schema_version"] = schema.into();
        let mut mixed = receipt(101, "Bränsle", "2026-03-14", net, vat, total);
        mixed["vat_parts"] = parts;
        v["receipts"] = json!([mixed, r2()]);
    })
}

fn stopped_on(row: &Value, code: &str) -> bool {
    row["decision"].is_null()
        && (row["stop"]["code"] == code || finding_codes(row).contains(&code.to_string()))
}

#[test]
fn vat_parts_a_part_without_vat_beside_the_25_percent_part_is_posted_on_three_lines() {
    let sb = Sandbox::new("vat-parts-zero");
    let root = vat_parts_root(&sb, "md-parts");
    let raw = parts_snapshot(
        "1.5",
        "808.60",
        "200.00",
        "1008.60",
        json!([
            {"rate": "25", "base": "800.00", "vat": "200.00"},
            {"rate": "0", "base": "8.60", "vat": "0.00"}
        ]),
    );
    let doc = decide_with(&sb, "posted", &raw, &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["stop"].is_null(), "{r}");
    let amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
    assert_eq!(amounts, vec![80_860, 20_000, -100_860], "{r}");
    let found = lines(r);
    assert_eq!(found[0]["role"], "expense");
    assert_eq!(found[1]["role"], "input_vat");
    assert_eq!(found[2]["role"], "counter");
    // The one-rate receipt beside it is decided exactly as before.
    assert_eq!(lines(row(&doc, "receipt:102")).len(), 3);

    let e = export_with(&sb, "posted", &raw, &root);
    assert!(e.success, "{}", e.stderr);
    let vouchers = vouchers_by_number(&e.si.expect("SI file"));
    assert!(
        vouchers
            .values()
            .any(|v| v.2.iter().map(|l| l.1).collect::<Vec<_>>() == vec![80_860, 20_000, -100_860]),
        "{vouchers:?}"
    );
    for v in vouchers.values() {
        assert_eq!(v.2.iter().map(|l| l.1).sum::<i64>(), 0, "{v:?}");
    }
}

#[test]
fn vat_parts_two_rates_are_each_exact_and_share_the_vat_line() {
    let sb = Sandbox::new("vat-parts-two-rates");
    let root = vat_parts_root(&sb, "md-parts");
    // 800.00 at 25 % and 100.00 at 12 %; the 12 % part computed from its
    // price including VAT (112.00 × 12 / 112) is the same 12.00.
    let raw = parts_snapshot(
        "1.5",
        "900.00",
        "212.00",
        "1112.00",
        json!([
            {"rate": "25", "base": "800.00", "vat": "200.00"},
            {"rate": "12", "base": "100.00", "vat": "12.00"}
        ]),
    );
    let doc = decide_with(&sb, "posted", &raw, &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["stop"].is_null(), "{r}");
    let amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
    assert_eq!(amounts, vec![90_000, 21_200, -111_200], "{r}");
}

#[test]
fn vat_parts_a_receipt_wholly_without_vat_has_no_vat_line() {
    let sb = Sandbox::new("vat-parts-only-zero");
    let root = vat_parts_root(&sb, "md-parts");
    let raw = parts_snapshot(
        "1.5",
        "1000.00",
        "0.00",
        "1000.00",
        json!([{"rate": "0", "base": "1000.00", "vat": "0.00"}]),
    );
    let doc = decide_with(&sb, "posted", &raw, &root).ok().doc();
    let r = row(&doc, "receipt:101");
    assert!(r["stop"].is_null(), "{r}");
    let amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
    assert_eq!(amounts, vec![100_000, -100_000], "{r}");
    assert!(lines(r).iter().all(|l| l["role"] != "input_vat"));
}

#[test]
fn vat_parts_are_refused_unless_masterdata_names_a_rule_for_the_rate() {
    let sb = Sandbox::new("vat-parts-not-named");
    let parts = json!([
        {"rate": "25", "base": "800.00", "vat": "200.00"},
        {"rate": "0", "base": "8.60", "vat": "0.00"}
    ]);
    let raw = parts_snapshot("1.5", "808.60", "200.00", "1008.60", parts);
    // The tracked synthetic masterdata names no part rule on any case.
    let doc = decide(&sb, "plain", &raw).ok().doc();
    assert!(stopped_on(row(&doc, "receipt:101"), "UNRESOLVED_VAT"));
    // A case that names 12 % only does not thereby allow a part without VAT.
    let root = vat_parts_root(&sb, "md-only-12");
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        case_mut(v, "bransle.default")["vat_part_rules"] = json!(["ing12"]);
    });
    let doc = decide_with(&sb, "only-12", &raw, &root).ok().doc();
    assert!(stopped_on(row(&doc, "receipt:101"), "UNRESOLVED_VAT"));
    // Two rules for one rate: the engine does not choose between them.
    let root = vat_parts_root(&sb, "md-two-zero");
    edit_json(&masterdata_file(&root, "vat-rules-"), |v| {
        let rules = v["rules"].as_array_mut().expect("rules");
        let mut other = rules
            .iter()
            .find(|r| r["id"] == "ing0")
            .expect("ing0")
            .clone();
        other["id"] = "ing0b".into();
        rules.push(other);
    });
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        case_mut(v, "bransle.default")["vat_part_rules"] = json!(["ing12", "ing0", "ing0b"]);
    });
    let doc = decide_with(&sb, "two-zero", &raw, &root).ok().doc();
    assert!(stopped_on(row(&doc, "receipt:101"), "UNRESOLVED_VAT"));
}

#[test]
fn vat_parts_a_part_one_ore_off_its_rate_is_never_posted() {
    let sb = Sandbox::new("vat-parts-off");
    let root = vat_parts_root(&sb, "md-parts");
    for (tag, net, vat, total, parts) in [
        (
            "main-off",
            "808.60",
            "200.01",
            "1008.61",
            json!([
                {"rate": "25", "base": "800.00", "vat": "200.01"},
                {"rate": "0", "base": "8.60", "vat": "0.00"}
            ]),
        ),
        (
            "part-off",
            "900.00",
            "212.01",
            "1112.01",
            json!([
                {"rate": "25", "base": "800.00", "vat": "200.00"},
                {"rate": "12", "base": "100.00", "vat": "12.01"}
            ]),
        ),
        // A part at a positive rate that states no VAT.
        (
            "part-none",
            "900.00",
            "200.00",
            "1100.00",
            json!([
                {"rate": "25", "base": "800.00", "vat": "200.00"},
                {"rate": "12", "base": "100.00", "vat": "0.00"}
            ]),
        ),
    ] {
        let raw = parts_snapshot("1.5", net, vat, total, parts);
        let doc = decide_with(&sb, tag, &raw, &root).ok().doc();
        assert!(
            stopped_on(row(&doc, "receipt:101"), "VAT_MISMATCH"),
            "{tag}"
        );
    }
    // Naming part rules relaxes nothing for a receipt that states no parts:
    // 808.60 net with 200.00 VAT is still not 25 %.
    let plain = mini(|v| {
        v["schema_version"] = "1.5".into();
        let odd = receipt(101, "Bränsle", "2026-03-14", "808.60", "200.00", "1008.60");
        v["receipts"] = json!([odd, r2()]);
    });
    let doc = decide_with(&sb, "no-parts", &plain, &root).ok().doc();
    assert!(stopped_on(row(&doc, "receipt:101"), "VAT_MISMATCH"));
}

#[test]
fn vat_parts_that_are_not_the_receipts_own_amounts_refuse_the_snapshot() {
    let sb = Sandbox::new("vat-parts-form");
    let good = json!({"rate": "25", "base": "800.00", "vat": "200.00"});
    for (tag, schema, parts) in [
        // The parts must sum to the net and the VAT, to the öre.
        (
            "net",
            "1.5",
            json!([good, {"rate": "0", "base": "8.59", "vat": "0.00"}]),
        ),
        (
            "vat",
            "1.5",
            json!([{"rate": "25", "base": "808.60", "vat": "199.99"}]),
        ),
        ("empty", "1.5", json!([])),
        (
            "rate",
            "1.5",
            json!([good, {"rate": "8", "base": "8.60", "vat": "0.00"}]),
        ),
        (
            "twice",
            "1.5",
            json!([{"rate": "0", "base": "800.00", "vat": "0.00"}, {"rate": "0", "base": "8.60", "vat": "0.00"}]),
        ),
        (
            "zero-with-vat",
            "1.5",
            json!([{"rate": "25", "base": "800.00", "vat": "199.00"}, {"rate": "0", "base": "8.60", "vat": "1.00"}]),
        ),
        (
            "nothing",
            "1.5",
            json!([good, {"rate": "0", "base": "0.00", "vat": "0.00"}]),
        ),
        (
            "unknown-field",
            "1.5",
            json!([good, {"rate": "0", "base": "8.60", "vat": "0.00", "note": "x"}]),
        ),
        // An earlier schema cannot state parts at all.
        (
            "schema",
            "1.4",
            json!([good, {"rate": "0", "base": "8.60", "vat": "0.00"}]),
        ),
    ] {
        let raw = parts_snapshot(schema, "808.60", "200.00", "1008.60", parts);
        decide(&sb, tag, &raw).refused("SNAPSHOT_REJECTED");
    }
    // Null is the same as before: one rate.
    let raw = parts_snapshot("1.5", "800.00", "200.00", "1000.00", Value::Null);
    let doc = decide(&sb, "null", &raw).ok().doc();
    assert!(row(&doc, "receipt:101")["stop"].is_null());
}

#[test]
fn vat_parts_masterdata_that_names_an_unknown_or_repeated_part_rule_is_refused() {
    let sb = Sandbox::new("vat-parts-md");
    for (tag, named) in [
        ("unknown", json!(["ing99"])),
        ("twice", json!(["ing12", "ing12"])),
        ("own-rule", json!(["ing25"])),
    ] {
        let root = sb.masterdata_copy(tag);
        edit_json(&masterdata_file(&root, "ruleset-"), |v| {
            case_mut(v, "bransle.default")["vat_part_rules"] = named;
        });
        decide_with(&sb, tag, &mini(|_| {}), &root).refused("MASTERDATA_INVALID");
    }
}

// A classified rate-0 rule is the case's own rate of zero. A receipt without
// VAT is the same statement with and without an explicit part, and is posted
// the same way: two lines, no VAT line. A part that carries VAT contradicts
// the rule exactly as a row stating VAT does, whatever masterdata names.
#[test]
fn vat_parts_a_zero_rate_case_treats_a_stated_part_without_vat_as_the_receipt_without_parts() {
    let sb = Sandbox::new("vat-parts-zero-main");
    let root = zero_vat_root(&sb, "md-zero-main");
    let exempt = |parts: Value| {
        mini(|v| {
            v["schema_version"] = "1.5".into();
            let mut r = receipt(101, "Bränsle", "2026-03-14", "1000.00", "0.00", "1000.00");
            r["vat_parts"] = parts;
            v["receipts"] = json!([r, r2()]);
        })
    };
    let without = decide_with(&sb, "without", &exempt(Value::Null), &root)
        .ok()
        .doc();
    let with = decide_with(
        &sb,
        "with",
        &exempt(json!([{"rate": "0", "base": "1000.00", "vat": "0.00"}])),
        &root,
    )
    .ok()
    .doc();
    for doc in [&without, &with] {
        let r = row(doc, "receipt:101");
        assert!(r["stop"].is_null(), "{r}");
        let amounts: Vec<i64> = signed_lines(r).iter().map(|l| l.1).collect();
        assert_eq!(amounts, vec![100_000, -100_000], "{r}");
        assert!(lines(r).iter().all(|l| l["role"] != "input_vat"));
    }
    let accounts = |doc: &Value| -> Vec<String> {
        signed_lines(row(doc, "receipt:101"))
            .into_iter()
            .map(|l| l.0)
            .collect()
    };
    assert_eq!(accounts(&without), accounts(&with));

    // A part with VAT under the rate-0 rule is never posted, also when
    // masterdata names a rule for its rate on the case.
    edit_json(&masterdata_file(&root, "ruleset-"), |v| {
        case_mut(v, "bransle.default")["vat_part_rules"] = json!(["ing25", "ing12"]);
    });
    let mixed = mini(|v| {
        v["schema_version"] = "1.5".into();
        let mut r = receipt(101, "Bränsle", "2026-03-14", "808.60", "200.00", "1008.60");
        r["vat_parts"] = json!([
            {"rate": "25", "base": "800.00", "vat": "200.00"},
            {"rate": "0", "base": "8.60", "vat": "0.00"}
        ]);
        v["receipts"] = json!([r, r2()]);
    });
    let doc = decide_with(&sb, "mixed", &mixed, &root).ok().doc();
    assert!(stopped_on(row(&doc, "receipt:101"), "VAT_MISMATCH"));
}
