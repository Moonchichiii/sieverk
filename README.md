# sieverk

Sågverket tar timmer. Sieverk tar SIE-filer.

A Rust engine for Swedish SIE accounting files — parser, validator, and
(eventually) the analytics/reconciliation sidecar behind SkogsKvitto's
Bokföringskontroll. Standalone by design: it consumes snapshots and SIE
files, emits reports, and never touches a production database.

## Status: FOUNDATION (SV-01) + MASTERDATA (SV-02) + DUCKDB WORKSPACE (SV-02D)

Library + thin CLI. The read chain runs: CP437 decode → tokenizer →
metadata → accounts → vouchers → validator. The Django boundary is read
too: `src/snapshot.rs` ingests snapshot JSON (schema 1.0 and 1.1) into
exact `Ore` amounts, or fails with the offending field path. 84 tests.
The boundary is `docs/snapshot-contract.md` (v1.3); the format map is
`docs/SIE-NOTES.md`.

SV-02 adds masterdata: `chart.rs`/`sru.rs`/`ruleset.rs` load the
generated profile chart, SRU table, VAT rules, counter accounts and accounting
cases from an explicit root and re-run the structural invariants;
`tools/mastermatris_gen.py` turns a Mastermatris v1.2 workbook into those
artefacts (draft/approved). See `docs/masterdata.md`.

SV-02D adds the engine workspace: `src/workspace.rs` turns one snapshot into
a file-backed DuckDB database. Django/PostgreSQL remains the source of truth;
the workspace is derived and reproducible from the snapshot, and nothing is
ever written back. Chain: snapshot JSON → canonical digest (Django's
canonicalisation, hashed by DuckDB's `sha256`) → typed ingestion in one
transaction → DuckDB tables with money as `BIGINT` öre, dates as `DATE`,
flags as `BOOLEAN` → typed readback from DuckDB only. No accounting
decisions, no accounting engine and no SIE output from the workspace yet — those are
the next gated drops (SV-03, SV-04) in SkogsKvitto's `docs/SIE-plan-2026-09.md`.

## Run

    cargo test --all-targets
    cargo run -- inspect-sie fixtures/minimal_valid.se                  # Status: Valid
    cargo run -- validate-sie fixtures/invalid_unbalanced.se            # the verdict
    cargo run -- inspect-snapshot fixtures/snapshots/minimal-1.1.json   # exit 0
    cargo run -- inspect-snapshot fixtures/snapshots/invalid-net.json   # field path, exit 1
    cargo run -- inspect-masterdata --root fixtures/masterdata/synthetic/generated   # SV-02, exit 0
    cargo run -- inspect-masterdata --root fixtures/masterdata/synthetic/invalid/v4-duplicate-account   # exit 1
    cargo run -- ingest --snapshot fixtures/snapshots/testgarden-2026-1.1.json --workspace temp/testgarden.duckdb   # SV-02D
    cargo run -- inspect-workspace --workspace temp/testgarden.duckdb        # counts + digest + fingerprint, from DuckDB only
    cargo run -- decide --snapshot fixtures/snapshots/testgarden-2026-1.2.json --root fixtures/masterdata/synthetic/generated --workspace temp/decide.duckdb --decisions temp/decisions.json   # M2-DECIDE-01
    cargo run -- version                # M2-DECIDE-02: name, version, build commit, formats — one line of JSON
    cargo run -- export-ledger-sie --ledger <ledger.json> --root fixtures/masterdata/synthetic/generated --workspace temp/ledger.duckdb --out temp/ledger.SE --manifest temp/ledger.manifest.json --generated-on 2026-12-13   # LEDGER-SIE-01

## A booked ledger as SIE 4E (LEDGER-SIE-01)

`export-ledger-sie` writes a ledger that is already booked (`sieverk-ledger/1`:
accounts with opening balance, movements and closing balance, and every voucher)
as a complete SIE 4 file with `#IB`, `#UB`, `#RES` and `#VER`. It is serialisation
only: no rule is read, nothing is decided or recalculated, and every voucher
keeps its series, number, day, text and line order. The chart gives account
names and says, by an account's kind, whether its balance is `#IB`/`#UB` or
`#RES`. A document that does not hold together is refused whole, and the engine
reads its own bytes back before it gives them out. The contract is
`docs/ledger-export-contract.md`. SkogsKvitto does not use the command: its
pinned engine commit does not have it.

## Decisions (M2-DECIDE-01)

`decide` writes one decision document (`sieverk-decisions/1`) for a snapshot and
a masterdata root: every receipt and income entry either as a decision — booking
date and the rule that gave it, posting lines with account, debit, credit, role
and the rule, ruleset version and `draft`/`approved` status behind each line —
or as a stop with a stable code; plus engine identity and a provenance block
(snapshot, masterdata bytes, engine run, the document's own body). Same input,
same bytes. It runs the same decision path as `export-sie`, whose behaviour and
bytes are unchanged. The contract, with every field and stop code, is
`docs/decisions-contract.md`. SkogsKvitto does not use `decide`: its pinned
engine commit has no such command, and a new pin is a separate decision there.
The tracked masterdata is synthetic and draft, so every decision made from it
says `draft`.

M2-DECIDE-02 (after the owner's decisions B1, B2 and B4 of 2026-12-10): every row
carries a source fingerprint and every decision a decision fingerprint, each with
a versioned formula; `sieverk version` states the engine's name, version and the
commit its build stated in `SIEVERK_BUILD_COMMIT` (`null` when it stated none —
the engine never guesses); and a refused `decide` run removes the work files it
created and nothing else. `fixtures/decisions/contract-vectors.json` holds the
vectors the engine's tests and the ledger's tests both verify.

## Requirement proofs (M1)

`tests/m1_requirement_proofs.rs` holds the proof tests, on synthetic data
only, for the engine properties that SkogsKvitto's ledger requirements K1–K11
rest on. The file's own header is the authority: it lists what is proven and
what is pinned per requirement, and what is not covered. Tests named
`…documents_known_gap…` record what the engine does today where a requirement
is not met or not decided — a fact, not a rule; when such a gap is closed on
purpose the test is replaced by a proof of the new behaviour.

The file has 35 tests: 29 proofs and 6 known gaps. M1 had 19 proofs and 16 known
gaps; M2-DECIDE-01 closed eight of them with `decide` and replaced each test
with a proof on the decision document, and M2-DECIDE-02 closed two more. `export-sie`
is unchanged, so where a gap was a fact about `export-sie` the proof says that the
fact still holds there. `tests/decide.rs` holds 21 further proofs of `decide` itself.

| Requirement | Known gap in M1 | Now |
|---|---|---|
| K1 | There is no `decide` command | Closed: `m1_k01_decide_writes_one_decision_document_and_nothing_else` |
| K1 | A late refusal leaves the workspace file behind | Open for `export-sie`. Closed in `decide` (M2-DECIDE-02): `d02_a_refused_run_removes_its_own_work_files_and_nothing_else` in `tests/decide.rs` |
| K2 | The manifest carries no lines | Closed by the decision document: `m1_k02_the_decision_document_carries_the_lines_per_source_key` |
| K3 | An unknown method value is accepted | Open: not decided |
| K3 | The booking date is only in the SI file | Closed by the decision document: `m1_k03_the_decision_document_carries_the_booking_date_and_its_rule` |
| K4 | A payment outside the fiscal period stops the whole run | Closed in `decide` (the row is a stop): `m1_k04_a_payment_outside_the_fiscal_period_stops_only_its_own_row_in_decide` |
| K4 | The period refusal gives its reason as free text only | Closed in `decide`: `m1_k04_the_period_stop_has_a_stable_code_and_names_its_row` |
| K4 | The same rows are exported under the invoicing method | Open: an accounting question |
| K4 | No exclusion reason concerns the fiscal period | Closed in `decide`: `m1_k04_one_stop_code_concerns_the_fiscal_period` |
| K5 | One broken row stops the whole run | Open: the snapshot is refused as a whole (`decide` gives the refusal a code) |
| K6 | A file built from draft rules carries no marker | Open for the SI file; the decision document says `draft` on every line (`k06_…` in `tests/decide.rs`) |
| K6 | An entity not registered for VAT gets no vouchers | Open: rule E2 is not decided (`decide` gives every row a stop) |
| K8 | Four provenance fields are not in the manifest | Closed by the decision document: `m1_k08_the_decision_document_carries_all_nine_provenance_fields` |
| K8 | `decision_sha256` is per run, not per decision | Closed by the decision fingerprint (M2-DECIDE-02): `m1_k08_a_decision_has_its_own_fingerprint_beside_the_runs_digest` |
| K8 | Masterdata bytes are outside `decision_sha256` | Closed by the decision document: `m1_k08_masterdata_bytes_are_inside_the_decision_documents_provenance` |
| K11 | The binary cannot report its version or commit | Closed (M2-DECIDE-02): `m1_k11_the_binary_states_its_version_and_commit`. No build of SkogsKvitto states a commit yet — that comes with a new pin |

## Next

In plan order only: accounting engine (SV-03) reading this workspace plus
masterdata, SIE 4I writer with round-trip through this parser (SV-04),
LIVE-E2E-01, return-SIE reconciliation. Each behind its own gate.

## House rules

Real SIE files never enter git (`.gitignore` blocks `*.se` globally;
only `fixtures/` is whitelisted — put local test files in `local-data/`).
Fixtures are binary in `.gitattributes` so Windows checkouts can't mangle
their CP437/CRLF bytes; JSON snapshot fixtures are text with LF. Money is
never `f64`, and at the snapshot boundary it is a string with exactly two
decimals. Parsers never panic on bad input. Commit only on green.
