# SkogsKvitto → Ledger Engine: Snapshot Contract v1.3

**Status:** accepted; v1.3 (2026-09-01) adds schema `"1.1"` and supersedes
rule §5.5 — see §9. The engine reads both `"1.0"` and `"1.1"`
(`src/snapshot.rs`, SV-01). The Django snapshot builder is SK-05 in
`SIE-plan-2026-09.md`. This document exists so the Rust
sidecar and the Django app agree on the boundary *before* either side writes
integration code.

Grounded in the actual codebase (`current-Skogskvitto-clean-20260705-1409`),
not in assumed models. Every field below names its Django source.

---

## 1. The unit of a snapshot: (entity, income year) — not (property, year)

**The tension found in the code:** SIE files carry exactly one `#ORGNR` — they
are scoped to the legal entity. But `TaxYear` is mid-migration to being scoped
per **Property** (`UniqueConstraint(property, year)`, with "temporary nullable
for migration; tightened in next step" comments in both `TaxYear.property` and
`Receipt.property`). A premium user with two fastigheter will have two
`TaxYear` rows for 2026, each independently lockable.

**Resolution — no Django change required:** the migration is correct and can
proceed as designed. Property-level year containers are the right *product*
model (per-fastighet kassabok, per-fastighet locking, and skogsavdrag is
computed per fastighet anyway — downstream, by the accountant, per the
`IncomeEntry` docstring). The *snapshot* simply aggregates one level up:

- One snapshot = one `(owner, year)` = the whole näringsverksamhet.
- It contains **all** of that owner's properties and their TaxYears for the year.
- `property` becomes an attribute on every receipt/income row — which maps
  naturally onto an SIE dimension (resultatenhet/kostnadsställe, `#DIM`/
  `#OBJEKT`) in a future export. The `Receipt.area` field ("Kostnadsställe"
  per its own help_text) is a second, orthogonal dimension candidate.

**The entity itself already exists in the code.** `OperationProfile` is
OneToOne with User and carries `org_number` (optional, normalized on save,
"belongs to the operation, not the identity"), `farm_name`, `county`, and the
`has_skog/has_djur/has_odling/has_mark` flags. No new Business/Organization
model is needed. Note for the far future: for enskild firma the org.nr *is*
the personnummer — the field stays optional, and an SIE export draft without
it simply omits `#ORGNR` and warns, rather than ever requiring it.

## 2. Lock semantics at entity level (derived, never stored)

`TaxYear.status` is per property. The snapshot reports per-property lock state
and derives the entity view:

- `all_properties_locked` = every included TaxYear has `status == "locked"`.
- Which outputs are permitted at which lock state is governed by the
  three-mode rule (§5.6): analysis always, preliminary drafts before lock
  (loudly labeled), final export packs only when everything is locked. A hard
  lock-gate on *all* SIE output would be circular — the draft is what the
  accountant reviews *before* the year gets locked.
- `ArchiveEvent` (ARCHIVE_LOCKED / ARCHIVE_UNLOCKED, with `occurred_at`)
  already provides the audit trail; the snapshot carries the events verbatim.

## 3. The JSON shape

Conventions: UTF-8, ISO-8601 dates/timestamps, **all money as strings with
exactly 2 decimals in SEK** (`"1250.00"`) — never JSON numbers, never one or
three decimals, no thousands separators, no whitespace; the engine rejects
anything else with the field path (`receipts[3].total_amount`) and parses the
rest losslessly into `Ore(i64)` (exact integer öre — the engine's money
type; `rust_decimal` was evaluated and rejected, see Cargo.toml). Empty
Django strings (`""`) normalize to
`null` at this boundary. Internal integer PKs are included solely so
reconciliation reports can point back at specific rows.

```json
{
  "schema_version": "1.0",
  "generated_at": "2026-07-05T14:09:00+02:00",
  "source": { "app": "skogskvitto", "environment": "prod" },

  "entity": {
    "owner_id": 42,
    "display_name": "Kråksjö gård",
    "org_number": null,
    "operation": ["skog", "mark"],
    "county": "Kronoberg"
  },

  "income_year": 2026,

  "lock": {
    "all_properties_locked": false,
    "declaration_year": 2027
  },

  "properties": [
    {
      "id": 7,
      "name": "Kråksjö säteri",
      "slug": "kraksjo-sateri",
      "is_default": true,
      "tax_year": { "id": 55, "status": "open", "locked_at": null }
    }
  ],

  "receipts": [
    {
      "id": 1001,
      "property_id": 7,
      "ordinal_number": 17,
      "date": "2026-03-12",
      "vendor": "OKQ8",
      "entry_type": "expense",
      "area": "fordon",
      "category": "Drivmedel",
      "total_amount": "1250.00",
      "vat_amount": "250.00",
      "rounding_amount": "0.00",
      "net_amount": "1000.00",
      "note": null,
      "confirmed_at": "2026-03-12T18:22:11+01:00",
      "has_image": true
    }
  ],

  "income_entries": [
    {
      "id": 501,
      "property_id": 7,
      "income_type": "timber_sale",
      "date": "2026-04-18",
      "buyer_name": "VIDA",
      "description": "Slutavverkning skifte 3",
      "amount_ex_vat": "45000.00",
      "vat_amount": "11250.00",
      "amount_inc_vat": "56250.00",
      "invoice_number": "A-2231",
      "payment_date": "2026-05-02",
      "document_count": 2
    }
  ],

  "audit_chain": [
    {
      "kind": "event",
      "event_type": "submitted_to_accountant",
      "property_id": 7,
      "occurred_at": "2027-01-15T09:00:00+01:00",
      "recipient_role": "redovisningskonsult",
      "note": null
    },
    {
      "kind": "document",
      "document_type": "accountant_report",
      "property_id": 7,
      "received_date": "2027-02-20",
      "original_filename": "arsbokslut_2026.pdf",
      "checksum_sha256": "…",
      "storage_backend": "b2"
    }
  ]
}
```

## 4. Field mapping (Django source → snapshot)

| Snapshot field | Django source | Notes |
|---|---|---|
| `entity.display_name` | `OperationProfile.farm_name`, fallback `Property(is_default).name`, fallback email local-part | never expose raw email in reports |
| `entity.org_number` | `OperationProfile.org_number` | optional; already normalized by `normalize_org_number` |
| `entity.operation` | `OperationProfile.has_*` flags | matches `GROUP_KEYS` in `core/taxonomy.py` |
| `lock.declaration_year` | `Receipt.declaration_year` logic | always `year + 1` |
| `properties[].tax_year` | `TaxYear(property, year)` | status/locked_at verbatim |
| `receipts[].ordinal_number` | `Receipt.ordinal_number` | löpnummer within (property, year) — the natural verifikationsnummer for a future 4i draft; nullable for legacy rows |
| `receipts[].area` | `Receipt.Area` choices | kostnadsställe → SIE dimension candidate |
| `receipts[].category` | `Receipt.category` | controlled vocabulary from `core/taxonomy.py` (Regelmatris, Status="Godkänd"); Rust maps names → BAS accounts, unknown names → warning, never a guess |
| `receipts[].rounding_amount` | `Receipt.rounding_amount` | signed öresutjämning, ±0.99 kr constraint; maps to BAS 3740 in a future export — do **not** fold into net |
| `receipts[].net_amount` | `Receipt.net_amount` (GeneratedField) | = total − vat − rounding; engine re-verifies and warns on drift rather than trusting blindly |
| `income_entries[].*` | `IncomeEntry` | full three-way split (ex/VAT/inc) already exists — engine verifies ex + vat = inc |
| `audit_chain` | `ArchiveEvent` + `AccountantReport` | metadata + checksums only |

## 5. Engine-side interpretation rules (Rust, not Django)

1. **Income = `income_entries` only.** Receipts are expense-side underlag.
   Any `Receipt.entry_type != "expense"` (income/trip/monthly/work_log/other)
   is passed through but flagged for review in reports — never auto-mapped to
   3xxx accounts. This prevents double-counting against `IncomeEntry`.
2. **Category → BAS mapping lives entirely in the engine** (its own versioned
   table keyed on taxonomy names). Django never learns BAS numbers; the
   taxonomy stays "EN motor: describes, never branches" as its docstring says.
3. **No file bytes cross the boundary.** `has_image` / `document_count` /
   `checksum_sha256` only. Evidence stays in Cloudinary/B2, where
   `AccountantReport.storage_*` fields already point.
4. **The engine is read-only.** It consumes a snapshot and emits reports.
   It never writes to the Django database. Results come back as files/JSON
   that Django stores (`AccountantReport` with
   `document_type="generated_export"` already fits this).
5. **Ordinal numbers are source references, never final voucher numbers.**
   *(Series-per-property below is SUPERSEDED by v1.3 — see §9. Kept for
   history.)* Snapshots aggregate all properties, so `(property A, #17)` and
   `(property B, #17)` legitimately coexist. For SIE output the engine
   assigns one voucher **series per property** (A, B, C… in stable
   property-creation order), with `ordinal_number` as the number within the
   series — SIE series exist for exactly this, and it keeps every voucher
   traceable back to its SkogsKvitto ordinal. Deleted receipts leave gaps;
   the *final* export pack may renumber into unbroken series, and if it does,
   the report must include the old→new mapping table.
6. **Three output modes, three gates.** *Reconciliation/analysis:* runs on
   any lock state — running it before lock is its entire purpose.
   *Preliminary SIE-compatible draft:* allowed before lock, but the file and
   its report are unmistakably marked (PRELIMINÄR / Exportutkast / ej låst)
   and carry the full warning list — this is what goes to the accountant for
   review. *Final export pack:* requires `all_properties_locked == true`, is
   checksummed, and is what lands in Årsarkiv.
7. **`org_number` strictness scales with the mode.** Null is fine for
   reconciliation; a preliminary draft omits `#ORGNR` and emits a warning;
   the final pack requires it unless the user explicitly overrides — and the
   override itself is recorded in the report. The personnummer caution from
   §1 stands: the app never demands the number, the export mode does.

## 6. Out of scope for v1.0 (versioned door left open)

- **Trips/körjournal** — accountant-relevant (milersättning) but a clean
  v1.1 addition; the Trip model is rich (classification, rates, sources) and
  deserves its own mapping pass.
- Vehicles, scan-job internals, subscription/billing data: never.
- Skogsavdrag/skogskonto computation: explicitly not the product
  (per `IncomeEntry`'s own docstring) — the engine reports underlag, full stop.

## 7. Amendment log — v1.0 → v1.1 (external review, accepted)

The v1.0 open question (reconciliation on unlocked years) is answered by
rule §5.6: yes — that is reconciliation's whole point. The same review
surfaced the ordinal-collision risk (now rule §5.5, resolved with
series-per-property rather than global renumbering) and the org.nr strictness
ladder (rule §5.7). The audit-chain events now carry `recipient_role` instead
of the recipient's name — identity stays in Django, the snapshot only needs
to know an event happened and to whom in role terms.

**The contract is closed.** Anything further follows the version protocol
below and belongs in the repo's `docs/`, not in another review round.

## 8. Amendment log — v1.1 → v1.2 (documentation-only, money type)

§3 said the Rust side parses money into `rust_decimal`. The engine never did:
it uses `Ore(i64)` (exact integer öre) throughout, and `rust_decimal` was
explicitly rejected (edition-2024 lockfile drag — see the Cargo.toml
comment). The wire format is unchanged — money was always a two-decimal SEK
string — so `schema_version` stays `"1.0"`; only the prose describing the
consumer's parse target was wrong. No code changes on either side.

## 9. Amendment log — v1.2 → v1.3 (schema `"1.1"`, one series)

Grounded in the read-only code review of 2026-08-31 (`GATE-0-kodkontrakt.md`)
and the consultant's positions (`SIE-plan-2026-09.md`, D2–D4, D16).

1. **`schema_version` becomes `"1.1"`.** Additive only; the engine keeps the
   `"1.0"` parser and treats every 1.1-only field as absent (`None`) in 1.0
   files — never a default that looks filled in. Unknown extra fields are
   ignored (forward compatibility). Unknown `schema_version` is an error.
2. **Rule §5.5 superseded: one voucher series.** The consultant's position is
   that a single series matters most. The property travels as row metadata
   (`property_id`, which must reference `properties[]`) and, later and only
   behind a switch, as an optional `#DIM`. Voucher numbers are assigned per
   export under `voucher_number_strategy ∈ {ENGINE_ASSIGNED,
   IMPORTER_ASSIGNED}` — **open** until the consultant's real import test
   shows what the receiving program does with `#VER` numbers. The permanent
   identity of a row is its source key (`receipt:<pk>` / `income:<pk>`),
   carried in the export manifest; `SK-<ordinal>` stays the human label.
3. **New fields (all 1.1):**
   - `entity.taxonomy_version` (string, e.g. `"1.0"`) and
     `entity.accounting_profile { vat_registered, bookkeeping_method,
     default_payment_method, sie_series }` (strings; `unknown` is a legal
     value that the engine turns into review, never into a guess).
   - `receipts[].source_key`, `receipts[].payment_method`
     (`unknown | company_account | private | supplier_credit`), and
     `receipts[].category_context { requires_business_share, investment_risk,
     vat_check, sensitive } | null` — the four taxonomy flags that affect an
     accounting decision, nothing presentational (no `ai_guide`,
     `review_message`, `export_tab`, `extra_question`).
   - `income_entries[].source_key`. `income_type` gains the split values
     (`avverkningsratt`, `leveransvirke`, `grot`, `efterlikvid`, …);
     `timber_sale` stays valid as legacy and is flagged for manual split.
   - `entity.operation` keeps its 1.0 name (the plan documents call the same
     list *business_groups*).
4. **Two decimals is a hard rule** (§3), not a convention: the snapshot is
   machine-generated with `quantize(0.01)`, so any other format is drift and is
   rejected with the field path. The engine also re-checks
   `net = total − vat − rounding` per receipt and `ex + vat = inc` per income
   entry, naming the source key in the error.
5. **Output side is a draft.** The shape of `decisions.json`, `report.json`
   and `manifest.json` is documented only when the engine and writer exist
   (SV-03/SV-04); nothing about output is final in this version.

6. **Document nullability (SV-01b, 2026-09-01).** Inspection of the Django models
   (`AccountantReport.received_date` nullable, `original_filename` and
   `checksum_sha256` blank) showed the 1.0 example overpromised: those three
   `audit_chain[]` document fields are **optional** (`null` or absent).
   `document_type`, `property_id` and `storage_backend` stay required. The
   snapshot never invents a date, filename or checksum to satisfy the parser.
   `audit_chain[].event.recipient_role` stays optional and is `null` until the
   Django model has an explicit role field (it only stores the recipient's
   name/e-mail, which never cross this boundary).

Reference fixtures: `fixtures/snapshots/minimal-1.0.json`,
`fixtures/snapshots/minimal-1.1.json`, `fixtures/snapshots/document-nulls-1.1.json`
(synthetic: 999999-prefixed org.nr, fictional names). The Django golden snapshot
(SK-05) replaces `minimal-1.1` as the reference once it exists.

---
*v1.3 (+ §9.6 SV-01b), 2026-09-01. Change protocol unchanged: bump `schema_version`, engine keeps
parsers for old versions until confirmed unused.*

## 10. Amendment log — schema `"1.3"` (confirmed facts, CONDITIONAL-RULES-01)

Schema `"1.3"` is schema `"1.2"` plus three optional row fields. All are the
user's own answers in SkogsKvitto; none is an account, a share or a VAT
statement. `null` and an absent key mean the same thing: the question was
never asked. The engine fills in no default for either.

| Field | Values | Meaning |
|---|---|---|
| `receipts[].business_use` | `full`, `partial`, `unknown`, `null` | Whether the expense belongs to the business. |
| `income_entries[].payment_destination` | `company_account`, `member_account`, `forest_account`, `private_account`, `other`, `unknown`, `null` | Where a paid income was received. Requires a `payment_date`. |
| `receipts[].confirmed_facts`, `income_entries[].confirmed_facts` | An object of name → value, or absent | The user's answers to named control questions. |

**Named answers (`confirmed_facts`).** A name is `[a-z][a-z0-9_]*`; a value is
1–64 characters without surrounding white space or control characters. The
four names the row already has a field for (`payment_method`, `paid`,
`business_use`, `payment_destination`) are refused: a named answer never
stands in for a field. The object in a snapshot of schema `"1.0"`–`"1.2"` is
refused unless it is empty. The engine gives no name and no value a meaning.
Masterdata states a requirement (`requires`), the row confirms it when it
carries exactly that name with exactly that value, and nothing else is read
from the object. Which questions exist and how they are worded is the
consumer's and the masterdata's matter; the engine stores the object as
canonical JSON in the workspace (`confirmed_facts`, sorted names) and the
source fingerprint of `decide` covers it as it covers every member of the row.

Rules at the conversion boundary (`src/snapshot.rs`):

- A value outside the list is refused.
- Either field in a snapshot of schema `"1.0"`–`"1.2"` is refused; it is not
  read as if it meant something there.
- `payment_destination` on an income without `payment_date` is refused.

What the engine does with them (`src/engine.rs`, `row_facts`):

- A receipt whose `business_use` is `partial` or `unknown` is not posted:
  `UNMAPPED_CATEGORY` (blocking). No split is computed; `business_use` decides
  whether the row may be posted at all and never touches the VAT amount.
- `null` is not an answer, and the engine does not treat it as one. Whether a
  row that was never asked may be posted is decided by its rule case: a case
  that needs the whole expense to be the business's states the requirement
  `business_use=full` in masterdata, and is then applied only to rows that
  confirm it. (`category_context.requires_business_share` is true for 47 of
  the 51 categories of taxonomy 1.0; which of them need the confirmation is
  an accounting decision and therefore masterdata, not engine code.)
- In a schema-`"1.3"` snapshot a paid income selects the counter row whose key
  is its `payment_destination`. Without one it selects no row and gets
  `UNRESOLVED_COUNTER_ACCOUNT` (blocking): a payment date says that the money
  came, not where it went. An unpaid income keeps the key `obetald`.
- A snapshot of schema `"1.0"`–`"1.2"` could never state a destination. Its
  paid incomes keep the key they always had, `betald`, so that an older
  snapshot gives the decisions it gave when it was written. Approved
  masterdata may not give that key an account (refused at load), so the
  reading exists for draft masterdata and historical evidence only.

A consumer that pins an engine with this amendment sends schema `"1.3"`. From
that point a payment date alone selects no account for any row it sends.

Not in schema `"1.3"`: a verified tax point, and answers to category-specific
control questions. A VAT rule with a validity period and a rule case that
requires such an answer are therefore applied to no row (see
`mastermatris-v1.2-amendment.md` §E).

A workspace file written before this amendment has no column for the two
facts and is refused on open.

## 11. Amendment log — schema `"1.4"` (a receipt's payment date, CASH-DATE-01)

Status: IMPLEMENTED in the engine, 2026-12-17; not yet pinned by a consumer.

Schema `"1.4"` is schema `"1.3"` plus one optional field on a receipt row:

| Field | Type | Meaning |
|---|---|---|
| `receipts[].payment_date` | ISO date or `null` | The day a paid invoice was paid, as the user stated it. `null` = no separate payment day is stated. |

Rules:

- `receipts[].date` is unchanged and is never replaced by `payment_date`, and
  the sender never copies `date` into `payment_date`. Both are stored as they
  arrive.
- Under `bookkeeping_method = "cash"` a receipt that states `payment_date` is
  booked on that day (`SIE-DATE-01.payment_date`). Without it, and under every
  other method, it is booked on its own `date` (`SIE-DATE-01.row_date`).
- A payment day outside the fiscal period stops the row
  (`BOOKING_DATE_OUTSIDE_FISCAL_PERIOD`) and `export-sie` refuses the whole
  file. The row is never booked on its invoice date instead, so one invoice
  can never give a voucher, or a VAT line, in two years. What the year-end
  requires for an invoice of one year paid in the next is a separate contract
  that is not implemented.
- `payment_date` on a receipt whose `payment_method` is `supplier_credit`
  (an unpaid invoice) is refused: the snapshot contradicts itself.
- `payment_date` in a snapshot of an older schema is refused.
- Everything schema `"1.3"` says holds unchanged in `"1.4"`.

A workspace file written before this amendment has no column for the field
and is refused, never read as if no receipt stated a payment day.

Evidence: `fixtures/snapshots/testgarden-2026-1.4.json` with Django's digest
in `django-digests.json`; tests `cash_date_*` in `tests/decide.rs` and
`schema_1_4_carries_the_receipt_payment_date_and_keeps_djangos_digest`.

## 12. Amendment log — schema `"1.5"` (a receipt's VAT per rate, VAT-PARTS-01)

Status: IMPLEMENTED in the engine, 2026-12-17; not yet pinned by a consumer.

Schema `"1.5"` is schema `"1.4"` plus one optional field on a receipt row:

| Field | Type | Meaning |
|---|---|---|
| `receipts[].vat_parts` | array or `null` | The VAT of the document per rate, as the document states it. `null` = the receipt states one rate, as before. |

Each element is an object with exactly three fields: `rate` (`"25"`, `"12"`,
`"6"` or `"0"`; `"0"` is a part without VAT), `base` (the taxable amount of the
part) and `vat` (the VAT on it), both amount strings with two decimals.

Rules:

- The receipt's own amounts are unchanged. The parts say how `net_amount` and
  `vat_amount` are made up; they never replace them.
- The snapshot is refused when the parts are not the receipt's amounts exactly:
  the `base` values sum to `net_amount` and the `vat` values to `vat_amount`,
  to the öre. Also refused: an empty array, a rate outside the four, a rate
  stated twice, a `base` that is not positive, VAT on a `"0"` part, an unknown
  field, and the field in a snapshot of an earlier schema.
- Whether a part may be posted is masterdata, not the snapshot: a part at
  another rate than the rule case's own VAT rule needs exactly one rule with
  that single rate among the case's `vat_part_rules`. Without it the row stops
  with `UNRESOLVED_VAT`.
- A rule case whose own VAT rule is a classified rate-0 rule has a rate of
  zero: a single part without VAT under it is posted exactly as the same
  receipt without `vat_parts`. A part that carries VAT stops the row with
  `VAT_MISMATCH`, whatever the case names.
- Each part with VAT must be one of the exact amounts its rule allows (rate ×
  base to the öre, and the forms the rule names). A part one öre off stops the
  row with `VAT_MISMATCH`. There is no tolerance.
- A receipt without `vat_parts` is checked exactly as before. Naming part
  rules on a case relaxes nothing for such a receipt.
- The voucher keeps its form: the net on the expense account, the whole VAT on
  the rule's VAT account (no VAT line when every part is without VAT), the
  total on the counter account. A part rule that posts on another VAT account
  than the case's own rule is not implemented and stops the row.
- The field does not decide whether an expense belongs to the business or
  whether its VAT is deductible. Those are the rule case's conditions.
