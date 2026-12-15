# Flywire patient portals

Flywire (Flywire Healthcare Corporation) runs the patient billing portals
that many US hospitals and health systems send their statements and emails
from. It bought Simplee in 2020, and the portals are still Simplee's
platform: one per provider at `https://<provider>.simpleepay.com`. Emails
come from an `hc.flywire.com` address under the provider's name, with links to
the provider's portal.

Flywire publishes no patient API and no developer program for the portals.
The portal is a single-page app that reads and writes through one GraphQL
endpoint on its own host, so flywire sends the `query` documents the app
sends, with a signed-in patient's session.

Status: the signed-out pages and the app's JavaScript were read on
2026-11-20 without signing in. Everything marked *bundle* below comes from
the JavaScript only and has not yet been seen answered for a signed-in
patient; this file gets the observed answers when a sign-in is first made.

## Where the portals are

- `https://<provider>.simpleepay.com/app/...`: the app (React, Apollo
  GraphQL client, `basename` `/app`). Its routes are `/app/login`,
  `/app/login/payer`, `/app/account_lookup`, `/app/bills`,
  `/app/bills/:id`, `/app/payments/new` and `/app/bills/logout` (*bundle*).
- `POST https://<provider>.simpleepay.com/graphql`: every read and write.
  The app derives it from the page's address (everything before `/app/`,
  then `/graphql`) unless its settings name another.
- `<provider>` is one DNS label, the part before `.simpleepay.com` in the
  address a statement or email links to. flywire takes it as `auth login
  --provider <PROVIDER>` and keeps it with the session.
- `hc.flywire.com` only redirects; it holds no patient pages.
- Some Flywire healthcare clients are on a second platform, OnPlan
  (`<provider>.myonplanhealth.com`, Spring, hCaptcha on sign-in, statement
  PDFs at `/activity/statement/pdf/<id>`). flywire does not read OnPlan.

## Sign-in

A patient signs in as a guest: no user name or password.

1. `/app/login` asks for what the provider requires, from the statement:
   the account (or patient reference) number and the patient's date of
   birth and, for some providers, a ZIP code, the last four digits of an
   SSN or a last name. `query loginFields(provider, ...)` says which
   (*bundle*).
2. The form sends `mutation login(loginInput: { provider, acceptedTerms,
   dateOfBirth, payableIds, accountNumber, captchaKey, zip, ssn, lastName
   })` (*bundle*). `acceptedTerms` is the terms checkbox on the form;
   `captchaKey` is filled by the page.
3. Some providers offer an account lookup instead (`/app/account_lookup`:
   email or phone, date of birth, then a code), and some sign in from the
   hospital's own patient portal (MyChart, Cerner, a JWT link). flywire
   does none of these itself.

`auth login --browser --provider <PROVIDER>` opens Chrome on
`/app/login` in the profile's kept browser profile; the patient signs in
there. flywire never fills or submits the form.

## The session

- The session is the `HttpOnly` cookie `_simplee_store2` on the provider's
  host. The site sets cookies before anyone signs in, so a cookie alone
  does not show a session.
- Every request the app sends carries the header `source: patient-client`
  (*observed*). `/graphql` answers a request without it HTTP 400
  with the body `{"errors": "no source found"}`, signed in or not. flywire
  sends it on every request, and reads that answer as the app's requests
  having changed (exit 5), not as a sign-in that ended.
- `auth login` keeps the host's whole cookie jar and confirms it with one
  read: `query payableStandingAmount { payableStandingAmount }`, the
  account's amount due, which needs a signed-in patient (*bundle*: which
  query a visitor is refused has not been observed).
- The app treats two GraphQL errors as a session that has ended,
  `Unauthorized Request` and `Session Expired/Account Not Logged In` (the
  latter with ` SSO Redirect` for a portal signed into from a hospital's
  portal). flywire does too: exit 3, naming the sign-in.
- Its lifetime and whether the app refreshes it are not yet observed.
  `mutation verifyOrClearSession` is the app's own check, but it is a
  mutation and clears the session when it fails, so flywire never sends it.

## The reads (*bundle*)

| Query | What it returns |
|---|---|
| `payables(filterClosedBills)` | The accounts ("payables"): account number, standing amount, each bill's id, display name, admission date, amount due, status, claim number, pending insurance and discounts; any payment plan |
| `bill(id)` (operation `getSingleBill`) | One bill: visit number, account number, total billed, insurance amount and adjustments, patient payments and adjustments, the plans that covered it (payer, plan, member id), and each charge's date, description, amount, CPT code and revenue code |
| `previousPayments(payableIds)` | Payments made: amount, date, method (type and last four), status |
| `pastStatementsInfo(payableIds, accountNumber)` | Past statements: id, date, balance at the time |
| `pastStatementsContent(id)` | A statement's image or PDF (`imageFormat`, `preview`) |
| `insuranceOfAccount(accountNumber)` | The insurance on file for the account |
| `payableStandingAmount` | The amount due across the accounts |
| `providerDetails(provider)`, `publicSettings(provider)` | The provider's name, phone and portal settings, before sign-in |

## What each command reads (*bundle*)

The documents are the app's own, trimmed to these fields
(`src/queries.rs`). One request at a time, 750 ms apart.

| Command | Queries | Fields used |
|---|---|---|
| `patients list` | `payables(filterClosedBills: false)` | `payee.companyDisplayName` or `companyName` (the organization's name), and the smallest `guarantor.externalId` the accounts name, else the smallest account number, hashed with the provider and the name the profile was added with into the patient id, never printed |
| `accounts list` | `payables(filterClosedBills: false)` | `id`, `accountNumber` (else `accountId`), `standingAmount`, `payee`, and each bill's `amountDue` and `aPendingInsurance` |
| `bills list [--open] [--since] [--until] [--account]` | `payables(filterClosedBills: false)` | each bill's `id`, `displayName`, `admissionDate`, `amountDue`, `aPendingInsurance`, `status`, `claimNo`, `rawVisitType` |
| `bills show <ID>` | `payables`, then `bill(id)` (`getSingleBill`) | the bill's row, then `visitNumber`, `aTotalBilled`, `insuranceAmount`, `aTotalInsuranceAdjustments`, `aPatientPayments`, `aTotalPatientAdjustments`, `aPendingInsurance`, `aInsuranceResp`, `planCoverages { payer priority insuranceName insurancePlan }`, `charges { amount date description cptCode { code translation } revenueCode { code translation } }` |
| `payments list` | `payables`, then `previousPayments(payableIds: [<id>])` per account | `amount`, `date`, `status`, `paymentMethod { paymentType paymentSubType description }`; and the installments still to come, as `plans list` |
| `plans list` | `payables(filterClosedBills: false)` | `paymentPlan`: `id`, `planType`, `status`, `balanceRemaining`, `startDate`, `lastInstallmentDate`, `installmentsNumber`, `leftInstallmentsCount`, `amountPerInstallment`, `lastInstallmentAmount`, `missedInstallmentsCount`, `missedInstallmentsAmount`, `nextInstallment { installmentDate amountToPay }`, `billIds` |
| `documents list` | `payables`, then `pastStatementsInfo(payableIds: [<id>], accountNumber)` per account | `id`, `createdAt`, `balanceSnapshot`, `statementUniqueId`, `paperUploadedAt` |
| `documents download <ID>\|--all -o <DIR>` | as `documents list`, then `pastStatementsContent(id)` per statement | `imageFormat`, `preview` |
| `records export --ndjson` | all of the above: `payables`, `getSingleBill` per bill, then payments, statements and each statement's file | as above |

How the answers are read (`src/reads.rs`):

- Amounts are whole cents: the app's money formatter divides by 100 by
  default (`convertToCents`). A JSON integer, or a number with no
  fraction, is cents. A fractional number or a string is exit 5 naming the
  field (`payables.bills.amountDue`), never with its value.
- Payments and adjustments are read as amounts taken off, whatever their
  sign.
- A date is its first ten characters, when they are a day.
- `payables` answered without its list, or `getSingleBill` without its
  bill (`null` or absent, with no GraphQL error), is exit 5: the accounts
  are never read as none, and the export skips such a bill.
- A missing or `null` field is absent from the output. An account, bill or
  statement without its `id` is left out.
- A numeric CPT or revenue code is padded to 5 or 4 digits.
- `bills list --open` is a bill with `amountDue` above 0 that is not voided.
  A bill is voided when its `status` is exactly `void`, `voided`,
  `cancelled` or `canceled`, in any case; a status that only mentions it
  (`cancellation requested`) leaves the bill owed.
- A bill without `amountDue` does not say what is owed on it. When the
  bills of its account that say (voided ones left out) add up to the
  account's `standingAmount`, nothing is owed on the ones that do not.
  Otherwise `accounts list`, `bills list` and `bills show` warn with how
  many do not say, the bills' `owes` is null and `records export` skips
  each (`unreadable`) instead of writing an Invoice without a total. The
  account's own `owes` is `standingAmount` either way.
- A payment is settled only on positive evidence
  (`PortalPayment::settlement`). The status codes `0`, `1` and `2` are
  first read as paid, scheduled and cancelled (see *Traps*), so the rules
  below apply to them too: a future-dated `0` is `scheduled`. The states
  are decided in this order, from its `status` in any case:
  1. `failed`: it says declined, denied, failed, rejected, voided, expired,
     cancelled, returned, bounced, charged back, error, unauthorized or
     refunded, its words joined in whatever way (`charge-back`,
     `Charged_Back`). This outranks a date after today.
  2. `scheduled`: it says scheduled, or the payment's date is after the
     local day, whatever its status says.
  3. `pending`: it says pending, submitted, settling, processing, awaiting,
     hold, authorized, initiated, queued, unsettled or partial.
  4. `settled`: it is exactly paid, settled, complete, completed, captured,
     posted, success, succeeded or successful.
  5. `unconfirmed`: anything else, a missing status included.
  `payments list` shows each with `settled` (true only for the `settled`
  state) and `state`, which is the one to read. `records export` writes
  only the settled payments and counts the rest in one `not_settled` skip
  per account, by state.
- `documents list` lists only the statements the app shows: those with
  both `statementUniqueId` and `paperUploadedAt`.

### The statement file

`pastStatementsContent` answers `imageFormat` and `preview`. The app shows
the preview as an image or a PDF, but the values of `imageFormat` and the
encoding of `preview` are not in the JavaScript. flywire reads `preview` as
a data URL or as base64, and keeps the decoded bytes when they pass the
check of the format `imageFormat` (or the data URL's media type) names, or
else their magic bytes show a PDF, PNG, JPEG, TIFF or HEIC. Anything else
is written as the portal sent it, with a `.bin` name and a warning on
`documents download`; `records export` skips that statement
(`verify_failed`) rather than write a Binary it cannot type.

### Not yet observed

Each of these is the reading of the JavaScript alone, to check against the
first signed-in answers:

- the values of a bill's `status`, so how a voided bill shows;
- the sign of `insuranceAmount`, the adjustments and `aPatientPayments`;
- whether `insuranceAmount` is what the insurance paid;
- whether `claimNo` is the provider's claim number or the insurer's (it is
  written as the provider's: identifier type `claim`, not `insurer-claim`);
- the formats of `admissionDate`, a charge's `date`, a payment's `date` and
  `createdAt`;
- whether a payment's `status` ever arrives as a word rather than a code;
- whether amounts ever arrive as fractional numbers or strings;
- the values of `imageFormat` and the encoding of `preview`;
- whether a visitor is refused `payableStandingAmount` (the session check);
- whether `guarantor.externalId`, when a sign-in is answered one, stays the
  same across sign-ins, and whether `payables` lists
  one patient's accounts only (a guarantor responsible for two patients at
  a provider would put both under one patient id).

## Read-only

The GraphQL endpoint takes the portal's writes too: payments, payment
plans, stored cards and bank accounts, paperless and text-message
subscriptions, email and phone changes, insurance changes, and financing
offers through partners (Curae, CareCredit, Payzen). flywire sends none of
them:

- Every document is parsed before it is sent and must hold `query` and
  `fragment` definitions only. A `mutation` or `subscription` is exit 2.
- A query whose field or variable starts, at a camel-case boundary, with a
  word that does more than read (`validateCreditCard`, `verifyCode`,
  `setLanguage`, `checkCuraeTransactionStatus`) or names a financing
  partner is exit 2 too. GraphQL calls these queries; they validate a card
  with the processor, spend a code or call a partner.
- `flywire api GET` refuses `/graphql` and every path that names paying, a
  sign-in or sign-out, a subscription or a setting.

## Terms

Flywire's Payer Terms of Use (flywire.com/legal/terms-of-use) apply to the
portals ("the Platform"):

- Section 6.2.2: "Flywire grants you a limited, revocable,
  non-sublicensable license to access and use the Platform ... solely for
  your own personal use".
- Section 7: by using the Platform you agree not to "use any robot, spider,
  other automatic device, or manual process to monitor or copy our Platform
  without our prior written permission", nor to "use the Platform other
  than for the processing of payments to a Designated Entity".
- Section 10.2: what a patient reads there "may be privileged,
  confidential, and/or protected health information" and "is intended for
  the sole use of the patient or authorized party".

flywire reads only the signed-in patient's own account, one request at a
time, 750 ms apart, and never pays, changes a setting or sends a message.
Whoever runs it decides whether that is a use the terms allow.

## Traps

- A `/graphql` request without `source: patient-client` is answered HTTP 400
  `"no source found"`, which looks like a signed-out session; it is the
  missing header.
- A payment's `status` is a code, not a word: the app's payment history
  names them `{paid: 0, scheduled: 1, cancelled: 2}` (*bundle*), as a
  string or a number. flywire reads 0 as settled, 1 as scheduled and 2 as
  failed; any other code is unconfirmed.
- `payables` is answered `"failed to get payables"` (a GraphQL error, no
  data) unless the operation is named `payables` and the selection holds
  `paymentPlan`; the same fields under another operation name, or without
  `paymentPlan`, fail. For an account on a plan, `paymentPlan` must also
  hold `billIds`: `{ id }`, alone or with any other field, fails the same
  way, and takes every reader with it. `payableStandingAmount` has none of
  these conditions.
- A plan's installments are in neither `previousPayments` nor the account's
  `scheduledPayments`, which is empty while a plan is running. They are only in
  `paymentPlan`, which names the next one and the last one and counts the rest.
  flywire lists as many as `leftInstallmentsCount` says. The ones between get a
  monthly day only when counting months from the next ends on the last one's day,
  and the regular amount only when all of them add up to `balanceRemaining`;
  otherwise the field is null.
- An account's `standingAmount` and a bill's `amountDue` stay the whole amount
  owed while a plan runs. The plan's own `standingAmount` is what is due on the
  plan now, 0 in good standing, and flywire does not read it.
- A guest sign-in may be answered `guarantor: { externalId: null }`, so the
  patient id falls back to the account number.

- The "Verify Email Address" email links to
  `/providers/<provider id>/subscriptions/go_paperless?activation_token=...`:
  following it enrolls the address in paperless billing. The unsubscribe
  link changes email settings too. flywire's `api` refuses both paths.
- The provider id in those links (`cn_<something>`) is not the portal's
  subdomain; `--provider` takes the subdomain.
- `/app/bills/logout` is a route of the app that signs out; a `GET` of it
  ends the session. `api` refuses it.
- Payment receipt emails show a transaction id, the amount, the card's
  last four and the remaining balance; they are not statements.
