# Fixtures

Everything here is synthetic. No file is a capture of a real portal's
answer: each is shaped from the Flywire portal app's JavaScript (the
queries' fields and nesting, `docs/api.md`), with dummy values in them
(`exampleclinic`, `ACCT-0000001`, `BILL-0000001`, invented amounts and
days). The odd-cent amounts, second-precision timestamps, mixed time
zones, card brands and statement dates are invented on purpose, so the
tests exercise the parsing of each form; the second account's bills,
payments and statements were written by an agent given only `docs/api.md`
and no real answer.

`graphql/` holds the answers to the readers' GraphQL queries, one file per
operation: `<operationName>.json`, or `<operationName>.<id>.json` for the
answer to one id (`id`, `statementId` or the first of `payableIds` in the
variables). `signedOut.json`, `error.json`, `noAnswer.json` (the list or
the bill `null`, with no error) and `noGuarantor.json` (`payables` with
`guarantor.externalId` null) are the error answers the tests and `make
dogfood` put in place of a fixture. `withPlans.json` is `payables` with each
account on a payment plan; the plans were written by an agent given only the
fields' contract and no real answer.

Where the JavaScript does not say what a value looks like (a bill's
`status`, `imageFormat`), the fixtures use a plausible value; `docs/api.md`
lists each of them under "Not yet observed". A payment's `status` is a code
in the portal (`0` paid, `1` scheduled, `2` cancelled); the
`previousPayments` fixtures use words to exercise the word rules.
When a signed-in answer is first seen, its shape (never its values) is
what these files should be checked against.

`written-by-v0.1.1.json` is a config, a vault (its files in base64) and the
vault's key, written by flywire v0.1.1's own code with dummy values: two
profiles, each with a session. The key was made for this file.
