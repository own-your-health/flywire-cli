# Changelog

## 0.4.0

- `records export` writes each payment plan as a FHIR `Contract` (medical-common
  DESIGN.md §1.10): its number, status, bills, what is left and missed, and the
  next and the last installment, as the portal states them. Days flywire works
  out stay in `plans list` and `payments list`. A plan is no payment and
  changes no Invoice.
- A plan that does not read is a skip (`Contract`, `unreadable`) in the export,
  and exit 5 from `plans list` and `payments list` only. In 0.3.1 it ended
  every read of the sign-in.
- medical-common v0.6.22.

## 0.3.1

- Fixed: on an account with a payment plan, `accounts`, `bills`, `payments`,
  `documents` and `records export` all ended with exit 5 ("failed to get
  payables"). The portal answers such an account only when the query asks for the
  plan's bill ids.
- New: `plans list` (`payment-plan-list/v1`): each account's payment plan, what is
  left on it, what was missed, and the installments still to come with their
  days and amounts.
- `payments list` also lists a plan's installments still to come, never settled:
  `scheduled`, or `unconfirmed` once their day has passed and the portal still
  counts them. Every row has two new fields, null for a payment: `plan`, and
  `date_source` (`portal`, or `derived` where flywire worked out the day; a table says `about`
  before such a day).

## 0.3.0

- **Breaking: a command that nobody watches no longer waits for ever for the
  keychain.** Without a terminal it ends after 60 seconds with exit 3
  (`key_not_read`). Do not run it again at once, since each run raises another
  dialog: answer the dialog, or run `flywire auth key` at the screen and choose
  Always Allow. `FLYWIRE_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none.
- **Breaking: a missing, unknown or malformed `--profile` has `error.reason`**
  `profile_required`, `profile_unknown` or `profile_invalid`. Exit 2, as before.
- `auth-reset/v1` is the family's document: `entries_removed`,
  `ended_at_provider: false` and a `remedy`. `sessions_removed`, the same count,
  is deprecated and goes at the next minor version.
- New: `auth key` reads the vault's key past every cache and says whether macOS
  asked (`auth-key/v1`). It takes no `--profile`.
- `records export --ndjson` without `--json` that fails before its stream begins
  prints its error document as stderr's last line, for medrec to read the
  reason.
- cli-common v0.57.0 and medical-common v0.6.21.

Upgrading and going back: README, "Upgrading to 0.3.0".

## 0.2.0

- **Breaking: every command that uses a sign-in names its profile with
  `--profile`.** `FLYWIRE_PROFILE` is no longer read. Without the flag it is exit 2,
  listing the configured profiles, before the keychain is read or a request
  made.
- **Breaking: `profiles add` and `profiles remove` print `profile-change/v1`**
  (`action`, `name`), not `profile-add/v1` and `profile-remove/v1`. Adding a
  configured profile is exit 2 (was 0 with `added: false`), and removing one
  that is not is exit 2 (was 4).
- **Breaking: a keychain that is out of reach is exit 5 (was 1)**,
  `error.reason` `keychain_unreachable`: the process outlived its login session,
  or runs with another HOME. A vault key that was not given is exit 1 as before,
  now with `error.reason` `key_not_read`.
- `profiles rename <FROM> <TO>`: the profile stays signed in. `profiles
  leftovers` lists what is kept that no profile in the config has; `--remove
  <STORAGE_NAME>` deletes one after asking. A profile added from now on keeps
  what it has under a storage name of its own, so one removed and added again
  starts signed out.
- The patient's id in exported records stays the same through a rename. `profiles
  remove` of a renamed profile prints how to get that id again.
- `auth login` reads the vault's key before the window opens or stdin is read,
  and stores nothing for a profile that was removed meanwhile.
- Cookies the site changes are written back under a lock, and not for a profile
  that was removed meanwhile.
- `auth logout` leaves the browser profile in place when the session could not
  be deleted. `profiles remove` starts with the browser profile, and removes
  nothing while Chrome is open on it or the keychain is out of reach.
- `auth reset` says that it covers every `--config` and that the portal is not told.
- Two flywire commands that change the config at once both land.
- cli-common v0.56.0 and medical-common v0.6.17. Building needs Rust 1.89.

Upgrading and going back: README, "Upgrading".

## 0.1.1

- A payment's status code is read: the portal answers the app's codes
  (`0` paid, `1` scheduled, `2` cancelled), which 0.1.0 counted as
  unconfirmed, so `records export` skipped every paid payment as
  `not_settled`.

## 0.1.0

- The readers now work against the live portal. It answered every
  `payables` query "failed to get payables" (exit 5 on every reader but
  `auth`), because it requires the operation name `payables` and a
  `paymentPlan` selection. The guarantor is now read in the same query, so
  the `payableGuarantors` query is gone. When the accounts name no
  guarantor, the patient id is keyed on the smallest account number instead
  of exit 5.
- A payment is settled only on positive evidence. One with no status, a
  status this reader does not know, a charge-back however it is spelled, or
  a date after today was `settled: true` and exported as paid; it is now
  `unconfirmed`, `failed` or `scheduled`. `payments list` is
  `payment-list/v2`: it gains `state`, and `settled` is true only for the
  `settled` state. The export counts the rest by state.
- A voided bill is not open and not owed, whatever `amountDue` it gives,
  and only an exact `void`, `voided`, `cancelled` or `canceled` status
  voids one. So `open` (`bills list`, `bills show`), `open_bills`
  (`accounts list`) and `bills list --open` leave voided bills out. Their
  meaning, still owed on, and their schema ids are unchanged, and no release
  carries the old answer.
- A bill without `amountDue` is owed 0 when the account's other bills
  account for its `standingAmount`. Otherwise the listings warn, and
  `records export` skips it instead of writing an open Invoice without a
  total.
- While `FLYWIRE_KEYCHAIN_SERVICE` names a test's keychain service, a command
  that would send a request without a loopback `FLYWIRE_BASE_URL` is exit 2
  before sending it, so a test run never reaches the real portal.
- An answer without the accounts' list (`payables` null, and no GraphQL
  error) is exit 5 instead of a sign-in with no accounts, so `records
  export` never writes a complete stream of nothing. A bill answered
  without the bill is exit 5 for `bills show` and a skip in the export,
  instead of a bill with every total missing.
- `scripts/fixture-server.py` answers a request without the `source:
  patient-client` header with HTTP 400 "no source found", as the portal
  does, and `make dogfood` covers the two empty answers.
- medical-common v0.6.11 and cli-common v0.33.5: the bill's code systems,
  price components, document types, `Money` and totals come from
  `pk_med_records::bill` (DESIGN §1.10) instead of the CLI's own copy. Two
  displays change to the profile's: `insurance-adjustment` is "Insurance
  adjustment" (was "Adjustment") and `patient-responsibility` is "Patient
  responsibility" (was "Patient owes"). Codes, types, amounts and ids
  are unchanged.
- Every request sends the portal app's `source: patient-client` header; without it `/graphql` answers HTTP 400 "no source found", which `auth login` read as not signed in and so never confirmed a real sign-in.
- `flywire`: a patient's bills from a Flywire patient portal
  (`<provider>.simpleepay.com`), read-only.
- `profiles list|add|remove`; every command that reads the portal takes
  `--profile`.
- `auth login --browser --provider <PROVIDER>` signs in through a Chrome
  window in the profile's own browser profile (the portal's guest form);
  `auth status|logout|reset`.
- `api POST /graphql --data '{"query": ...}'` sends one GraphQL query;
  mutations and queries that do more than read are refused before a
  request. `api GET <PATH>` reads a path on the portal; payment, sign-in,
  subscription and settings paths are refused.
- `config path|show`, `info`, `completions`, `self-update`.
- The bill readers, each taking `--profile`: `patients list`, `accounts
  list`, `bills list [--open] [--account] [--since] [--until] [--limit]`,
  `bills show <ID>`, `payments list`, `documents list` and `documents
  download <ID>|--all -o <DIR>` (documents/v1). They send the portal app's
  own queries (`payables` with closed bills, `getSingleBill`,
  `previousPayments`, `pastStatementsInfo`, `pastStatementsContent`),
  trimmed to the fields read. `patients list` and `records export` key
  the patient id on the accounts' guarantor id, which holds while accounts
  come and go, or on the smallest account number when no guarantor is
  named. An amount that is not whole cents is exit 5
  naming the field.
- `records export --ndjson` (records-stream/v1, `method: portal`): the
  Organization, the Patient, the Accounts, an Invoice per bill with its
  charges as contained ChargeItems and its amounts in
  `urn:pk-med:bill-component`, settled payments as PaymentReconciliation,
  and each statement as a DocumentReference followed by its Binary.
  `-o <DIR>` writes a file, against a test's server only.
- `info` lists the new commands and the `health-records/v1` and
  `documents/v1` profiles.
- `make dogfood` drives the installed binary through every command and
  error path against a loopback server serving the synthetic fixtures.
- The repository moved to own-your-health
  (github.com/own-your-health/flywire-cli); `self-update`, `cargo install
  --git` and the medical-common dependency follow it.
- `url` 2.5.9, for RUSTSEC-2026-0592 (a stack overflow in `Url::origin()`).
- CI's `security` job runs the gitleaks CLI 8.30.1, pinned by checksum, over
  the whole history: gitleaks-action needs a paid license on an
  organization's repository.
- The export follows medrec's bill mapping (docs/fhir.md): every `Money`
  value is a JSON number in the bill's decimal spelling (`125.00`, kept
  by serde_json's `arbitrary_precision`); a bill without lines holds its
  date of service in a ChargeItem of its own; `totalPriceComponent` is the
  bill's breakdown, its billed amount the `base` `billed` component, and
  `totalGross` equals `totalNet`, what the patient owes; a payment's
  detail names the provider paid (`payee`) and drops `paymentIssuer`,
  which R4 allows for an Organization only; a statement is typed in
  `urn:pk-med:doc-type` and its `context.related` names its Account.
