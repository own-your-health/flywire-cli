# flywire

Unofficial; not affiliated with or endorsed by Flywire, Simplee or any
provider whose portal it reads.

`flywire` is a read-only command line for a patient's own medical bills on
a Flywire patient portal, the billing site many US hospitals and health
systems send their statements from (`https://<provider>.simpleepay.com`,
emails from an `hc.flywire.com` address). It signs in as you, reads what the
portal shows you, and prints it or writes it as FHIR R4 for a personal
medical-records store (`records-stream/v1`, the `health-records/v1` profile
of [medical-common](https://github.com/own-your-health/medical-common), read by
`medrec import --from flywire`). It never pays, schedules or cancels a
payment, sets up a payment plan, stores a card, changes a setting, or
sends a message.

Status: sign-in, `api` and the bill commands (`patients`, `accounts`,
`bills`, `payments`, `documents`, `records export`) work against synthetic
answers shaped from the portal app's own JavaScript. They have not yet read
a signed-in portal; `docs/api.md` lists what the first sign-in has to
confirm.

## Who it is for

Anyone whose hospital statement or billing email links to an address on
`simpleepay.com`. Its first part is the provider's portal name: for
`https://exampleclinic.simpleepay.com/app/login` it is `exampleclinic`.

No developer registration is needed. Flywire publishes no patient API and
no developer program, so there is no app to register and no key to
request: `flywire` sends the same queries the portal's own page sends once
you are signed in (`docs/api.md`).

Portals on Flywire's other platform, OnPlan (`myonplanhealth.com`), are not
read.

## Install

```sh
cargo install --git https://github.com/own-your-health/flywire-cli --locked
# or download a release, flywire-<target>.tar.gz (macOS Apple Silicon or
# Intel, Linux x86_64), put `flywire` on your PATH; later: flywire self-update
```

It needs Google Chrome for the sign-in (`FLYWIRE_CHROME` names another
Chromium-based browser), and the macOS keychain or, on Linux, a Secret
Service keyring such as GNOME Keyring for the stored session.

## Quick start

```sh
flywire profiles add me                       # one profile per patient account
flywire auth login --browser --provider exampleclinic --profile me
flywire auth status --profile me
flywire accounts list --profile me
flywire bills list --open --profile me
flywire bills show <BILL-ID> --profile me
flywire documents download --all -o statements --profile me
flywire patients list --profile me             # the patient id medrec takes
medrec --profile <FOLDER> import --from flywire --from-profile me --patient <ID>
```

Every command that reads the site or uses its sign-in takes `--profile
<NAME>`, before or after the command. Without it the command is exit 2 and
lists the configured profiles, before the keychain is read or a request made.
There is no default, no environment variable names one, and a lone profile is
never picked. `--json` on every command
prints
one schema-tagged document.

## What needs a person

`auth login --browser --provider <PROVIDER>` opens Chrome on the portal's
sign-in page, in a browser profile kept for that `flywire` profile, and
waits up to 10 minutes. On the portal's own page you enter what your
statement asks for:

1. the account number (some providers call it the patient reference
   number);
2. the patient's date of birth;
3. for some providers, a ZIP code, the last four digits of an SSN or a
   last name;

then tick the terms box and sign in. `flywire` never sees what you type.
Once the portal shows you signed in, it reads the session's cookies,
checks them with one read, stores them encrypted (`SECURITY.md`) and closes
the window.

How long a sign-in lasts has not been measured yet. When the portal has
ended it, a read exits 3 and prints the command that signs in again:
`flywire auth login --browser --provider <PROVIDER> --profile <NAME> --overwrite`.

## Commands

| Command | Output |
|---|---|
| `profiles list\|add\|rename\|remove\|leftovers` | `profile-list/v1`, `profile-change/v1`, `profile-leftovers/v1`, `profile-leftover-removed/v1` |
| `auth login --browser --provider <P>`, `auth status\|logout` | `auth-login/v1`, `auth-status/v1`, `auth-logout/v1` |
| `auth reset [--force]` | `auth-reset/v1`, the family's: `entries_removed`, and `sessions_removed`, the same count, deprecated: it goes at the next minor version; `ended_at_provider: false`, since the portal is not told; `remedy`, the command that signs in again. No profile |
| `auth key [--no-dialog\|--wait <SECONDS>]` | `auth-key/v1`: reads the vault's key past every cache and says whether macOS asked. No profile. Run it once at the screen after an install or an update and choose Always Allow |
| `patients list` | `patient-list/v1`: the patient the sign-in is, with the id `records export --patient` takes |
| `accounts list` | `account-list/v1`: each account's number, provider, what is owed, bills and open bills |
| `bills list [--open] [--account <ID>] [--since\|--until <DAY>] [--limit <N>]` | `bill-list/v1`: newest service first, open and closed |
| `bills show <ID>` | `bill/v1`: the bill's totals (billed, insurance paid and adjusted, patient paid, owed), the plans that covered it and its charges with their CPT or revenue codes |
| `payments list [--account <ID>] [--since\|--until <DAY>]` | `payment-list/v2`: amount, date, method, status and where each stands: settled, scheduled, pending, failed or unconfirmed; a payment counts as paid only on a status that says so. A payment plan's installments still to come are listed too, as scheduled, or unconfirmed once their day has passed and the portal still counts them, with the plan's id in `plan` and who named the day in `date_source` (both null for a payment) |
| `plans list [--account <ID>]` | `payment-plan-list/v1`: each account's payment plan: status, what is left, what was missed, and the installments still to come with their days and amounts; `date_source` says whether the portal names a day or flywire worked it out. A plan that does not read is exit 5 here and in `payments list`; every other read works, and `records export` skips it |
| `documents list` | `document-list/v1`: past statements with a file |
| `documents download <ID>\|--all -o <DIR>` | `document-download/v1`, `document-download-batch/v1`: the statement's file, owner-only; `-o -` writes it to stdout |
| `records export (--ndjson\|-o <DIR>) [--patient <ID>] [--org <ORG>] [--since <DAY>]` | `records-stream/v1`: FHIR R4 Invoices with their charges, payments, payment plans and statements (`docs/fhir.md`); `-o` writes `DIR/records.ndjson`, against a test's server only |
| `api POST /graphql --data '{"query": "query ..."}'` | the portal's answer, as it came; queries only |
| `api GET <PATH>` | a path on the portal, as it came |
| `info` | `cli-info/v1` |

| Exit code | When |
| --- | --- |
| 0 | ok |
| 1 | other errors. From the keychain: the vault's key is lost (`flywire auth reset`), what is stored does not read (`flywire auth logout`), or the key was not given at a terminal: its dialog was denied there, or the keychain is locked; nothing is lost, so run the command again and allow it. While the dialog is open the command waits |
| 2 | usage (a mutation or a refused query included) |
| 3 | signed out: sign in again. Also the vault's key not given with nobody to answer: a read without a terminal that waited 60 seconds for its dialog (`FLYWIRE_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none; do not run it again at once, since each run raises another dialog: answer it, or run `flywire auth key` at the screen), `profiles leftovers` with `--no-dialog` or `--wait`, and `auth key` whenever it did not get the key (a denied dialog, `--no-dialog` when one is needed, `--wait` ran out) |
| 4 | not found |
| 5 | The portal or the network failed; the keychain is out of reach (`error.reason` is `keychain_unreachable`: the process outlived its login session, or runs with another HOME); or another flywire held the session lock for too long. After that last one `auth logout` has deleted the session: run it again to finish |
| 6 | a destructive command (`auth reset`, `profiles remove`, `profiles leftovers --remove`) without a terminal to ask on and without `--force` |

A key that was not given has `error.reason` `key_not_read`, whatever the exit
code: exit 1 at a terminal, exit 3 without one past its wait, and exit 3 from
`auth key` always (cli-common's `auth key` contract, DESIGN.md §1.4). A script
that must tell "allow the keychain's dialog" from "sign in again" reads
`error.reason`.

`records export --ndjson` that fails before its stream begins prints the error
line, then its `--json` error document as the last line of stderr, so medrec
reads why; stdout stays empty. `--ndjson` with `--json` is refused (exit 2),
with its document on stdout as `--json` asks, since no stream begins.

## Profiles

A storage name is a profile's own and never changes: the name the profile was
added with, or for one added since `profiles rename` came, that name and 16
random hex digits (`storage_name` in the config). So a profile removed and
added again, or a config made anew, starts signed out.

`profiles leftovers` lists what is kept that no profile in this config has, and
`--remove <STORAGE_NAME>` deletes one after asking. Another `--config` of yours
may still use a listed one.

`medrec refresh` finds a source's login by the profile's name. After a rename,
bind the source again: `medrec --profile <FOLDER> refresh add --source <ID>
--provider-profile <NEW NAME>`.

The id `patients list` gives the patient comes from the portal, the account and
the name the profile was added with, and a records store such as medrec files
the records under it. A rename leaves it as it is. For a profile that was
renamed, only its config entry tells that first name: once the profile is
removed, or the config is lost, adding it under its present name gives the
patient another id, and the records another patient. To get the first id
again, add the profile under the first name, sign in, and rename it. When
another profile has the first name by then, give that one another name before,
and its own back after. `profiles remove` says which it is when the two names
differ.

`auth logout` removes the session, then the browser profile. `profiles remove`
starts with the browser profile and, while Chrome is open on it, removes
nothing. `auth reset` removes the sessions of every `--config`: they share one
vault. The portal is not told of a removal.

### Upgrading to 0.3.0

Nothing to do for sign-ins. Scripts change where they relied on one of these:

- `auth-reset/v1` counts what went as `entries_removed`, with
  `ended_at_provider: false` and a `remedy`. `sessions_removed`, the same count,
  is still there and deprecated: it goes at the next minor version.
- A command that nobody watches no longer waits for ever for the keychain:
  without a terminal it ends after 60 seconds with exit 3 (`key_not_read`).
  `FLYWIRE_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none. At a terminal
  nothing changes.
- A missing, unknown or malformed `--profile` has a reason in the JSON error:
  `profile_required`, `profile_unknown`, `profile_invalid`. Exit 2, as before.
- `records export --ndjson` without `--json` that fails before its stream begins
  ends stderr with its error document.
- New: `auth key`.

Going back to 0.2.0 needs nothing: the config and the vault are as 0.2.0 left
them.

### Upgrading to 0.2.0

Nothing to do for sign-ins: the profiles you have keep their names,
sessions, browser profiles and settings. Scripts change where they relied on one of these:

- `FLYWIRE_PROFILE` is not read. Pass `--profile`.
- `profiles add` and `profiles remove` print `profile-change/v1`.
- `profiles add` of a configured profile is exit 2 (it was 0), and `profiles
  remove` of one that is not is exit 2 (it was 4). A setup step that may run
  twice checks `profiles list --json` first.
- A keychain that is out of reach (the process outlived its login session, or
  runs with another HOME) is exit 5 (it was 1), with `error.reason`
  `keychain_unreachable`. A vault key that was not given is exit 1 as before,
  now with `error.reason` `key_not_read`.

Going back to v0.1.1 works until a profile is added or renamed. After that
v0.1.1 refuses the config (exit 1, "was written by a newer version") and
changes nothing. Before going back, remove each profile added since and rename
each renamed one back, with this release. A profile removed for this is added
and signed in again there.

## Flywire's terms and automated access

Flywire's Payer Terms of Use cover the portals. They license their use
"solely for your own personal use" (section 6.2.2), and in section 7 you
agree not to "use any robot, spider, other automatic device, or manual
process to monitor or copy our Platform without our prior written
permission", nor to "use the Platform other than for the processing of
payments to a Designated Entity". `flywire` reads only what your own
sign-in shows you, one request at a time and spaced apart, and never
writes anything; you sign in yourself, in Chrome. Whether that suits you
under those terms is your call; Flywire could change the portal at any
time.

## Privacy

Bills stay on your machine: `flywire` prints them or pipes them to your own
records store, and contacts no server but your provider's portal (and
GitHub for `self-update`). The repository holds no personal data; its
fixtures are synthetic.

## License

Copyright (C) 2026 piekstra. Licensed under the GNU Affero General Public License, version 3 only (AGPL-3.0-only); see LICENSE.
