# Mastermatris schema v1.2 — amendment till `mastermatris-v1.1-schema.md` (rev 3.1 lock-patch, 2026-09-02)

*v1.2 är den auktoritativa specen för SV-02-bygget. v1.1 är **superseded** i de punkter nedan;
allt som inte nämns här gäller oförändrat från v1.1 (flikar, kolumner, V-reglernas innehåll,
§5 E1–E6 PROPOSED, §6 arbetsordning). Detta är en docs-kontraktskorrigering, inte produktkod.
Dokumentet checkas in i sieverk (`docs/`) och SkogsKvitto (`docs/`) i samma dokumentdropp.*

## A. Principer (ersätter v1.1 §0 M2 och M3)

- **M2 (v1.2): "Endast rader som klarar strukturell validering emitteras; approved-status styr
  automation, inte existens."** v1.1:s "bara godkända rader emitteras" är superseded. Ett
  `Utkast`-fall får emitteras i draft-läge (se C) — aldrig som `Automatic`.
- **M3 (v1.2): "Konto ur profilens chart."** v1.1:s "konto ur full master chart" är superseded.
  Chartet `LANTBRUK_K1` är **komplett och verifierat för den stödda profilen** — enskild
  näringsidkare, skogsbruk, lantbruk, gårdsverksamhet, K1/förenklat årsbokslut där tillämpligt —
  inte hela BAS, inte AB/HB/förening/alla branscher. Retur-SIE med konton utanför profilen ⇒
  `CONSULTANT_INTRODUCED_ACCOUNT`-warning, aldrig krasch (oförändrat).

## B. `Konton` (utökar v1.1 §2.4) och chart-artefakten (v1.1 §3)

Nya obligatoriska kolumner/fält per konto:

| Kolumn / fält | Regel |
|---|---|
| `source_id` | ∈ arbetsbokens `Källor`-flik (ny): `BAS_2018_K1` (auktoritativ K1-tabell "BAS 2018 för K1, fullständig"), `BAS_2026` (endast cross-check), `VIBEKE_K1_LIST` (Vibekes PDF 2026-08-11). **Vem äger kontots nummer/namn.** |
| `source_version` | t.ex. `2018`, `2026`, `2026-08-11` |
| `must_include` | bool (v1.1) |
| `must_include_origin` | ∈ {`VIBEKE_K1_LIST`, `RULESET`, `ENGINE`} — **varför kontot ingår i profilen**; obligatorisk när `must_include=true` |
| `source_decision` | tom, eller `reason | decided_by | decided_at` — **obligatorisk** när K1-tabellen och 2026-cross-checken skiljer sig för kontot (saknas i den ena, annat namn, struket). Ingen automatisk merge. |
| `källa` (v1.1) | superseded av `source_id`; får finnas kvar som läsbar text |

Exempel: `1973 Skogskonto` → `source_id=BAS_2018_K1`, `must_include_origin=VIBEKE_K1_LIST`. Ett
fritt skogskonto som saknas i K1-tabellen → `source_id=VIBEKE_K1_LIST`, `must_include_origin=VIBEKE_K1_LIST`.
Artefakten `chart-lantbruk-k1-<version>.json` bär `profile_scope`, `sources[]` (id, name, publisher,
reference, retrieved, sha256, `rights: "not confirmed by BAS"` tills svar) och per konto de fem
fälten ovan; top-level `sources[]` ensamt räcker inte.

## C. Bygglägen (ersätter v1.1 §4:s absoluta V5/V9/V13)

Generatorn körs med exakt ett läge; artefakternas `_header.review_status` och rulesetets
`review_status` bär läget.

```
--draft
  V1–V4, V6–V8, V10–V12, V14   HÅRDA (BUILD FAILURE, ingen fil skrivs)
  V5, V9, V13                  VARNING i byggrapporten
  Automatic-input              nedgraderas DETERMINISTISKT till Conditional så att V10 uppfylls:
                                 automation     = Conditional
                                 villkor        = "Ej accounting_reviewer-godkänd för automatisk kontering."
                                 kontrollfråga  = "Regeln är inte konsultgranskad."
                               (befintligt villkor/kontrollfråga i källraden behålls om ifyllda; saknas de
                               injiceras exakt texterna ovan — båda kontraktsfälten är ALLTID giltiga)
  Automatic i output           ALDRIG
  ruleset_status               "draft"  → motorn stämplar varje AccountingDecision och manifestet
  SIE-output (senare)          ENDAST PRELIMINÄR; final pack FÖRBJUDET

--approved
  V1–V14                       HÅRDA
  Automatic                    TILLÅTET endast här, och endast för fall med Godkänd + granskad_av
                               (roll accounting_reviewer) + minst ett Godkänt exempel (V13)
  ruleset_status               "approved"
```

Rust load-time (SV-02 `ruleset.rs`): en datafil med `review_status=draft` som innehåller ett
`Automatic`-fall ⇒ läsbart laddningsfel (kontraktsbrott), aldrig tyst nedgradering i Rust —
nedgraderingen sker i generatorn, deterministiskt (V14).

## D. Övrigt

- **V14 (determinism) är sann (rev 3.1):** trackade genererade artefakter innehåller **inget
  wall-clock-fält**. `_header` i v1.1 §3 ändras till `{generated, workbook, workbook_sha256,
  taxonomy_version, generator_version, review_status, profile_scope}` — `generated_at` och
  `tool`-tidsstämplar är strukna. Riktig byggtidpunkt, git SHA och miljö skrivs enbart till en
  otrackad byggrapport (`build-report.txt`/evidens).
- **Två explicita rötter:** TRACKED PUBLIC `fixtures/masterdata/synthetic/**` (syntetisk arbetsbok +
  `generated/` + contract-tester) och REAL LOCAL/GITIGNORED `masterdata/real/**` (riktig arbetsbok,
  BAS-källfiler, `generated/`). Generatorn tar explicit `--root/--workbook/--out`; ingen implicit
  fallback mellan rötterna. Publik CI kör synthetic; LIVE-E2E kör real.
- **Arbetsboken heter `Mastermatris_v1.2.xlsx`** från första fil — ingen v1.1-arbetsbok har funnits,
  ingen bakåtkompatibilitet att bevara; generator, header och docs refererar v1.2.
- **SRU-mekanik:** `sru.rs` i SV-02 laddar/validerar enbart SRU-masterdata; `#SRU/#TAXAR` och all
  SIE-formatmekanik ligger utanför SV-02 (SRU-01/senare writer-dropp).

- §3 artefakt-header får `"review_status": "draft"|"approved"` och `"profile_scope"`.
- Nytt filpar i `masterdata/real/`: `bas-2018-k1.xlsx` (auktoritativ K1-input) och
  `bas-2026-crosscheck.xlsx` (endast cross-check), gitignorerade med hela roten; ingen fil får heta
  "bas-2026-enskild-firma".
- Publiceringsregel tills BAS svarat (SV-02 M2a): REAL masterdata lokal/opublicerad
  (`masterdata/real/`), publik CI mot syntetiska contract-fixturer. Ingen juridisk slutsats.
- SRU-flik: raderna får `source`, `source_version`, `valid_from`, `verified_at`; NE-K1-rader
  endast efter verifierad 2026-giltighet, annars `unresolved` (SV-02 M4).
- §7 öppna frågor: "källa och licens för den fulla lantbrukskontoplanen" är **stängd** (Ludvig & Co
  används inte; profilchart enligt M3 v1.2); "räcker NE för profilen" kvarstår → SRU-01.

## E. Maskinvillkor, giltighetstid och momsklass (CONDITIONAL-RULES-01, 2026-12-15)

Tillägg till v1.2. Inga befintliga kolumner ändras. Sex **valfria** kolumner får stå
sist på tre flikar, efter granskningskolumnerna. En arbetsbok utan dem läses som
förut och ger byte-identiska artefakter.

| Flik | Kolumn | Innehåll | Artefakt |
|---|---|---|---|
| Redovisningsfall | `maskinvillkor` | `faktum=värde; faktum=värde`, och för radens belopp `belopp>=gräns; belopp<gräns` (se F) | `cases[].requires` |
| Redovisningsfall | `delmomsregler` | `momsregel_id; momsregel_id` (VAT-PARTS-01): de andra momsregler ett kvitto under fallet får bära som del bredvid fallets egen momsregel, när underlaget anger flera momssatser eller en del utan moms. Tom = inga. Varje regel ska finnas, får inte upprepas och får inte vara fallets egen | `cases[].vat_part_rules` |
| Momsregler | `giltig_från_datum`, `giltig_till_datum` | `ÅÅÅÅ-MM-DD`, första och sista dag | `rules[].valid_from`, `valid_to` |
| Momsregler | `momsklass` | fri kod som anger vilken sorts "ingen moms" regeln står för | `rules[].classification` |
| Tester | `verksamhetsandel`, `betalningsmottagare` | exemplets två svar enligt snapshot 1.3; tomt = aldrig tillfrågad | `examples[].input.business_use`, `payment_destination` |

Ett exempel som väntar sig rader måste självt bekräfta vartenda maskinvillkor i sitt
fall (V12), annars byggs ingenting. Exempel läses inte av motorn; de är granskarens
underlag och generatorns kontroll.

**Vad motorn gör.** `villkor` och `kontrollfråga` är text till läsaren. Bara
`maskinvillkor` kontrolleras.

1. Ett fall som inte är default väljs endast när det har maskinvillkor och raden
   bekräftar vartenda ett. Två sådana fall samtidigt är ett fel i körningen;
   ingen företrädesordning finns.
2. Annars gäller defaultfallet. Har det ett maskinvillkor som raden inte
   bekräftar bokförs raden inte.
3. Ett defaultfall som författaren själv satt till Conditional (alltså inte
   nedgraderat av utkastbygget) och som saknar maskinvillkor bokförs inte: dess
   villkor har ingen kontrollerat.
4. En momsregel med giltighetstid tillämpas bara på en rad med verifierad
   beskattningstidpunkt inom tiden. Underlagets datum räknas inte som en sådan.
5. En momsregel vars enda sats är 0 måste ha `momsklass`. *(ERSATT 2026-12-16:
   här stod "Motorn bygger fortfarande inga rader för satsen 0". Se G.)*

**Fakta som en rad kan bekräfta** (`engine::row_facts`):
`payment_method`, `business_use` (snapshot 1.3), `paid` (`yes`/`no`),
`payment_destination` (snapshot 1.3) och radens namngivna svar
(`confirmed_facts`, snapshot 1.3). Ett namngivet svar är kundens svar på en
kontrollfråga, under det namn maskinvillkoret använder, till exempel
`forestry_of_business=yes`. Motorn ger inget namn någon betydelse: ett
maskinvillkor på ett faktum som raden inte bär är obekräftat, och fallet
bokförs då inte. Vilka frågor som finns och hur de lyder bestäms av
arbetsboken (`kontrollfråga`) och av den som samlar in svaren.

**Motkonton för inkomster.** Nyckeln är `obetald` eller en betalningsmottagare:
`company_account`, `member_account`, `forest_account`, `private_account`,
`other`, `unknown`. Den äldre nyckeln `betald` väljs bara för snapshots äldre än
schema 1.3, som aldrig kunde ange en mottagare. I utkastläge ger den en varning.
I godkänt läge är en `betald`-rad med konto ett fel, både i generatorn och när
motorn läser in masterdatan: godkänd masterdata säger aldrig vad enbart
"betald" ska bokföras mot.

**Verksamhetsandel.** Ett fall som förutsätter att hela utgiften hör till
verksamheten anger maskinvillkoret `business_use=full`. Motorn vägrar själv
bara när raden uttryckligen säger `partial` eller `unknown`. Vilka fall som
kräver bekräftelsen är ett redovisningsbeslut och står därför här, inte i
motorns kod.

**Nya kontroller i generatorn.** V10: felaktigt skrivet maskinvillkor är ett fel;
ett Conditional-fall med konto men utan maskinvillkor, och ett icke-default-fall
utan maskinvillkor, ger varning. V7: datumformat och ordning på giltighetstiden;
`momsklass` krävs för en regel med enbart satsen 0. V3: inkomstnyckeln `betald`
med konto är varning i utkast och fel i godkänt läge.

## F. Beloppsvillkor (AMOUNT-RULES-01, 2026-12-16)

Tillägg till E. Ett maskinvillkor kan gälla ett av radens egna belopp i stället
för ett svar. Två belopp finns, bara för kvitton:

| Faktum | Belopp |
|---|---|
| `net_amount` | kvittots belopp utan moms och utan öresutjämning |
| `total_amount` | kvittots betalda belopp |

| I arbetsboken | I artefakten | Betydelse |
|---|---|---|
| `net_amount>=1000.00` | `{"fact": "net_amount", "at_least": "1000.00"}` | beloppet är gränsen eller högre |
| `net_amount<1000.00` | `{"fact": "net_amount", "below": "1000.00"}` | beloppet är lägre än gränsen |
| båda på samma belopp | ett villkor med båda nycklarna | ett intervall; den undre gränsen måste vara lägre än den övre |

Gränsen skrivs i kronor med exakt två decimaler, utan tecken. Jämförelsen görs i
hela ören utan avrundning: ett öre under en `<`-gräns uppfyller den, gränsen
själv gör det inte. Ett belopp som är noll eller negativt uppfyller inget
beloppsvillkor. Ett belopp anges aldrig med `=`, och `>=` och `<` gäller aldrig
ett annat faktum; generatorn och motorn vägrar båda. Ett belopp kan inte heller
vara ett namngivet svar: en snapshot som bär `net_amount` eller `total_amount`
bland `confirmed_facts` avvisas.

**Gränsen är masterdata.** Motorn innehåller inget belopp. Vilken gräns som
gäller, för vilken kategori och vilket år, står i arbetsboken och följer därmed
regelverkets version. Ett nytt år med en ny gräns är en ny version.

**Ett belopp säger inte att ett köp står för sig självt.** Om flera köp hör ihop
kan motorn inte se. Ett fall som förutsätter att köpet inte är en del av en
större anskaffning anger därför både beloppsvillkoret och ett namngivet svar,
till exempel `net_amount<…; <frågans namn>=yes`. Utan svaret väljs fallet inte,
och defaultfallet avgör. Frågans namn och lydelse bestäms i arbetsboken.

Ett exempel som väntar sig rader måste självt ligga inom fallets gränser (V12).

## G. Rader utan moms (ZERO-VAT-01, 2026-12-16)

En momsregel vars enda sats är 0, som anger `momsklass` och som har fallets
riktning (`ingående` för kvitton, `utgående` för inkomster) bokförs så här:

| Källa | Rader |
|---|---|
| Kvitto med moms exakt 0 | kostnad debet netto · motkonto kredit totalt (· öresutjämning) |
| Inkomst med moms exakt 0 | motkonto debet inkl. moms · intäkt kredit exkl. moms |

Ingen rad skrivs på regelns momskonto. Regelns `avdragsrätt` läses inte för
satsen 0: det finns ingen moms att dra av. `manuell_granskning`, giltighetstid
och riktning gäller som för andra regler.

En rad som anger moms under en sådan regel motsäger regeln och bokförs inte
(`VAT_MISMATCH`). Motorn avgör aldrig själv att ett köp är momsfritt: det står i
regeln som fallet pekar på, och vilket fall som gäller avgörs av maskinvillkoren.
Ej eller delvis avdragsgill moms vid en positiv sats byggs fortfarande inte
(`VAT_BRANCH_NOT_IMPLEMENTED`).

## H. Beloppsformer för moms (VAT-FORMS-01, 2026-12-17)

Motorn godtar ett underlags momsbelopp bara när det är exakt det belopp en känd formel ger.
Formeln sats × beskattningsunderlag, avrundad matematiskt till helt öre, gäller alltid (E1, Formel B).

En momsregel får därutöver namnge andra exakta formler i kolumnen `beloppsformer` på bladet
Momsregler (`amount_forms` i `vat-rules-*.json`). Kolumnen är valfri; tom kolumn ger dagens beteende.

| Namn | Formel |
|---|---|
| `gross_ore` | ersättningen inklusive moms, före separat öresutjämning, × sats / (100 + sats), avrundad matematiskt till helt öre. Vid 25 % är det 20 % av ersättningen |

1. En form är en formel med ett enda resultat, aldrig ett spann. Ett belopp som ligger ett öre från
   varje tillåten formel stoppas med `VAT_MISMATCH`, precis som förut.
2. Motorn bokför alltid underlagets egna belopp. Formen avgör bara om raden får bokföras.
3. Öresutjämningen ingår inte i formeln. Ersättningen är netto + moms; det avrundade belopp som
   betalades är ett annat tal, och skillnaden bokförs som förut på öresutjämningskontot.
4. Ett momsbelopp avrundat till hela kronor är ingen form. Okända namn, ett namn två gånger och en
   form på en regel utan positiv sats är fel i masterdatan (V7 i generatorn, `MASTERDATA_INVALID` i motorn).
5. Vilka regler som namnger en form är masterdata och granskarens beslut. Motorn och generatorn
   innehåller ingen regel som gör det; testerna använder syntetiska regler.
6. Ingen regel för vinstmarginalbeskattning ingår.
