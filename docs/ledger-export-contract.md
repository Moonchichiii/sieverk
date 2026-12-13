# The `export-ledger-sie` command and the ledger document (`sieverk-ledger/1`)

*LEDGER-SIE-01, 2026-12-13. This document owns the command line, the input document and the
output of `export-ledger-sie`. The code is `src/ledger_export.rs`; the tests are
`tests/ledger_export.rs`.*

**Status.** `export-ledger-sie` exists beside `export-sie` and `decide`, whose behaviour and
bytes are unchanged. **SkogsKvitto does not use it:** it builds the engine commit named in its
own pin, and that commit has no such command. A new pin is a separate decision of the owner.
The tracked masterdata is synthetic, so nothing here has been run on a real chart.

## 1. What it is

```
sieverk export-ledger-sie --ledger <ledger.json> --root <generated-dir> --workspace <new.duckdb> --out <file.SE> --manifest <file.json> --generated-on YYYY-MM-DD
```

Each option exactly once, nothing else. The command writes a ledger that is **already booked**
as a complete SIE 4 file: `#SIETYP 4` with opening balances (`#IB`), closing balances (`#UB`),
results (`#RES`) and every voucher (`#VER`, `#TRANS`). The SIE specification calls this file
type 4E. `export-sie` is unchanged and still writes type 4I (vouchers only, for import into
another program's books) from the engine's own decisions.

**It is serialisation and nothing else.** No snapshot is read, no rule is looked up and the
engine is not run. Every voucher keeps its series, its number, its day, its text and its lines
in the caller's order; nothing is renumbered, sorted, merged, split, recalculated or rounded.
A voucher that was booked by `decide`, by hand or from an imported file is written the same
way: the document does not say where a voucher came from.

**The masterdata is read for two things only:** the name of an account (`#KONTO`) and its
`kind` in the chart. The kinds `tillgång`, `skuld` and `eget_kapital` put an account's balance
in `#IB` and `#UB`; `intäkt` and `kostnad` put it in `#RES`. No rule file is used for anything,
but the whole root is loaded and identified exactly as in `decide` (`masterdata_sha256`).

## 2. The document

JSON, UTF-8. Unknown members, missing members and repeated members are refused.

| Member | Type | Meaning |
|---|---|---|
| `format` | string | Exactly `sieverk-ledger/1` |
| `business.legal_name` | string | Written after `#FNAMN` |
| `business.identifier` | string | `NNNNNN-NNNN`, written after `#ORGNR` |
| `fiscal_period.start`, `.end` | string | `YYYY-MM-DD`; written as `#RAR 0` |
| `accounts[]` | array | One row per account of the books, rising by account number |
| `accounts[].account` | string | Four digits, an account of the chart |
| `accounts[].opening_ore`, `.closing_ore` | integer | Balance in öre, debit minus credit |
| `accounts[].debit_ore`, `.credit_ore` | integer | The account's movements in the period, in öre, not negative |
| `vouchers[]` | array | Every booked voucher, rising strictly by (`series`, `number`) |
| `vouchers[].series` | string | 1–16 characters, no white space |
| `vouchers[].number` | integer | At least 1 |
| `vouchers[].booking_date` | string | `YYYY-MM-DD`, inside the fiscal period |
| `vouchers[].text` | string | Written after the day when it is not empty |
| `vouchers[].lines[]` | array | At least one; written in this order |
| `vouchers[].lines[].account` | string | An account of `accounts[]` |
| `vouchers[].lines[].debit_ore`, `.credit_ore` | integer | Exactly one of them is more than zero |

**Amounts are JSON integers of öre.** A number with a decimal point or an exponent, a string
and `null` are refused. All arithmetic is checked `i64`; an overflow is a refusal.

## 3. All or nothing

The file is written only when all of this holds. Otherwise the command exits 1, stdout is
empty, no output file exists and the work file is removed.

| Code | What does not hold |
|---|---|
| `LEDGER_UNREADABLE` | The bytes are not a document of the form in §2 |
| `LEDGER_FORMAT` | `format` is another value |
| `LEDGER_IDENTITY` | The identifier is not `NNNNNN-NNNN`, or the name is empty |
| `LEDGER_PERIOD` | The period is not two days in order |
| `LEDGER_VOUCHER_MALFORMED` | Series, number, day or lines of a voucher; a line that is not one debit or one credit of more than zero öre |
| `LEDGER_VOUCHER_ORDER` | (series, number) does not rise strictly: a voucher is there twice or out of order |
| `LEDGER_VOUCHER_OUTSIDE_PERIOD` | A booking day outside the fiscal period |
| `LEDGER_VOUCHER_NOT_BALANCED` | A voucher's debits are not its credits |
| `LEDGER_ACCOUNT_MALFORMED` | An account that is not four digits, or accounts that do not rise |
| `LEDGER_ACCOUNT_NOT_IN_CHART` | An account the chart does not have, or has without a name |
| `LEDGER_ACCOUNT_MISSING` | A line on an account that is not in `accounts[]` |
| `LEDGER_ACCOUNT_NOT_RECONCILED` | An account's stated debit or credit is not the sum of its lines, or its closing balance is not opening + debit − credit |
| `LEDGER_RESULT_ACCOUNT_OPENED` | An `intäkt` or `kostnad` account with an opening balance |
| `LEDGER_OPENING_NOT_ZERO` | The opening balances are not zero together |
| `LEDGER_AMOUNT_RANGE` | A negative movement, or a sum that does not fit |
| `LEDGER_TEXT` | A text the file cannot carry: a control character, a backslash, or a character outside CP437. Nothing is replaced |
| `LEDGER_SELF_CHECK` | A fault of the engine, never of the caller: the written bytes did not read back as the document (below) |

Refusals of the run itself use the codes `decide` uses: `OUTPUT_DIRECTORY_NOT_PRIVATE`,
`MASTERDATA_INVALID`, `MASTERDATA_CHANGED`, `WORKSPACE_REFUSED`, `OUTPUT_REFUSED`. On stderr a
refusal is `export-ledger-sie refused [CODE]: detail`. The detail names a position in the
document (an index) and never a name, an identifier, an amount or a text.

**The self-check.** Before any byte is given out, the engine reads its own bytes with its own
reader and validator (`validate-sie`'s path) and compares them with the document: no parser
remark, no validation error, the same number of accounts and vouchers, every `#IB`, `#UB` and
`#RES` to the öre, and every voucher's series, number, day and rows.

## 4. The file

Lines in this order, CP437, CRLF:

```
#FLAGGA 0
#PROGRAM "SIEverk" "<version>"
#FORMAT PC8
#GEN <generated-on>
#SIETYP 4
#ORGNR <identifier>
#FNAMN "<legal name>"
#RAR 0 <start> <end>
#KONTO <account> "<name from the chart>"        one per account of the document
#IB 0 <account> <opening>                        balance accounts
#UB 0 <account> <closing>                        balance accounts
#RES 0 <account> <closing>                       result accounts
#VER "<series>" "<number>" <day> ["<text>"]
{
#TRANS <account> {} <debit minus credit>
}
```

Not written: `#KPTYP`, `#KTYP`, `#SRU`, `#OMFATTN`, `#VALUTA`, a previous year (`#RAR -1`,
`#IB -1`, `#UB -1`), dimensions, objects, period balances and `#KSUMMA`. None of them is
required by the document, and each of the first three would state something the document does
not contain.

## 5. Evidence

stdout, one `key=value` per line: `ledger_sha256` (the input bytes), `masterdata_sha256`,
`engine_version`, `engine_commit`, `fiscal_period`, `vouchers`, `lines`, `accounts`,
`balance_accounts`, `result_accounts`, `debit_ore`, `credit_ore`, `bytes`, `se_sha256`,
`manifest_sha256`. The manifest (`sieverk-ledger-export/1`, canonical JSON) carries the same
figures and digests. Neither names the business or carries a text of the ledger.

The workspace is the run's own scratch file for the digests and is removed after every run.

## 6. Open

| Question | For |
|---|---|
| Should the file state the chart type (`#KPTYP`) and SRU codes (`#SRU`)? Both need facts the document does not carry. | Owner, after the chart decision |
| Should the previous year's balances be written (`#RAR -1`, `#IB -1`, `#UB -1`)? | Owner |
| Is a file of a period that is still open to be marked in any way? The command does not know the period's state. | Owner |
