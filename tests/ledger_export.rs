//! LEDGER-SIE-01 — `export-ledger-sie` and `src/ledger_export.rs`: a booked
//! ledger, written as a complete SIE 4 file (`#IB`, `#UB`, `#RES`, `#VER`).
//!
//! Every name, account and amount here is invented; the chart is the tracked
//! synthetic masterdata. Nothing here is an accounting rule: the tests prove a
//! serialisation.
//!
//! What is proven:
//!
//! * L1 — the file is the document: exact bytes for a known ledger; the
//!   vouchers keep their series, numbers, days, texts and line order; the
//!   engine's own reader and validator accept the file; the same input gives
//!   the same bytes; stdout and the manifest state the digests of the files.
//! * L2 — all or nothing: every refusal code is reached, and a refused run
//!   writes no file and leaves no work file.
//! * L3 — exact amounts: a float, a string or an overflow is a refusal; the
//!   largest amounts are written digit for digit.
//! * L4 — text: Swedish letters are written as CP437; a character the file
//!   cannot carry is a refusal, never a replacement.
//! * L5 — nothing personal on stdout or stderr.
//! * L6 — the masterdata is read for names and kinds only: a chart that says
//!   another kind moves the balance to the other item and changes no amount.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chrono::NaiveDate;
use serde_json::{json, Value};
use sieverk::accounts::parse_accounts;
use sieverk::decode_sie_bytes;
use sieverk::ledger_export::{
    parse_ledger, write_ledger_sie4e, LedgerRefused, REFUSAL_CODES, SELF_CHECK_CODE,
};
use sieverk::metadata::parse_metadata;
use sieverk::ruleset::load_masterdata;
use sieverk::sie_writer::{ExportMetadata, ProgramId};
use sieverk::validator::validate;
use sieverk::vouchers::parse_vouchers;
use sieverk::workspace::Workspace;

const BIN: &str = env!("CARGO_BIN_EXE_sieverk");
const CRATE: &str = env!("CARGO_MANIFEST_DIR");
const SYNTHETIC_ROOT: &str = "fixtures/masterdata/synthetic/generated";
const NAME: &str = "Testgården Åäö";
const IDENTIFIER: &str = "555555-5555";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sieverk-ledger-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("sandbox");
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
    fn names(&self) -> BTreeSet<String> {
        fs::read_dir(&self.dir)
            .expect("read sandbox")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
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

fn line(account: &str, debit: i64, credit: i64) -> Value {
    json!({"account": account, "debit_ore": debit, "credit_ore": credit})
}

fn account(number: &str, opening: i64, debit: i64, credit: i64) -> Value {
    json!({
        "account": number,
        "opening_ore": opening,
        "debit_ore": debit,
        "credit_ore": credit,
        "closing_ore": opening + debit - credit,
    })
}

/// A small year: a bank account and equity that open it, one sale and one
/// cost. 1930 and 2010 are balance accounts of the synthetic chart, 3420 an
/// income account and 4470 a cost account.
fn ledger() -> Value {
    json!({
        "format": "sieverk-ledger/1",
        "business": {"legal_name": NAME, "identifier": IDENTIFIER},
        "fiscal_period": {"start": "2026-01-01", "end": "2026-12-31"},
        "accounts": [
            account("1930", 100_000, 250_000, 12_550),
            account("2010", -100_000, 0, 0),
            account("3420", 0, 0, 250_000),
            account("4470", 0, 12_550, 0),
        ],
        "vouchers": [
            {
                "series": "A", "number": 1, "booking_date": "2026-02-03",
                "text": "Försäljning",
                "lines": [line("1930", 250_000, 0), line("3420", 0, 250_000)],
            },
            {
                "series": "A", "number": 2, "booking_date": "2026-03-04", "text": "",
                "lines": [line("4470", 12_550, 0), line("1930", 0, 12_550)],
            },
        ],
    })
}

const EXPECTED: [&str; 27] = [
    "#FLAGGA 0",
    "#PROGRAM \"SIEverk\" \"0.4.0\"",
    "#FORMAT PC8",
    "#GEN 20261213",
    "#SIETYP 4",
    "#ORGNR 555555-5555",
    "#FNAMN \"Testgården Åäö\"",
    "#RAR 0 20260101 20261231",
    "#KONTO 1930 \"Bank\"",
    "#KONTO 2010 \"Eget kapital\"",
    "#KONTO 3420 \"Leveransvirke\"",
    "#KONTO 4470 \"Omkostnader skogen\"",
    "#IB 0 1930 1000.00",
    "#IB 0 2010 -1000.00",
    "#UB 0 1930 3374.50",
    "#UB 0 2010 -1000.00",
    "#RES 0 3420 -2500.00",
    "#RES 0 4470 125.50",
    "#VER \"A\" \"1\" 20260203 \"Försäljning\"",
    "{",
    "#TRANS 1930 {} 2500.00",
    "#TRANS 3420 {} -2500.00",
    "}",
    "#VER \"A\" \"2\" 20260304",
    "{",
    "#TRANS 4470 {} 125.50",
    "#TRANS 1930 {} -125.50",
];

fn meta() -> ExportMetadata {
    ExportMetadata {
        generated_on: NaiveDate::from_ymd_opt(2026, 12, 13).expect("day"),
        program: ProgramId {
            name: "SIEverk".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
    }
}

/// The library path: parse the bytes of `value`, then write.
fn written(value: &Value) -> Result<Vec<u8>, LedgerRefused> {
    let masterdata = load_masterdata(&repo(SYNTHETIC_ROOT)).expect("synthetic masterdata");
    let document = parse_ledger(&serde_json::to_vec(value).expect("serialise"))?;
    write_ledger_sie4e(&document, &masterdata, &meta()).map(|export| export.bytes)
}

fn code_of(value: &Value) -> &'static str {
    written(value).expect_err("must be refused").code
}

fn text_of(bytes: &[u8]) -> String {
    decode_sie_bytes(bytes.to_vec())
}

struct Run {
    output: Output,
    out: PathBuf,
    manifest: PathBuf,
}

fn run_with(sandbox: &Sandbox, ledger_bytes: &[u8], root: &Path) -> Run {
    let ledger_path = sandbox.path("ledger.json");
    fs::write(&ledger_path, ledger_bytes).expect("write ledger");
    let out = sandbox.path("out.SE");
    let manifest = sandbox.path("manifest.json");
    let output = Command::new(BIN)
        .arg("export-ledger-sie")
        .arg("--ledger")
        .arg(&ledger_path)
        .arg("--root")
        .arg(root)
        .arg("--workspace")
        .arg(sandbox.path("work.duckdb"))
        .arg("--out")
        .arg(&out)
        .arg("--manifest")
        .arg(&manifest)
        .args(["--generated-on", "2026-12-13"])
        .output()
        .expect("run sieverk");
    Run {
        output,
        out,
        manifest,
    }
}

fn run(sandbox: &Sandbox, value: &Value) -> Run {
    run_with(
        sandbox,
        &serde_json::to_vec(value).expect("serialise"),
        &repo(SYNTHETIC_ROOT),
    )
}

fn stdout_map(output: &Output) -> std::collections::BTreeMap<String, String> {
    String::from_utf8(output.stdout.clone())
        .expect("utf-8 stdout")
        .lines()
        .map(|l| {
            let (key, value) = l.split_once('=').expect("key=value");
            (key.to_string(), value.to_string())
        })
        .collect()
}

fn sha256(bytes: &[u8]) -> String {
    let sandbox = Sandbox::new(&format!("hash-{}", bytes.len()));
    let ws = Workspace::create(&sandbox.path("h.duckdb")).expect("workspace");
    let digest = ws.sha256_hex(bytes).expect("sha256");
    ws.close().expect("close");
    digest
}

/// A voucher as it is read back: series, number, day, text, (account, öre) rows.
type Seen = (String, String, String, Option<String>, Vec<(String, i64)>);

// ---------------------------------------------------------------------------
// L1 — the file is the document
// ---------------------------------------------------------------------------

#[test]
fn l1_the_file_is_exactly_the_document_and_reads_back_clean() {
    let bytes = written(&ledger()).expect("written");
    let mut expected = String::new();
    for row in EXPECTED {
        expected.push_str(row);
        expected.push_str("\r\n");
    }
    expected.push_str("}\r\n");
    assert_eq!(text_of(&bytes), expected);
    // CP437, not UTF-8: å is one byte, 0x86.
    assert!(bytes.windows(8).any(|w| w == b"Testg\x86rd"));

    let text = text_of(&bytes);
    let (m, a, v) = (
        parse_metadata(&text),
        parse_accounts(&text),
        parse_vouchers(&text),
    );
    let report = validate(&m, &a, &v);
    assert_eq!((report.error_count(), report.warning_count()), (0, 0));
    assert!(m.warnings.is_empty() && a.warnings.is_empty() && v.warnings.is_empty());
}

#[test]
fn l1_vouchers_keep_series_numbers_days_texts_and_line_order() {
    // Gaps in the numbers, two series, three lines with the credit first:
    // nothing is renumbered, sorted, merged or moved.
    let mut value = ledger();
    value["accounts"] = json!([
        account("1930", 0, 700, 300),
        account("3420", 0, 0, 700),
        account("4470", 0, 300, 0),
    ]);
    value["vouchers"] = json!([
        {"series": "A", "number": 7, "booking_date": "2026-12-31", "text": "sist i året",
         "lines": [line("3420", 0, 700), line("1930", 400, 0), line("1930", 300, 0)]},
        {"series": "KV", "number": 2, "booking_date": "2026-01-01", "text": "först i året",
         "lines": [line("1930", 0, 300), line("4470", 300, 0)]},
    ]);
    let text = text_of(&written(&value).expect("written"));
    let vouchers = parse_vouchers(&text).vouchers;
    let seen: Vec<Seen> = vouchers
        .iter()
        .map(|v| {
            (
                v.series.clone(),
                v.number.clone(),
                v.date.clone(),
                v.text.clone(),
                v.rows
                    .iter()
                    .map(|r| (r.account.clone(), r.amount.0))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (
                "A".to_string(),
                "7".to_string(),
                "20261231".to_string(),
                Some("sist i året".to_string()),
                vec![
                    ("3420".to_string(), -700),
                    ("1930".to_string(), 400),
                    ("1930".to_string(), 300)
                ],
            ),
            (
                "KV".to_string(),
                "2".to_string(),
                "20260101".to_string(),
                Some("först i året".to_string()),
                vec![("1930".to_string(), -300), ("4470".to_string(), 300)],
            ),
        ]
    );
}

#[test]
fn l1_the_command_writes_the_file_the_manifest_and_their_digests() {
    let sandbox = Sandbox::new("cli");
    let value = ledger();
    let ledger_bytes = serde_json::to_vec(&value).expect("serialise");
    let done = run(&sandbox, &value);
    assert!(done.output.status.success(), "{:?}", done.output);
    let file = fs::read(&done.out).expect("file");
    let manifest_bytes = fs::read(&done.manifest).expect("manifest");
    assert_eq!(file, written(&value).expect("written"));

    let stdout = stdout_map(&done.output);
    let keys: Vec<&str> = stdout.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "accounts",
            "balance_accounts",
            "bytes",
            "credit_ore",
            "debit_ore",
            "engine_commit",
            "engine_version",
            "fiscal_period",
            "ledger_sha256",
            "lines",
            "manifest_sha256",
            "masterdata_sha256",
            "result_accounts",
            "se_sha256",
            "vouchers",
        ]
    );
    assert_eq!(stdout["ledger_sha256"], sha256(&ledger_bytes));
    assert_eq!(stdout["se_sha256"], sha256(&file));
    assert_eq!(stdout["manifest_sha256"], sha256(&manifest_bytes));
    assert_eq!(stdout["bytes"], file.len().to_string());
    assert_eq!(stdout["fiscal_period"], "2026-01-01..2026-12-31");
    assert_eq!(
        (
            stdout["vouchers"].as_str(),
            stdout["lines"].as_str(),
            stdout["accounts"].as_str()
        ),
        ("2", "4", "4")
    );
    assert_eq!(
        (
            stdout["balance_accounts"].as_str(),
            stdout["result_accounts"].as_str()
        ),
        ("2", "2")
    );
    assert_eq!(
        (stdout["debit_ore"].as_str(), stdout["credit_ore"].as_str()),
        ("262550", "262550")
    );

    let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest json");
    assert_eq!(manifest["format"], "sieverk-ledger-export/1");
    for key in ["ledger_sha256", "masterdata_sha256", "se_sha256"] {
        assert_eq!(manifest[key], Value::String(stdout[key].clone()), "{key}");
    }
    assert_eq!(manifest["engine"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest["se_bytes"], file.len());
    assert_eq!(manifest["debit_ore"], 262_550);
    // The manifest names no business and no text of the ledger.
    let manifest_text = String::from_utf8(manifest_bytes).expect("utf-8");
    assert!(!manifest_text.contains(IDENTIFIER) && !manifest_text.contains("Testg"));

    // The work file is the run's own and is gone; the same input gives the same bytes.
    assert_eq!(
        sandbox.names(),
        ["ledger.json", "manifest.json", "out.SE"]
            .map(String::from)
            .into()
    );
    let again = Sandbox::new("cli-again");
    let second = run(&again, &value);
    assert_eq!(fs::read(&second.out).expect("file"), file);
    assert_eq!(second.output.stdout, done.output.stdout);
}

// ---------------------------------------------------------------------------
// L2 — all or nothing
// ---------------------------------------------------------------------------

fn changed(change: impl FnOnce(&mut Value)) -> Value {
    let mut value = ledger();
    change(&mut value);
    value
}

#[test]
fn l2_every_refusal_code_is_reached_and_nothing_else_is() {
    let cases: Vec<(&str, Value)> = vec![
        (
            "LEDGER_FORMAT",
            changed(|v| v["format"] = json!("sieverk-ledger/2")),
        ),
        (
            "LEDGER_IDENTITY",
            changed(|v| v["business"]["identifier"] = json!("5555555555")),
        ),
        (
            "LEDGER_IDENTITY",
            changed(|v| v["business"]["legal_name"] = json!("  ")),
        ),
        (
            "LEDGER_PERIOD",
            changed(|v| v["fiscal_period"]["start"] = json!("2026-1-1")),
        ),
        (
            "LEDGER_PERIOD",
            changed(|v| v["fiscal_period"]["end"] = json!("2025-12-31")),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["series"] = json!("")),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["series"] = json!("A B")),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["number"] = json!(0)),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["lines"] = json!([])),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["booking_date"] = json!("20260203")),
        ),
        // A line with both sides, with none, and with a negative side.
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["lines"][0]["credit_ore"] = json!(1)),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["lines"][0]["debit_ore"] = json!(0)),
        ),
        (
            "LEDGER_VOUCHER_MALFORMED",
            changed(|v| v["vouchers"][0]["lines"][0]["debit_ore"] = json!(-250_000)),
        ),
        // The same voucher twice, and numbers that fall.
        (
            "LEDGER_VOUCHER_ORDER",
            changed(|v| v["vouchers"][1]["number"] = json!(1)),
        ),
        (
            "LEDGER_VOUCHER_ORDER",
            changed(|v| v["vouchers"][0]["series"] = json!("B")),
        ),
        (
            "LEDGER_VOUCHER_OUTSIDE_PERIOD",
            changed(|v| v["vouchers"][0]["booking_date"] = json!("2025-12-31")),
        ),
        (
            "LEDGER_VOUCHER_OUTSIDE_PERIOD",
            changed(|v| v["vouchers"][1]["booking_date"] = json!("2027-01-01")),
        ),
        (
            "LEDGER_VOUCHER_NOT_BALANCED",
            changed(|v| v["vouchers"][0]["lines"][0]["debit_ore"] = json!(250_001)),
        ),
        (
            "LEDGER_ACCOUNT_MALFORMED",
            changed(|v| v["accounts"][0]["account"] = json!("193")),
        ),
        (
            "LEDGER_ACCOUNT_MALFORMED",
            changed(|v| v["accounts"][1]["account"] = json!("1930")),
        ),
        (
            "LEDGER_ACCOUNT_NOT_IN_CHART",
            changed(|v| v["accounts"][3]["account"] = json!("9999")),
        ),
        // A line on an account the document does not state.
        (
            "LEDGER_ACCOUNT_MISSING",
            changed(|v| {
                v["accounts"].as_array_mut().expect("accounts").remove(3);
            }),
        ),
        // One öre off in a stated debit, in a stated credit and in a closing balance.
        (
            "LEDGER_ACCOUNT_NOT_RECONCILED",
            changed(|v| v["accounts"][0]["debit_ore"] = json!(250_001)),
        ),
        (
            "LEDGER_ACCOUNT_NOT_RECONCILED",
            changed(|v| v["accounts"][0]["credit_ore"] = json!(12_549)),
        ),
        (
            "LEDGER_ACCOUNT_NOT_RECONCILED",
            changed(|v| v["accounts"][0]["closing_ore"] = json!(337_451)),
        ),
        // A voucher left out: its accounts no longer add up.
        (
            "LEDGER_ACCOUNT_NOT_RECONCILED",
            changed(|v| {
                v["vouchers"].as_array_mut().expect("vouchers").remove(1);
            }),
        ),
        (
            "LEDGER_RESULT_ACCOUNT_OPENED",
            changed(|v| {
                v["accounts"][2] = account("3420", 5, 0, 250_000);
                v["accounts"][1] = account("2010", -100_005, 0, 0);
            }),
        ),
        (
            "LEDGER_OPENING_NOT_ZERO",
            changed(|v| v["accounts"][1] = account("2010", -99_999, 0, 0)),
        ),
        (
            "LEDGER_AMOUNT_RANGE",
            changed(|v| v["accounts"][0]["debit_ore"] = json!(-1)),
        ),
        (
            "LEDGER_TEXT",
            changed(|v| v["vouchers"][0]["text"] = json!("pris 10 €")),
        ),
        (
            "LEDGER_TEXT",
            changed(|v| v["vouchers"][0]["text"] = json!("rad\nbrott")),
        ),
        (
            "LEDGER_TEXT",
            changed(|v| v["business"]["legal_name"] = json!("C:\\gård")),
        ),
    ];
    let mut reached: BTreeSet<&str> = BTreeSet::new();
    for (expected, value) in &cases {
        let refusal = written(value).expect_err(expected);
        assert_eq!(&refusal.code, expected, "{}", refusal.detail);
        // The detail names a position, never a content of the document.
        for secret in [IDENTIFIER, "Testg", "Försäljning", "250000", "250001"] {
            assert!(!refusal.detail.contains(secret), "{}", refusal.detail);
        }
        reached.insert(refusal.code);
    }
    // Not JSON, a key too many, a key missing and a key twice.
    for raw in [
        "not json".to_string(),
        ledger()
            .to_string()
            .replacen("\"format\"", "\"extra\":1,\"format\"", 1),
        ledger().to_string().replacen(",\"text\":\"\"", "", 1),
        ledger().to_string().replacen(
            "\"format\"",
            "\"format\":\"sieverk-ledger/1\",\"format\"",
            1,
        ),
    ] {
        assert_ne!(raw, ledger().to_string());
        let refusal = parse_ledger(raw.as_bytes()).expect_err("unreadable");
        assert_eq!(refusal.code, "LEDGER_UNREADABLE");
        reached.insert(refusal.code);
    }
    assert_eq!(reached, REFUSAL_CODES.into_iter().collect());
    assert!(!REFUSAL_CODES.contains(&SELF_CHECK_CODE));
}

#[test]
fn l2_a_refused_run_writes_nothing_and_leaves_no_work_file() {
    let sandbox = Sandbox::new("refused");
    let value = changed(|v| v["accounts"][0]["closing_ore"] = json!(337_451));
    let done = run(&sandbox, &value);
    assert!(!done.output.status.success());
    assert!(done.output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&done.output.stderr);
    assert!(
        stderr.starts_with("export-ledger-sie refused [LEDGER_ACCOUNT_NOT_RECONCILED]: "),
        "{stderr}"
    );
    assert_eq!(sandbox.names(), ["ledger.json".to_string()].into());

    // An output that is already there is refused and left as it was.
    let taken = Sandbox::new("taken");
    fs::write(taken.path("out.SE"), b"somebody else's").expect("write");
    let done = run(&taken, &ledger());
    assert!(!done.output.status.success());
    assert!(String::from_utf8_lossy(&done.output.stderr).contains("[OUTPUT_REFUSED]"));
    assert_eq!(
        fs::read(taken.path("out.SE")).expect("read"),
        b"somebody else's"
    );
    assert_eq!(
        taken.names(),
        ["ledger.json", "out.SE"].map(String::from).into()
    );

    // An unknown option, and a chart that is not there.
    let unknown = Command::new(BIN)
        .args(["export-ledger-sie", "--company-name", "x"])
        .output()
        .expect("run");
    assert!(!unknown.status.success() && unknown.stdout.is_empty());
    let no_root = Sandbox::new("noroot");
    let done = run_with(
        &no_root,
        &serde_json::to_vec(&ledger()).expect("serialise"),
        &no_root.path("no-such-root"),
    );
    assert!(String::from_utf8_lossy(&done.output.stderr).contains("[MASTERDATA_INVALID]"));
    assert_eq!(no_root.names(), ["ledger.json".to_string()].into());
}

// ---------------------------------------------------------------------------
// L3 — exact amounts
// ---------------------------------------------------------------------------

#[test]
fn l3_an_amount_is_a_json_integer_of_ore_and_nothing_else() {
    let base = ledger().to_string();
    for (from, to) in [
        ("\"debit_ore\":250000", "\"debit_ore\":250000.0"),
        ("\"debit_ore\":250000", "\"debit_ore\":2.5e5"),
        ("\"debit_ore\":250000", "\"debit_ore\":\"250000\""),
        ("\"debit_ore\":250000", "\"debit_ore\":null"),
        ("\"debit_ore\":250000", "\"debit_ore\":9223372036854775808"),
        ("\"number\":1", "\"number\":1.5"),
    ] {
        assert!(base.contains(from), "{from}");
        let refusal = parse_ledger(base.replacen(from, to, 1).as_bytes()).expect_err(to);
        assert_eq!(refusal.code, "LEDGER_UNREADABLE", "{to}");
    }
}

#[test]
fn l3_the_largest_amounts_are_written_digit_for_digit_and_an_overflow_is_refused() {
    let big: i64 = 900_000_000_000_000_007; // 9 000 000 000 000 000,07 kr
    let value = changed(|v| {
        v["accounts"] = json!([account("1930", 0, big, 0), account("3420", 0, 0, big)]);
        v["vouchers"] = json!([{
            "series": "A", "number": 1, "booking_date": "2026-06-30", "text": "",
            "lines": [line("1930", big, 0), line("3420", 0, big)],
        }]);
    });
    let text = text_of(&written(&value).expect("written"));
    assert!(text.contains("#UB 0 1930 9000000000000000.07\r\n"));
    assert!(text.contains("#RES 0 3420 -9000000000000000.07\r\n"));
    assert!(text.contains("#TRANS 3420 {} -9000000000000000.07\r\n"));

    // Two lines that together are more than an i64 holds: refused, never wrapped.
    let big: i64 = 5_000_000_000_000_000_000;
    let value = changed(|v| {
        v["accounts"] = json!([
            {"account": "1930", "opening_ore": 0, "debit_ore": big, "credit_ore": 0, "closing_ore": big},
            {"account": "3420", "opening_ore": 0, "debit_ore": 0, "credit_ore": big, "closing_ore": -big},
        ]);
        v["vouchers"] = json!([
            {"series": "A", "number": 1, "booking_date": "2026-06-30", "text": "",
             "lines": [line("1930", big, 0), line("3420", 0, big)]},
            {"series": "A", "number": 2, "booking_date": "2026-06-30", "text": "",
             "lines": [line("1930", big, 0), line("3420", 0, big)]},
        ]);
    });
    assert_eq!(code_of(&value), "LEDGER_AMOUNT_RANGE");
}

// ---------------------------------------------------------------------------
// L4 — text
// ---------------------------------------------------------------------------

#[test]
fn l4_swedish_letters_and_quotes_are_written_and_read_back_as_they_were() {
    let said = "Åke \"Älgen\" Öberg & söner é ü";
    let value = changed(|v| {
        v["business"]["legal_name"] = json!(said);
        v["vouchers"][0]["text"] = json!(said);
    });
    let text = text_of(&written(&value).expect("written"));
    assert!(text.contains("#FNAMN \"Åke \\\"Älgen\\\" Öberg & söner é ü\"\r\n"));
    assert_eq!(
        parse_vouchers(&text).vouchers[0].text.as_deref(),
        Some(said)
    );
}

// ---------------------------------------------------------------------------
// L5 — nothing personal on stdout or stderr
// ---------------------------------------------------------------------------

#[test]
fn l5_neither_stream_names_the_business_or_a_text_of_the_ledger() {
    let ok = Sandbox::new("quiet-ok");
    let refused = Sandbox::new("quiet-no");
    let outputs = [
        run(&ok, &ledger()).output,
        run(
            &refused,
            &changed(|v| v["vouchers"][0]["text"] = json!("hemligt € belopp")),
        )
        .output,
        run(
            &refused,
            &changed(|v| v["business"]["identifier"] = json!("19121212-1212")),
        )
        .output,
    ];
    for output in &outputs {
        let both = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for secret in [IDENTIFIER, "Testg", "Försäljning", "hemligt", "19121212"] {
            assert!(!both.contains(secret), "{secret} in {both}");
        }
    }
}

// ---------------------------------------------------------------------------
// L6 — the chart gives names and kinds, and no amount
// ---------------------------------------------------------------------------

#[test]
fn l6_the_kind_of_the_chart_says_which_item_carries_the_balance() {
    // 2010 is equity (a balance account) and 2440 a debt; both open and close.
    let value = changed(|v| {
        v["accounts"] = json!([
            account("1930", 100_000, 0, 0),
            account("2010", -60_000, 0, 0),
            account("2440", -40_000, 0, 0),
        ]);
        v["vouchers"] = json!([]);
    });
    let text = text_of(&written(&value).expect("written"));
    let balances = parse_accounts(&text).balances;
    assert_eq!(balances.len(), 6);
    assert!(!text.contains("#RES") && !text.contains("#VER"));
    assert!(text.contains("#IB 0 2440 -400.00\r\n") && text.contains("#UB 0 2440 -400.00\r\n"));

    // The chart cannot call an income account an asset: a kind that contradicts
    // the account's number is refused when the masterdata is loaded, so nothing
    // is written from such a chart.
    let sandbox = Sandbox::new("kind");
    let root = sandbox.path("md");
    fs::create_dir_all(&root).expect("md dir");
    for entry in fs::read_dir(repo(SYNTHETIC_ROOT)).expect("synthetic root") {
        let entry = entry.expect("entry");
        let bytes = fs::read(entry.path()).expect("read md");
        let name = entry.file_name().to_string_lossy().into_owned();
        let bytes = if name.starts_with("chart-") {
            let mut chart: Value = serde_json::from_slice(&bytes).expect("chart json");
            let accounts = chart["accounts"].as_array_mut().expect("accounts");
            let income = accounts
                .iter_mut()
                .find(|a| a["number"] == "3420")
                .expect("3420");
            income["kind"] = json!("tillgång");
            serde_json::to_vec(&chart).expect("serialise chart")
        } else {
            bytes
        };
        fs::write(root.join(name), bytes).expect("write md");
    }
    let done = run_with(
        &sandbox,
        &serde_json::to_vec(&ledger()).expect("serialise"),
        &root,
    );
    assert!(!done.output.status.success());
    assert!(String::from_utf8_lossy(&done.output.stderr).contains("[MASTERDATA_INVALID]"));
    assert!(!done.out.exists() && !done.manifest.exists());
}
