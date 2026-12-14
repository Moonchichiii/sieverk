//! LEDGER-SIE-01 — a booked ledger, written as a complete SIE 4 export
//! (`#SIETYP 4` with `#IB`, `#UB`, `#RES` and `#VER`: what the SIE
//! specification calls type 4E).
//!
//! This is serialisation and nothing else. The caller's ledger is the truth
//! about what was booked: every voucher keeps its series, its number, its day,
//! its text and its lines, in the caller's order. Nothing is decided, looked
//! up in a rule, recalculated, renumbered, merged, split or rounded here, and
//! no rule of the masterdata is read. The chart is read for two things only:
//! the name of an account (`#KONTO`) and its kind, which says whether its
//! balance is written as `#IB`/`#UB` (tillgång, skuld, eget_kapital) or as
//! `#RES` (intäkt, kostnad).
//!
//! All or nothing: a document that does not hold together is refused with a
//! code and no byte is produced. What must hold:
//!
//! * every voucher has lines, every line is a debit or a credit of more than
//!   zero öre, and the voucher's debits are its credits;
//! * every voucher lies inside the fiscal period, and (series, number) rises
//!   strictly through the document, so no voucher is there twice;
//! * every account of a line is an account of the document, every account of
//!   the document is in the chart with a name, and for every account the
//!   stated debit and credit are exactly the sums of its lines and the stated
//!   closing balance is exactly opening + debit - credit;
//! * an account whose balance is a result (`#RES`) opened the period with
//!   nothing, and the opening balances together are zero.
//!
//! Amounts are whole öre in `i64`, with checked arithmetic. There is no float
//! and no rounding anywhere in this module.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::Deserialize;

use crate::accounts::{parse_accounts, BalanceKind};
use crate::chart::is_account_number;
use crate::metadata::parse_metadata;
use crate::ruleset::Masterdata;
use crate::sie_writer::{
    encode_line, is_wire_identifier_shape, quoted, sie_amount, sie_date, ExportMetadata,
};
use crate::validator::validate;
use crate::vouchers::parse_vouchers;

/// The format of the caller's document.
pub const LEDGER_FORMAT: &str = "sieverk-ledger/1";
/// The format of the evidence written beside the file.
pub const LEDGER_MANIFEST_FORMAT: &str = "sieverk-ledger-export/1";

/// A voucher series is short: the SIE file carries it as one quoted word.
pub const MAX_SERIES_CHARS: usize = 16;
/// Kinds of the chart whose balance stands at a day (`#IB`, `#UB`).
const BALANCE_KINDS: [&str; 3] = ["tillgång", "skuld", "eget_kapital"];
/// Kinds of the chart whose balance is the period's movement (`#RES`).
const RESULT_KINDS: [&str; 2] = ["intäkt", "kostnad"];

// ---------------------------------------------------------------------------
// The document
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerDocument {
    pub format: String,
    pub business: LedgerBusiness,
    pub fiscal_period: LedgerPeriod,
    pub accounts: Vec<LedgerAccount>,
    pub vouchers: Vec<LedgerVoucher>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerBusiness {
    pub legal_name: String,
    /// `NNNNNN-NNNN`, as it is written after `#ORGNR`.
    pub identifier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerPeriod {
    pub start: String,
    pub end: String,
}

/// One account as the books state it. Balances are debit minus credit.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerAccount {
    pub account: String,
    pub opening_ore: i64,
    pub debit_ore: i64,
    pub credit_ore: i64,
    pub closing_ore: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerVoucher {
    pub series: String,
    pub number: i64,
    pub booking_date: String,
    pub text: String,
    pub lines: Vec<LedgerLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerLine {
    pub account: String,
    pub debit_ore: i64,
    pub credit_ore: i64,
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// A refusal of the whole export. `code` is stable; `detail` names a position
/// in the document (an index), never a name, an identifier or a text of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRefused {
    pub code: &'static str,
    pub detail: String,
}

impl LedgerRefused {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        LedgerRefused {
            code,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for LedgerRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}]: {}", self.code, self.detail)
    }
}

/// Every refusal code of this module, for the tests that hold the list.
pub const REFUSAL_CODES: [&str; 16] = [
    "LEDGER_UNREADABLE",
    "LEDGER_FORMAT",
    "LEDGER_IDENTITY",
    "LEDGER_PERIOD",
    "LEDGER_VOUCHER_MALFORMED",
    "LEDGER_VOUCHER_ORDER",
    "LEDGER_VOUCHER_OUTSIDE_PERIOD",
    "LEDGER_VOUCHER_NOT_BALANCED",
    "LEDGER_ACCOUNT_MALFORMED",
    "LEDGER_ACCOUNT_NOT_IN_CHART",
    "LEDGER_ACCOUNT_MISSING",
    "LEDGER_ACCOUNT_NOT_RECONCILED",
    "LEDGER_RESULT_ACCOUNT_OPENED",
    "LEDGER_OPENING_NOT_ZERO",
    "LEDGER_AMOUNT_RANGE",
    "LEDGER_TEXT",
];

/// The self-check's own code: the bytes this module made did not read back as
/// the document. It is a fault of the engine, never of the caller.
pub const SELF_CHECK_CODE: &str = "LEDGER_SELF_CHECK";

// ---------------------------------------------------------------------------
// The result
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerExport {
    pub bytes: Vec<u8>,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub vouchers: usize,
    pub lines: usize,
    pub accounts: usize,
    pub balance_accounts: usize,
    pub result_accounts: usize,
    /// The sum of every debit and of every credit; they are the same number.
    pub debit_ore: i64,
    pub credit_ore: i64,
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// Parse the caller's bytes. An unknown key, a missing key, a key given twice
/// or an amount that is not a JSON integer is a refusal; the reader's own
/// message is not passed on, since it can quote the document.
pub fn parse_ledger(raw: &[u8]) -> Result<LedgerDocument, LedgerRefused> {
    let document: LedgerDocument = serde_json::from_slice(raw).map_err(|e| {
        LedgerRefused::new(
            "LEDGER_UNREADABLE",
            format!(
                "not a ledger document (line {}, column {})",
                e.line(),
                e.column()
            ),
        )
    })?;
    if document.format != LEDGER_FORMAT {
        return Err(LedgerRefused::new(
            "LEDGER_FORMAT",
            "the document states another format",
        ));
    }
    Ok(document)
}

/// `YYYY-MM-DD`, exactly ten characters; nothing looser.
fn day(text: &str) -> Option<NaiveDate> {
    let parsed = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    (parsed.format("%Y-%m-%d").to_string() == text).then_some(parsed)
}

fn range(what: impl Into<String>) -> LedgerRefused {
    LedgerRefused::new("LEDGER_AMOUNT_RANGE", what)
}

fn text_refused(what: &str) -> LedgerRefused {
    LedgerRefused::new(
        "LEDGER_TEXT",
        format!("{what} cannot be written in the file"),
    )
}

// ---------------------------------------------------------------------------
// The writer
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Moved {
    debit: i64,
    credit: i64,
}

/// Serialise `document` as SIE 4E, or refuse it whole.
pub fn write_ledger_sie4e(
    document: &LedgerDocument,
    masterdata: &Masterdata,
    meta: &ExportMetadata,
) -> Result<LedgerExport, LedgerRefused> {
    if document.format != LEDGER_FORMAT {
        return Err(LedgerRefused::new(
            "LEDGER_FORMAT",
            "the document states another format",
        ));
    }
    // 1. Identity and period.
    if !is_wire_identifier_shape(&document.business.identifier) {
        return Err(LedgerRefused::new(
            "LEDGER_IDENTITY",
            "the identifier is not NNNNNN-NNNN",
        ));
    }
    if document.business.legal_name.trim().is_empty() {
        return Err(LedgerRefused::new("LEDGER_IDENTITY", "the name is empty"));
    }
    let (Some(start), Some(end)) = (
        day(&document.fiscal_period.start),
        day(&document.fiscal_period.end),
    ) else {
        return Err(LedgerRefused::new(
            "LEDGER_PERIOD",
            "the fiscal period is not two days as YYYY-MM-DD",
        ));
    };
    if start > end {
        return Err(LedgerRefused::new(
            "LEDGER_PERIOD",
            "the fiscal period ends before it starts",
        ));
    }
    if meta.program.name.trim().is_empty() || meta.program.version.trim().is_empty() {
        return Err(LedgerRefused::new(
            SELF_CHECK_CODE,
            "the program identity is empty",
        ));
    }

    // 2. The accounts of the document: four digits, rising, in the chart.
    let mut names: Vec<String> = Vec::with_capacity(document.accounts.len());
    let mut is_result: Vec<bool> = Vec::with_capacity(document.accounts.len());
    let mut position: BTreeMap<&str, usize> = BTreeMap::new();
    let mut opening_sum: i64 = 0;
    for (index, row) in document.accounts.iter().enumerate() {
        let here = format!("account row {}", index + 1);
        if !is_account_number(&row.account) {
            return Err(LedgerRefused::new(
                "LEDGER_ACCOUNT_MALFORMED",
                format!("{here}: not four digits"),
            ));
        }
        if index > 0 && document.accounts[index - 1].account >= row.account {
            return Err(LedgerRefused::new(
                "LEDGER_ACCOUNT_MALFORMED",
                format!("{here}: the accounts do not rise, or one is there twice"),
            ));
        }
        if row.debit_ore < 0 || row.credit_ore < 0 {
            return Err(range(format!("{here}: a negative debit or credit")));
        }
        let Some(account) = masterdata.chart.account(&row.account) else {
            return Err(LedgerRefused::new(
                "LEDGER_ACCOUNT_NOT_IN_CHART",
                format!("{here}: the chart has no such account"),
            ));
        };
        if account.name.trim().is_empty() {
            return Err(LedgerRefused::new(
                "LEDGER_ACCOUNT_NOT_IN_CHART",
                format!("{here}: the chart gives the account no name"),
            ));
        }
        let result = RESULT_KINDS.contains(&account.kind.as_str());
        if !result && !BALANCE_KINDS.contains(&account.kind.as_str()) {
            return Err(LedgerRefused::new(
                "LEDGER_ACCOUNT_NOT_IN_CHART",
                format!("{here}: the chart gives the account an unknown kind"),
            ));
        }
        if result && row.opening_ore != 0 {
            return Err(LedgerRefused::new(
                "LEDGER_RESULT_ACCOUNT_OPENED",
                format!("{here}: a result account opened the period with a balance"),
            ));
        }
        opening_sum = opening_sum
            .checked_add(row.opening_ore)
            .ok_or_else(|| range(format!("{here}: the opening balances overflow")))?;
        names.push(quoted("#KONTO", &account.name).map_err(|_| text_refused("an account name"))?);
        is_result.push(result);
        position.insert(row.account.as_str(), index);
    }
    if opening_sum != 0 {
        return Err(LedgerRefused::new(
            "LEDGER_OPENING_NOT_ZERO",
            "the opening balances are not zero together",
        ));
    }

    // 3. The vouchers, in the caller's order, and what they move per account.
    let mut moved: Vec<Moved> = document.accounts.iter().map(|_| Moved::default()).collect();
    let mut voucher_text: Vec<String> = Vec::new();
    let mut total_debit: i64 = 0;
    let mut total_credit: i64 = 0;
    let mut line_count: usize = 0;
    for (index, voucher) in document.vouchers.iter().enumerate() {
        let here = format!("voucher {}", index + 1);
        let series_chars = voucher.series.chars().count();
        if series_chars == 0
            || series_chars > MAX_SERIES_CHARS
            || voucher.series.chars().any(char::is_whitespace)
            || voucher.number < 1
            || voucher.lines.is_empty()
        {
            return Err(LedgerRefused::new(
                "LEDGER_VOUCHER_MALFORMED",
                format!("{here}: series, number or lines"),
            ));
        }
        if index > 0 {
            let before = &document.vouchers[index - 1];
            if (before.series.as_str(), before.number) >= (voucher.series.as_str(), voucher.number)
            {
                return Err(LedgerRefused::new(
                    "LEDGER_VOUCHER_ORDER",
                    format!("{here}: series and number do not rise, or a voucher is there twice"),
                ));
            }
        }
        let Some(booked) = day(&voucher.booking_date) else {
            return Err(LedgerRefused::new(
                "LEDGER_VOUCHER_MALFORMED",
                format!("{here}: the booking day is not YYYY-MM-DD"),
            ));
        };
        if booked < start || booked > end {
            return Err(LedgerRefused::new(
                "LEDGER_VOUCHER_OUTSIDE_PERIOD",
                format!("{here}: booked outside the fiscal period"),
            ));
        }
        let mut ver = format!(
            "#VER {} \"{}\" {}",
            quoted("#VER", &voucher.series).map_err(|_| text_refused("a voucher series"))?,
            voucher.number,
            sie_date(booked)
        );
        if !voucher.text.is_empty() {
            ver.push(' ');
            ver.push_str(
                &quoted("#VER", &voucher.text).map_err(|_| text_refused("a voucher text"))?,
            );
        }
        voucher_text.push(ver);
        voucher_text.push("{".to_string());
        let mut sum: i64 = 0;
        for (line_index, line) in voucher.lines.iter().enumerate() {
            let at = format!("{here}, line {}", line_index + 1);
            let one_side = (line.debit_ore > 0 && line.credit_ore == 0)
                || (line.credit_ore > 0 && line.debit_ore == 0);
            if !one_side {
                return Err(LedgerRefused::new(
                    "LEDGER_VOUCHER_MALFORMED",
                    format!("{at}: not a debit or a credit of more than zero öre"),
                ));
            }
            let Some(&slot) = position.get(line.account.as_str()) else {
                return Err(LedgerRefused::new(
                    "LEDGER_ACCOUNT_MISSING",
                    format!("{at}: its account is not an account of the document"),
                ));
            };
            let overflow = || range(format!("{at}: the sums overflow"));
            moved[slot].debit = moved[slot]
                .debit
                .checked_add(line.debit_ore)
                .ok_or_else(overflow)?;
            moved[slot].credit = moved[slot]
                .credit
                .checked_add(line.credit_ore)
                .ok_or_else(overflow)?;
            total_debit = total_debit
                .checked_add(line.debit_ore)
                .ok_or_else(overflow)?;
            total_credit = total_credit
                .checked_add(line.credit_ore)
                .ok_or_else(overflow)?;
            // One side is zero, so the difference is the line's own amount.
            let signed = line.debit_ore - line.credit_ore;
            sum = sum.checked_add(signed).ok_or_else(overflow)?;
            voucher_text.push(format!(
                "#TRANS {} {{}} {}",
                line.account,
                sie_amount(signed)
            ));
            line_count += 1;
        }
        if sum != 0 {
            return Err(LedgerRefused::new(
                "LEDGER_VOUCHER_NOT_BALANCED",
                format!("{here}: debit and credit differ"),
            ));
        }
        voucher_text.push("}".to_string());
    }

    // 4. Every account: its stated movements are its lines, and its closing
    //    balance is what follows from them.
    for (index, row) in document.accounts.iter().enumerate() {
        let here = format!("account row {}", index + 1);
        let follows = row
            .opening_ore
            .checked_add(row.debit_ore)
            .and_then(|sum| sum.checked_sub(row.credit_ore))
            .ok_or_else(|| range(format!("{here}: the balance overflows")))?;
        if moved[index].debit != row.debit_ore
            || moved[index].credit != row.credit_ore
            || follows != row.closing_ore
        {
            return Err(LedgerRefused::new(
                "LEDGER_ACCOUNT_NOT_RECONCILED",
                format!("{here}: the stated sums are not the sums of its lines"),
            ));
        }
    }

    // 5. The text of the file, then its bytes.
    let mut text: Vec<String> = vec![
        "#FLAGGA 0".to_string(),
        format!(
            "#PROGRAM {} {}",
            quoted("#PROGRAM", &meta.program.name).map_err(|_| text_refused("the program"))?,
            quoted("#PROGRAM", &meta.program.version).map_err(|_| text_refused("the program"))?
        ),
        "#FORMAT PC8".to_string(),
        format!("#GEN {}", sie_date(meta.generated_on)),
        "#SIETYP 4".to_string(),
        format!("#ORGNR {}", document.business.identifier),
        format!(
            "#FNAMN {}",
            quoted("#FNAMN", &document.business.legal_name)
                .map_err(|_| text_refused("the name"))?
        ),
        format!("#RAR 0 {} {}", sie_date(start), sie_date(end)),
    ];
    for (row, name) in document.accounts.iter().zip(&names) {
        text.push(format!("#KONTO {} {name}", row.account));
    }
    for (row, result) in document.accounts.iter().zip(&is_result) {
        if !result {
            text.push(format!(
                "#IB 0 {} {}",
                row.account,
                sie_amount(row.opening_ore)
            ));
        }
    }
    for (row, result) in document.accounts.iter().zip(&is_result) {
        if !result {
            text.push(format!(
                "#UB 0 {} {}",
                row.account,
                sie_amount(row.closing_ore)
            ));
        }
    }
    for (row, result) in document.accounts.iter().zip(&is_result) {
        if *result {
            text.push(format!(
                "#RES 0 {} {}",
                row.account,
                sie_amount(row.closing_ore)
            ));
        }
    }
    text.extend(voucher_text);
    let mut bytes = Vec::new();
    for line in &text {
        bytes.extend_from_slice(
            &encode_line("ledger", line).map_err(|_| text_refused("a text of the document"))?,
        );
        bytes.extend_from_slice(b"\r\n");
    }

    let result_accounts = is_result.iter().filter(|result| **result).count();
    let export = LedgerExport {
        bytes,
        period_start: start,
        period_end: end,
        vouchers: document.vouchers.len(),
        lines: line_count,
        accounts: document.accounts.len(),
        balance_accounts: document.accounts.len() - result_accounts,
        result_accounts,
        debit_ore: total_debit,
        credit_ore: total_credit,
    };
    read_back(&export, document, &is_result)?;
    Ok(export)
}

/// The engine reads its own bytes with its own reader and validator, and
/// compares what it reads with the document, to the öre. A difference is a
/// fault of this module: no file is given out.
fn read_back(
    export: &LedgerExport,
    document: &LedgerDocument,
    is_result: &[bool],
) -> Result<(), LedgerRefused> {
    let fault = |what: &str| LedgerRefused::new(SELF_CHECK_CODE, what.to_string());
    let text = crate::decode_sie_bytes(export.bytes.clone());
    let meta = parse_metadata(&text);
    let accounts = parse_accounts(&text);
    let vouchers = parse_vouchers(&text);
    if !meta.warnings.is_empty() || !accounts.warnings.is_empty() || !vouchers.warnings.is_empty() {
        return Err(fault("the reader remarks on the file"));
    }
    if validate(&meta, &accounts, &vouchers).error_count() != 0 {
        return Err(fault("the validator finds an error in the file"));
    }
    if accounts.accounts.len() != document.accounts.len()
        || vouchers.vouchers.len() != document.vouchers.len()
    {
        return Err(fault(
            "the file holds another number of accounts or vouchers",
        ));
    }
    let mut expected: Vec<(BalanceKind, &str, i64)> = Vec::new();
    for (row, result) in document.accounts.iter().zip(is_result) {
        if *result {
            expected.push((BalanceKind::Result, row.account.as_str(), row.closing_ore));
        } else {
            expected.push((BalanceKind::Opening, row.account.as_str(), row.opening_ore));
            expected.push((BalanceKind::Closing, row.account.as_str(), row.closing_ore));
        }
    }
    let mut read: Vec<(BalanceKind, &str, i64)> = accounts
        .balances
        .iter()
        .map(|b| (b.kind, b.account.as_str(), b.amount.0))
        .collect();
    let rank = |kind: BalanceKind| match kind {
        BalanceKind::Opening => 0_u8,
        BalanceKind::Closing => 1,
        BalanceKind::Result => 2,
    };
    let order = |a: &(BalanceKind, &str, i64), b: &(BalanceKind, &str, i64)| {
        (rank(a.0), a.1).cmp(&(rank(b.0), b.1))
    };
    expected.sort_by(order);
    read.sort_by(order);
    if expected != read || accounts.balances.iter().any(|b| b.year_index != 0) {
        return Err(fault(
            "the balances of the file are not the balances of the document",
        ));
    }
    for (written, source) in vouchers.vouchers.iter().zip(&document.vouchers) {
        let same_head = written.series == source.series
            && written.number == source.number.to_string()
            && written.date == source.booking_date.replace('-', "");
        let same_lines = written.rows.len() == source.lines.len()
            && written.rows.iter().zip(&source.lines).all(|(row, line)| {
                row.account == line.account && row.amount.0 == line.debit_ore - line.credit_ore
            });
        if !same_head || !same_lines {
            return Err(fault(
                "a voucher of the file is not the voucher of the document",
            ));
        }
    }
    Ok(())
}
