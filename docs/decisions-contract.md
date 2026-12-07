# The `decide` command and the decision document (`sieverk-decisions/1`)

*M2-DECIDE-01, 2026-12-07. This document owns the command line and the output of `decide`:
every field, the stop codes, the canonical form and the determinism guarantees. The input side
is `docs/snapshot-contract.md` (which leaves the output shape open in §9.5) and
`docs/masterdata.md`; the rules themselves are the masterdata and the E-rule table in
`docs/mastermatris-v1.1-schema.md` §5. The tests are `tests/decide.rs` and the K1–K11 proofs in
`tests/m1_requirement_proofs.rs`.*

**Status.** `decide` exists beside `export-sie`, whose behaviour and bytes are unchanged (the
golden values in `m1_k11_golden_values_of_the_testgarden_export` hold). **SkogsKvitto does not
use `decide`:** it builds the engine commit named in its own pin, and that commit has no
`decide`. Nothing here changes until a new pin is approved there, which is a separate decision
of the owner. The format `sieverk-decisions/1` is the engine's statement of what it produces; it
is not yet a contract a consumer has accepted (see "Open decisions").

## 1. What `decide` is

```
sieverk decide --snapshot <snapshot.json> --root <generated-dir> --workspace <new.duckdb> --decisions <file.json>
```

Each option exactly once, nothing else. `decide` runs the same path as `export-sie` up to the
bound export context — snapshot read once → masterdata loaded → new workspace → snapshot
ingested → engine run persisted (schema 3) → export context bound — and then writes the
decision document instead of the SI file and the manifest. No date is given and none is read:
the document carries no clock.

There is one decision path. The lines, statuses, findings and exclusion reasons are
`engine::decide_cases`, reached through `engine::run_engine` by both commands. The booking day
is `sie_writer::booking_day` and the fiscal-period test is `sie_writer::outside_fiscal_period`,
the same two the SIE writer uses. `decision::decide_document` decides nothing: it re-derives the
decisions in memory, refuses any difference from the persisted, verified run, and presents
them. `k02_decisions_and_the_vouchers_of_export_sie_agree_line_for_line` proves that the rows
with a decision are exactly the rows `export-sie` writes a voucher for, with the same lines,
date and text, on every snapshot that exports.

The one place where the two commands differ on purpose: a booking day outside the fiscal period
makes `export-sie` refuse the whole export (unchanged), while `decide` stops that row and
decides the others.

Library: `sieverk::decision::decide_document(&Workspace, &Masterdata, &VerifiedExportContext,
&MasterdataIdentity) -> Result<DecisionDocument, DecideError>` — a function of its arguments
only (no clock, path or environment), with `read_masterdata_files` and `masterdata_identity`
for the identity of the masterdata.

## 2. Output

On success: exit 0, nothing on stderr, the decision document written `create_new` (owner-only
on Unix; an existing file is refused and left as it was), and twelve `key=value` lines of
evidence on stdout, in this order:

| Key | Value |
|---|---|
| `snapshot_sha256` | Digest of the canonical snapshot (without `generated_at`), as in `export-sie` |
| `masterdata_sha256` | Identity of the masterdata's files (§4) |
| `decision_sha256` | The engine run's digest — the `decision_sha256` of `export-sie` for the same input |
| `engine_version` | Package version |
| `ruleset_version`, `ruleset_status` | From the masterdata; `ruleset_status` is `draft` or `approved` |
| `rows`, `decisions`, `stops` | Counts; `rows = decisions + stops` |
| `body_sha256` | Digest of the canonical form of the document's `body` (§4) |
| `decisions_bytes`, `decisions_sha256` | Size and digest of the file's exact bytes |

The workspace file is left behind, as after `export-sie`.

## 3. The document

Canonical JSON (§5) and one line feed. Three top-level members.

**`format`** — `"sieverk-decisions/1"`.

**`provenance`**

| Field | Meaning |
|---|---|
| `snapshot_sha256` | Same value as `body.snapshot.sha256` |
| `masterdata_sha256` | Same value as `body.masterdata.sha256` |
| `decision_sha256` | Same value as `body.run.decision_sha256` |
| `body_sha256` | SHA-256 of the canonical form of `body` |

**`body.engine`**

| Field | Meaning |
|---|---|
| `name` | `"SIEverk"` |
| `version` | Package version — a label; it does not change with every change of behaviour |
| `commit` | The commit the binary was built from, 40 lowercase hex digits, **only** when the build was given it in the environment variable `SIEVERK_BUILD_COMMIT` at compile time; otherwise `null`. The engine never asks git and never guesses. No build sets the variable today. |

**`body.snapshot`** — `sha256`; `fiscal_period` with `start` and `end` (ISO dates), exactly as
the snapshot states them.

**`body.masterdata`**

| Field | Meaning |
|---|---|
| `sha256`, `file_count` | Identity of the files in the masterdata root (§4) and their number |
| `chart_id`, `chart_version` | The chart |
| `ruleset_version` | The ruleset |
| `ruleset_status` | `draft` or `approved`, exactly as the masterdata states it. All files of a root have the same status or the root does not load. |
| `taxonomy_version`, `workbook_sha256`, `generator_version` | As in the masterdata's headers |

**`body.run`** — `decision_sha256`, the engine run's own digest.

**`body.summary`** — `rows`, `decisions`, `stops`, and `stops_by_code`: every stop code with its
count, zeros included.

**`body.rows`** — one entry per receipt and per income entry of the snapshot, receipts first,
in snapshot order. Never fewer: a row without a decision is a stop.

| Field | Meaning |
|---|---|
| `case_seq` | Position in this document, from 0. Not an identity of the row. |
| `source` | `receipt` or `income` |
| `source_key` | `receipt:<id>` or `income:<id>` — the row's reference |
| `outcome` | `decision` or `stop`; exactly that one of `decision` and `stop` is not `null` |
| `findings` | The row's findings as `code` and `severity` (`blocking`, `warning`, `info`), in the engine's order. Codes: `UNRESOLVED_VAT`, `UNRESOLVED_COUNTER_ACCOUNT`, `UNMAPPED_CATEGORY`, `LEGACY_INCOME_RECEIPT`, `UNSPECIFIED_TIMBER_SALE`, `VAT_MISMATCH`, `MISSING_EVIDENCE`. A warning stops nothing. A finding's message is never in the document (it can quote the row). |
| `decision` | See below |
| `stop` | See below |

**`decision`**

| Field | Meaning |
|---|---|
| `status` | The engine's status: `Automatic` or `Conditional`. Draft masterdata never gives `Automatic`. |
| `booking_date` | ISO date |
| `booking_date_rule` | `SIE-DATE-01.payment_date` (cash method, an income with a payment date: the day it was paid) or `SIE-DATE-01.row_date` (every other case: the row's own date) — rule E5, partly implemented |
| `text` | The voucher text: the category or income type that matched the rule case (a masterdata name) |
| `rule_case_id`, `vat_rule_id` | Ids of the accounting case and the VAT rule in the masterdata |
| `counter_rule` | The counter-account row that was selected: `source`, `key`, `bookkeeping_method` (`null` for a row that applies to every method). A counter row has no id. |
| `debit_total`, `credit_total` | Sums of the lines; always equal |
| `lines` | In line order |

**`lines[]`**

| Field | Meaning |
|---|---|
| `line_no` | From 0, in the engine's order |
| `account` | Account number, from the rule named below |
| `role` | `expense`, `income`, `input_vat`, `output_vat`, `rounding`, `counter` — the engine's six line roles |
| `debit`, `credit` | Exact decimal strings with two decimals, never negative, never a JSON number; exactly one of them is not `"0.00"` |
| `amount_source` | The snapshot field of the source row that this line's amount is (see the table below) |
| `rule_kind`, `rule_id` | `accounting_case` or `vat_rule` with the rule's id; `counter_rule` (the decision's `counter_rule`) or `rounding_account` (the counter file's `rounding_account`) with `rule_id: null`, because the masterdata gives those no id |
| `ruleset_version`, `ruleset_status` | The ruleset version and `draft`/`approved` behind the line |

Lines and their amounts — nothing is computed, every amount is the source row's own:

| Source | Lines, in order | `amount_source` |
|---|---|---|
| Receipt | `expense` debit · `input_vat` debit · `counter` credit · (`rounding`, debit if positive, credit if negative, only with non-zero öre rounding and a rounding account in the masterdata) | `net_amount` · `vat_amount` · `total_amount` · `rounding_amount` |
| Income | `counter` debit · `income` credit · `output_vat` credit | `amount_inc_vat` · `amount_ex_vat` · `vat_amount` |

**`stop`**

| Field | Meaning |
|---|---|
| `code` | One of the six stop codes (§6) |
| `booking_date`, `booking_date_rule` | For `BOOKING_DATE_OUTSIDE_FISCAL_PERIOD`: the day and the rule that put the row outside the period. `null` for every other code. |

## 4. Provenance

- **Snapshot.** `snapshot_sha256` is the digest SkogsKvitto computes for the same snapshot
  (canonical form without `generated_at`).
- **Masterdata.** `masterdata_sha256` is the SHA-256 of one line per file directly in the
  masterdata root, sorted by file name: `<sha256 of the file's bytes>  <file name>\n` (what
  `sha256sum` prints). It is the formula SkogsKvitto binds its masterdata with
  (`SIEVERK_MASTERDATA_SHA256`), so for the same six files the two values are equal. It covers
  the bytes, not only the headers: a changed account name gives another value. `decide` reads the
  files before and after the masterdata is loaded and refuses if they differ. A root that holds
  anything but regular files, or a file name that is not plain ASCII, is refused.
- **Run.** `decision_sha256` is the digest of the engine run as it has always been: it covers the
  run's provenance fields, cases, findings and lines. It does not cover the masterdata's bytes,
  and it differs between two snapshots that differ in anything.
- **Body.** `body_sha256` covers everything in `body`, and so the three digests above.
- **File.** `decisions_sha256` on stdout is the digest of the file's bytes.

There is no digest per row.

## 5. Determinism

The same snapshot content and the same masterdata bytes give the same document, byte for byte,
and the same stdout — in another directory, at another time, with another `generated_at`
(`k01_same_input_gives_the_same_decision_document_in_independent_runs`).

- The file is the canonical form of the document: object keys sorted by code point, no
  whitespace, `,` and `:` as separators, UTF-8 without ASCII escaping, then one line feed. It is
  the canonicalisation of the snapshot digest (`workspace::canonical_snapshot_bytes`), in Python
  `json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`. `body_sha256`
  is the digest of `body` in that form.
- Rows in snapshot order, lines in line order, findings in the engine's fixed order. No map
  iteration order reaches the output: keys are sorted when written.
- No clock, no path, no host, no process id. Every number is an integer; every amount is a
  string.

## 6. Stop codes

**Per row** (`stop.code`). The first five are the engine's exclusion reasons, with the names the
export manifest uses; the sixth exists only here.

| Code | Meaning |
|---|---|
| `BLOCKING_FINDINGS` | At least one blocking finding; `findings` says which |
| `MANUAL_AUTOMATION` | The rule case or the counter row is `Manual` in the masterdata |
| `ENTITY_NOT_VAT_REGISTERED` | `vat_registered` is not `yes`; rule E2 is not decided |
| `VAT_BRANCH_NOT_IMPLEMENTED` | A VAT rule outside full deduction at one rate of 25, 12 or 6 per cent in the right direction |
| `ROUNDING_NOT_IMPLEMENTED` | Öre rounding on the row and no rounding account in the masterdata |
| `BOOKING_DATE_OUTSIDE_FISCAL_PERIOD` | The row would have lines, but its booking day is outside the snapshot's fiscal period (under the cash method: an income paid in another year). A year-end receivable is not implemented and not guessed. |

**Whole run.** Exit 1, nothing on stdout, no decision document, and on stderr
`decide refused [<CODE>]: <detail>`. The detail is the text the other commands give, with the
same redaction; a caller should branch on the code.

| Code | When |
|---|---|
| `OUTPUT_DIRECTORY_NOT_PRIVATE` | Unix: the directory of the workspace or of the document is open to other users |
| `SNAPSHOT_UNREADABLE` | The snapshot file cannot be read |
| `MASTERDATA_INVALID` | The root cannot be listed or identified, or the masterdata does not load (no workspace is created) |
| `MASTERDATA_CHANGED` | The files differed before and after the load |
| `WORKSPACE_REFUSED` | The workspace exists already, or cannot be created or used |
| `SNAPSHOT_REJECTED` | The snapshot is refused as a whole — including one structurally broken row |
| `ENGINE_REFUSED` | The engine refuses the run (a source key that is not canonical, two counter rows for one key, an account that may not be proposed, …) |
| `EXPORT_CONTEXT_REFUSED` | The snapshot carries no accounting identity or no fiscal period (schema 1.0 and 1.1) |
| `UNSUPPORTED_ENTITY_TYPE` | Not a sole trader — the SIE writer's scope |
| `RUN_NOT_VERIFIED` | The persisted run does not verify, or is not the run of this snapshot and masterdata |
| `DECISION_INCONSISTENT` | A fail-closed check on a decision failed: a line that does not carry its rule's account, an amount that is not the source row's, lines that do not balance, an account without a name in the chart. Not reachable with the engine as it is. |
| `OUTPUT_REFUSED` | The document cannot be created (it exists already) or written |

## 7. What `decide` does not do

- It does not write to SkogsKvitto or any database, and it does not book anything.
- It does not turn a draft into something approved: with draft masterdata every line says
  `draft`. Whether a draft decision may be booked is not the engine's decision.
- It does not check that masterdata names can be encoded in the SI file's character set; that is
  the SIE writer's refusal.
- It does not remove the workspace after a refusal.

## 8. Open decisions

Not built, because no approved rule or contract exists; each needs a decision before code.

| Question | Whose |
|---|---|
| Is `sieverk-decisions/1` the format the ledger binds to (fields, names, the canonical form, the masterdata identity formula)? | Owner |
| How does a build state its commit — is `SIEVERK_BUILD_COMMIT` set by the pinned build, and is a `version` command wanted? Is a separate behaviour id wanted besides version and commit? | Owner |
| Is a digest per decision wanted, and what does it cover? | Owner |
| Should a structurally broken row stop only itself? Today the snapshot is refused as a whole, by the snapshot contract. | Owner |
| Should the workspace be removed after a refusal? | Owner |
| May a decision from draft rules be booked, and must the SI file mark it? | Owner and accounting consultant |
| A bookkeeping method value other than `cash`: today every such value books on the row's own date (E5, partly implemented). Should an unknown value be refused or stopped? | Accounting consultant |
| An income paid in another financial year under the cash method (year-end receivable), and the same row under the invoicing method | Accounting consultant |
| An entity not registered for VAT (E2) | Accounting consultant |
