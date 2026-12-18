//! The reader commands: what `patients`, `accounts`, `bills`, `payments`
//! and `documents` print, and the `records export` stream. Each reads
//! through a [`Site`] and returns its document, so `app` prints it and the
//! tests check it in-process against a loopback server.
//!
//! One sign-in is one patient at one provider: the portal's guest sign-in
//! takes the patient's account number and date of birth. The organization's
//! id is the provider. The patient's is the provider with a hash of the
//! profile and the smallest guarantor id the accounts name, so it holds
//! while accounts come and go and across sign-ins to the profile, and a
//! profile reused for another person's accounts gets another id rather than
//! merging two people's records. When the accounts name no guarantor, the
//! smallest account number keys it instead, and the id changes when that
//! account drops out or a smaller one appears. The id is a stable key, not
//! a secret: a hash of a short number can be reversed by trying numbers.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use pk_cli_core::private_file::{self, Replace};
use pk_cli_core::{CliError, RangeArgs};
use pk_cli_documents::{Document, DownloadBatch, SavedDocument, SkippedDocument};
use pk_med_records::bill::plan;
use pk_med_records::dto::{kind, method, relationship};
use pk_med_records::stream::skip;
use pk_med_records::{Finished, Header, Organization, PatientContext, RawResource, RecordsWriter, Skip, Source};
use serde_json::{json, Value};

use crate::bill::{self, id_of, Cents, Mapper};
use crate::cli::{DownloadArgs, BIN};
use crate::portal::{now_rfc3339, Site};
use crate::reads::{self, Installment, PortalAccount, PortalBill, PortalPlan, PortalStatement, Settlement};

/// `meta.source` on every resource flywire maps.
pub const META_SOURCE: &str = "flywire:site";
pub const TAG_SYSTEM: &str = "https://github.com/piekstra/flywire-cli/fhir/tag";
pub const TAG_MAPPED: &str = "mapped-from-patient-portal";
const TAG_DISPLAY: &str = "Mapped by flywire from a Flywire patient portal";

/// What one sign-in shows, read once: the accounts and who the resources
/// are about.
pub struct Book {
    pub accounts: Vec<PortalAccount>,
    /// The resources' ids; `patient_id` is set only by [`patient_book`].
    pub mapper: Mapper,
}

/// The accounts, and the ids the resources carry but the patient's.
pub fn book(site: &Site) -> Result<Book, CliError> {
    let mut accounts = site.accounts()?;
    accounts.iter_mut().for_each(settle_by_standing);
    let provider = site.provider().as_str().to_string();
    let organization_name = accounts
        .iter()
        .find_map(|a| a.payee.clone())
        .unwrap_or_else(|| provider.clone());
    Ok(Book {
        accounts,
        mapper: Mapper {
            cli: BIN.into(),
            meta_source: META_SOURCE.into(),
            tag_system: TAG_SYSTEM.into(),
            tag_code: TAG_MAPPED.into(),
            tag_display: TAG_DISPLAY.into(),
            patient_id: String::new(),
            organization_id: id_of("org", &provider),
            organization_name,
        },
    })
}

/// `amountDue` is optional, and nothing else in a bill's row says what is
/// owed on it. When the bills that give one (voided ones left out) add up to
/// the account's `standingAmount`, they account for all that is owed, and
/// each bill that gives none is owed 0. Otherwise what is owed on those is
/// not known, and is left unsaid.
fn settle_by_standing(a: &mut PortalAccount) {
    let said: i64 = a
        .bills
        .iter()
        .filter(|b| !b.is_voided())
        .filter_map(|b| b.amount_due)
        .map(|c| c.0)
        .sum();
    if a.standing != Some(Cents(said)) {
        return;
    }
    for b in a.bills.iter_mut().filter(|b| b.is_unsaid()) {
        b.amount_due = Some(Cents(0));
    }
}

/// How many of an account's bills do not say what is owed on them.
fn unsaid(a: &PortalAccount) -> usize {
    a.bills.iter().filter(|b| b.is_unsaid()).count()
}

/// A warning for an account with bills that do not say what is owed on them.
fn warn_unsaid(site: &Site, a: &PortalAccount) {
    let n = unsaid(a);
    if n > 0 {
        site.warn(format!(
            "{n} bill(s) do not say what is owed on them, and what their account shows owed does not settle it"
        ));
    }
}

/// FNV-1a, 64-bit: a stable hash with no dependency, for ids only.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// [`book`] with the patient's id, for `patients list` and `records
/// export`. A sign-in with no accounts is exit 4. The id hashes the
/// provider, the name the profile was added with and the smallest guarantor id the accounts name;
/// when they name none (the portal answers `guarantor: null` for some
/// sign-ins), the smallest account number, which the sign-in itself is
/// made with. Neither is printed as such, but the id is no secret (see the
/// module doc).
pub fn patient_book(site: &Site) -> Result<Book, CliError> {
    let mut book = book(site)?;
    if book.accounts.is_empty() {
        return Err(CliError::NotFound("the sign-in shows no accounts".into())
            .with_remedy(format!("`{BIN} accounts list --profile <NAME>` shows what it reads")));
    }
    let guarantor = book.accounts.iter().filter_map(|a| a.guarantor.as_deref()).min();
    let key = match guarantor {
        Some(g) => g.to_string(),
        None => {
            let number = book
                .accounts
                .iter()
                .map(|a| a.number.as_str())
                .min()
                .unwrap_or_default();
            format!("account:{number}")
        }
    };
    let provider = site.provider().as_str();
    let key = format!("{provider}\n{}\n{key}", site.added_as());
    book.mapper.patient_id = id_of("patient", &format!("{provider}-{:016x}", fnv1a(key.as_bytes())));
    Ok(book)
}

impl Book {
    /// The accounts `--account` names (its portal id or its number), or
    /// every one. An unknown one is exit 4.
    pub fn select(&self, account: Option<&str>) -> Result<Vec<&PortalAccount>, CliError> {
        let Some(want) = account.map(str::trim).filter(|a| !a.is_empty()) else {
            return Ok(self.accounts.iter().collect());
        };
        let found: Vec<&PortalAccount> = self
            .accounts
            .iter()
            .filter(|a| a.id == want || a.number == want)
            .collect();
        if found.is_empty() {
            return Err(CliError::NotFound(format!("no account `{want}` at this sign-in"))
                .with_remedy(format!("`{BIN} accounts list --profile <NAME>` lists them")));
        }
        Ok(found)
    }

    fn provider(&self) -> bill::Provider {
        bill::Provider {
            id: self.mapper.organization_id.clone(),
            name: self.mapper.organization_name.clone(),
        }
    }

    /// The patient a sign-in is. `name` is never in the stream.
    pub fn context(&self) -> PatientContext {
        PatientContext {
            id: self.mapper.patient_id.clone(),
            organization: self.mapper.organization_id.clone(),
            label: None,
            relationship: Some(relationship::SELF.into()),
            kind: Some(kind::PATIENT.into()),
            member_role: None,
            fhir_user: None,
            name: None,
            session: None,
        }
    }
}

fn money(c: Option<Cents>) -> Value {
    c.map_or(Value::Null, |c| c.decimal().into())
}

/// A day given as `YYYY-MM-DD` (or unpadded, `2026-1-5`) as `YYYY-MM-DD`,
/// so it compares with the portal's days as text.
fn iso_day(s: &str) -> Result<String, CliError> {
    let (y, m, d) = pk_cli_core::dates::parse_iso(s.trim())?;
    Ok(format!("{y:04}-{m:02}-{d:02}"))
}

/// The range with its days padded (`RangeArgs::validate` has checked them).
fn padded(range: &RangeArgs) -> Result<RangeArgs, CliError> {
    Ok(RangeArgs {
        since: range.since.as_deref().map(iso_day).transpose()?,
        until: range.until.as_deref().map(iso_day).transpose()?,
        ..range.clone()
    })
}

/// Whether `date` is in the range: an undated row is in it only when the
/// range is open.
fn in_range(date: Option<&str>, range: &RangeArgs) -> bool {
    match date {
        Some(d) => range.since.as_deref().is_none_or(|s| d >= s) && range.until.as_deref().is_none_or(|u| d <= u),
        None => range.since.is_none() && range.until.is_none(),
    }
}

fn limited(mut items: Vec<Value>, range: &RangeArgs) -> Vec<Value> {
    if let Some(n) = range.limit {
        items.truncate(n as usize);
    }
    items
}

fn list(record: &str, items: Vec<Value>) -> Value {
    json!({ "schema": format!("{record}-list/v1"), "items": items })
}

// ------------------------------------------------------------- patients

/// `patients list` (patient-list/v1): the one patient a sign-in is.
pub fn patients(site: &Site) -> Result<Value, CliError> {
    let book = patient_book(site)?;
    serde_json::to_value(pk_med_records::patient_list(vec![book.context()]))
        .map_err(|e| CliError::Other(format!("serializing: {e}")))
}

// ------------------------------------------------------------- accounts

/// `accounts list` (account-list/v1). What is owed on an account is the
/// portal's own total, which a bill that does not say leaves as it is.
pub fn accounts_list(site: &Site) -> Result<Value, CliError> {
    let book = book(site)?;
    book.accounts.iter().for_each(|a| warn_unsaid(site, a));
    let items = book
        .accounts
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "number": a.number,
                "provider": book.mapper.organization_name,
                "owes": money(a.standing),
                "pending_insurance": money(reads::account(a, &book.provider()).insurance_pending),
                "bills": a.bills.len(),
                "open_bills": a.bills.iter().filter(|b| b.is_open()).count(),
            })
        })
        .collect();
    Ok(list("account", items))
}

pub const ACCOUNT_COLUMNS: &[&str] = &["id", "number", "provider", "owes", "bills", "open_bills"];

// ---------------------------------------------------------------- bills

fn bill_row(a: &PortalAccount, b: &PortalBill) -> Value {
    json!({
        "id": b.id,
        "account": a.number,
        "date": b.date,
        "description": b.name,
        "owes": money(b.amount_due),
        "pending_insurance": money(b.pending_insurance),
        "status": b.status,
        "claim": b.claim,
        "visit_type": b.visit_type,
        "open": b.is_open(),
    })
}

/// `bills list` (bill-list/v1): newest service first.
pub fn bills_list(site: &Site, account: Option<&str>, open: bool, range: &RangeArgs) -> Result<Value, CliError> {
    let range = &padded(range)?;
    let book = book(site)?;
    let accounts = book.select(account)?;
    accounts.iter().for_each(|a| warn_unsaid(site, a));
    let mut rows: Vec<(&PortalAccount, &PortalBill)> = accounts
        .into_iter()
        .flat_map(|a| a.bills.iter().map(move |b| (a, b)))
        .filter(|(_, b)| !open || b.is_open())
        .filter(|(_, b)| in_range(b.date.as_deref(), range))
        .collect();
    rows.sort_by(|x, y| y.1.date.cmp(&x.1.date).then_with(|| x.1.id.cmp(&y.1.id)));
    let items = rows.into_iter().map(|(a, b)| bill_row(a, b)).collect();
    Ok(list("bill", limited(items, range)))
}

pub const BILL_COLUMNS: &[&str] = &["id", "date", "account", "description", "owes", "status"];

/// `bills show <ID>` (bill/v1): the bill's page, its totals and charges.
pub fn bill_show(site: &Site, id: &str, account: Option<&str>) -> Result<Value, CliError> {
    let book = book(site)?;
    let id = id.trim();
    let Some((a, b)) = book
        .select(account)?
        .into_iter()
        .find_map(|a| a.bills.iter().find(|b| b.id == id).map(|b| (a, b)))
    else {
        return Err(CliError::NotFound(format!("no bill `{id}` at this sign-in"))
            .with_remedy(format!("`{BIN} bills list --profile <NAME>` lists them")));
    };
    let d = site.bill_detail(&b.id)?;
    if b.is_unsaid() {
        warn_unsaid(site, a);
    }
    let mut v = json!({ "schema": "bill/v1" });
    if let (Some(doc), Value::Object(row)) = (v.as_object_mut(), bill_row(a, b)) {
        doc.extend(row);
    }
    v["visit_number"] = json!(d.visit_number);
    v["totals"] = json!({
        "billed": money(d.billed),
        "insurance_paid": money(d.insurance_paid),
        "insurance_adjustments": money(d.insurance_adjustments),
        "patient_paid": money(d.patient_payments),
        "patient_adjustments": money(d.patient_adjustments),
        "pending_insurance": money(d.pending_insurance),
        "insurance_responsibility": money(d.insurance_responsibility),
        "owes": money(b.amount_due),
    });
    v["plans"] = d
        .coverages
        .iter()
        .map(|c| json!({ "priority": c.priority, "insurance": c.insurance_name, "payer": c.payer, "plan": c.plan }))
        .collect::<Vec<_>>()
        .into();
    v["charges"] = d
        .charges
        .iter()
        .map(|c| {
            let (system, code, display) = match (&c.cpt, &c.revenue) {
                (Some((code, d)), _) => (Some("cpt"), Some(code.clone()), d.clone()),
                (None, Some((code, d))) => (Some("revenue"), Some(code.clone()), d.clone()),
                (None, None) => (None, None, None),
            };
            json!({
                "date": c.date,
                "description": c.description,
                "code": code,
                "code_system": system,
                "code_display": display,
                "amount": money(c.amount),
            })
        })
        .collect::<Vec<_>>()
        .into();
    Ok(v)
}

pub const CHARGE_COLUMNS: &[&str] = &["date", "code", "description", "amount"];

// ------------------------------------------------------------- payments

/// The local day, which a payment cannot have settled after.
fn today() -> String {
    pk_cli_core::dates::fmt_iso(pk_cli_core::dates::today_local())
}

/// Where an installment still to come stands on `today`: `scheduled`, or
/// `unconfirmed` once its day has passed and the portal still counts it.
fn installment_state(i: &Installment, today: &str) -> Settlement {
    match i.date.as_deref() {
        Some(d) if d < today => Settlement::Unconfirmed,
        _ => Settlement::Scheduled,
    }
}

/// Who says an installment's day: the portal, flywire's month count, or nobody.
fn date_source(i: &Installment) -> Option<&'static str> {
    i.date.as_ref().map(|_| if i.derived { "derived" } else { "portal" })
}

/// `payments list` (payment-list/v2): newest first, with where each stands:
/// `settled` only when the portal's status says the money moved, `scheduled`
/// for a date after today too, `pending`, `failed`, or `unconfirmed`. A payment
/// plan's installments still to come are rows too, with the plan's id in
/// `plan`, unless the portal's own list holds that payment already.
pub fn payments_list(site: &Site, account: Option<&str>, range: &RangeArgs) -> Result<Value, CliError> {
    let range = &padded(range)?;
    let book = book(site)?;
    let today = today();
    let mut rows: Vec<(Option<String>, Value)> = Vec::new();
    for a in book.select(account)? {
        let payments = site.payments(a)?;
        let installments = a.plan()?.into_iter().flat_map(|plan| {
            let listed = |i: &Installment| {
                payments.iter().any(|p| {
                    i.date.is_some()
                        && p.date == i.date
                        && p.amount == i.amount
                        && p.settlement(&today) != Settlement::Failed
                })
            };
            plan.installments()
                .into_iter()
                .filter(move |i| !listed(i))
                .map(|i| (plan.id.clone(), i))
        });
        for (plan, i) in installments {
            let v = json!({
                "account": a.number,
                "date": i.date,
                "amount": money(i.amount),
                "method": null,
                "status": null,
                "settled": false,
                "state": installment_state(&i, &today).as_str(),
                "plan": plan,
                "date_source": date_source(&i),
            });
            rows.push((i.date, v));
        }
        for p in &payments {
            let v = json!({
                "account": p.account,
                "date": p.date,
                "amount": money(p.amount),
                "method": p.method,
                "status": p.status,
                "settled": p.is_settled(&today),
                "state": p.settlement(&today).as_str(),
                "plan": null,
                "date_source": null,
            });
            rows.push((p.date.clone(), v));
        }
    }
    rows.retain(|(date, _)| in_range(date.as_deref(), range));
    rows.sort_by(|x, y| y.0.cmp(&x.0));
    let items = rows.into_iter().map(|(_, v)| v).collect();
    // v2: `settled` is true only for the settled state, and `state` is new.
    let mut v = list("payment", limited(items, range));
    v["schema"] = "payment-list/v2".into();
    Ok(v)
}

pub const PAYMENT_COLUMNS: &[&str] = &["date", "account", "amount", "method", "status", "settled", "state"];

// ---------------------------------------------------------------- plans

fn plan_row(a: &PortalAccount, p: &PortalPlan, today: &str) -> Value {
    json!({
        "id": p.id,
        "account": a.number,
        "bills": p.bills,
        "type": p.kind,
        "status": p.status,
        "remaining": money(p.remaining),
        "start": p.start,
        "installments_total": p.total_count,
        "installments_left": p.left_count,
        "missed": { "count": p.missed_count, "amount": money(p.missed_amount) },
        "installments": p.installments().iter().map(|i| json!({
            "date": i.date,
            "amount": money(i.amount),
            "state": installment_state(i, today).as_str(),
            "date_source": date_source(i),
        })).collect::<Vec<_>>(),
    })
}

/// `plans list` (payment-plan-list/v1): each account's payment plan, what is
/// left on it and the installments still to come, soonest first.
pub fn plans_list(site: &Site, account: Option<&str>) -> Result<Value, CliError> {
    let book = book(site)?;
    let today = today();
    let mut items = Vec::new();
    for a in book.select(account)? {
        items.extend(a.plan()?.map(|p| plan_row(a, p, &today)));
    }
    Ok(list("payment-plan", items))
}

pub const PLAN_COLUMNS: &[&str] = &["account", "status", "type", "remaining", "installments_left"];
pub const INSTALLMENT_COLUMNS: &[&str] = &["account", "date", "amount", "state"];

// ------------------------------------------------------------ documents

/// A statement as a listed document: its id is the `DocumentReference.id`
/// `records export` writes for it.
fn document_of(book: &Book, s: &PortalStatement) -> Document {
    let mut d = Document::new(
        book.mapper.statement_id(&s.account, &s.id),
        match &s.date {
            Some(date) => format!("Statement {date}"),
            None => "Statement".to_string(),
        },
    );
    d.date = s.date.clone();
    d.category = Some("statement".into());
    d
}

/// The statements a sign-in can view, newest first, with their documents.
pub fn documents(
    site: &Site,
    account: Option<&str>,
    range: &RangeArgs,
) -> Result<(Book, Vec<(Document, PortalStatement)>), CliError> {
    let range = &padded(range)?;
    let book = book(site)?;
    let mut found = Vec::new();
    for a in book.select(account)? {
        for s in site.statements(a)? {
            if s.is_viewable() && in_range(s.date.as_deref(), range) {
                found.push(s);
            }
        }
    }
    found.sort_by(|x, y| y.date.cmp(&x.date).then_with(|| x.id.cmp(&y.id)));
    if let Some(n) = range.limit {
        found.truncate(n as usize);
    }
    let docs = found.into_iter().map(|s| (document_of(&book, &s), s)).collect();
    Ok((book, docs))
}

/// The statement a `documents download` id names: a `documents list` id,
/// or the portal's own statement id.
pub fn find_document(docs: &[(Document, PortalStatement)], id: &str) -> Result<(Document, PortalStatement), CliError> {
    let id = id.trim();
    docs.iter()
        .find(|(d, s)| d.id == id || s.id == id)
        .cloned()
        .ok_or_else(|| {
            CliError::NotFound(format!("no statement `{id}` at this sign-in"))
                .with_remedy(format!("`{BIN} documents list --profile <NAME>` lists them"))
        })
}

/// The file name a statement is saved under: its date, the provider, and
/// the portal's id, each made path-safe.
pub fn file_name(book: &Book, s: &PortalStatement, ext: &str) -> String {
    use pk_cli_documents::fs_safe;
    format!(
        "{}_{}-statement_{}.{}",
        fs_safe(s.date.as_deref().unwrap_or("undated")),
        fs_safe(book.mapper.organization_id.trim_start_matches("org-")),
        fs_safe(&s.id),
        fs_safe(ext)
    )
}

/// What `documents download` did.
#[derive(Debug)]
pub enum Downloaded {
    /// `-o -`: the file, for stdout.
    Stdout(Vec<u8>),
    /// One statement saved; `as_sent` when its format was not recognized.
    One { saved: SavedDocument, as_sent: bool },
    /// `--all`, with the names saved as sent.
    Batch { batch: DownloadBatch, as_sent: Vec<String> },
}

/// Write `bytes` to `path`, owner-only: an existing file only with
/// `overwrite`, replaced by rename so a failed write leaves the old file.
fn write_private(path: &Path, bytes: &[u8], overwrite: bool) -> Result<(), CliError> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(CliError::Usage(format!("{} is a directory", path.display())));
    }
    let replace = if overwrite { Replace::Always } else { Replace::Never };
    private_file::write(path, bytes, replace).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            CliError::Usage(format!("{} exists; pass --overwrite to replace it", path.display()))
        } else {
            CliError::Other(format!("writing {}: {e}", path.display()))
        }
    })
}

fn same_content(path: &Path, bytes: &[u8]) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
        && std::fs::read(path).is_ok_and(|b| b == bytes)
}

/// `documents download`: one statement, or every listed one with --all.
/// Under --all a file already at a statement's name is skipped (`exists`)
/// unless --overwrite; for one statement it is exit 2.
pub fn download(site: &Site, args: &DownloadArgs) -> Result<Downloaded, CliError> {
    let (book, docs) = documents(site, args.account.account.as_deref(), &args.range)?;
    if args.all {
        let dir = args.output.clone().unwrap_or_else(|| PathBuf::from("."));
        private_file::create_dir_all(&dir).map_err(|e| CliError::Other(format!("creating {}: {e}", dir.display())))?;
        let (mut saved, mut skipped, mut as_sent) = (Vec::new(), Vec::new(), Vec::new());
        for (doc, s) in &docs {
            let file = match site.statement_file(&s.id) {
                Ok(f) => f,
                // A session that ended stops the batch: every later read fails too.
                Err(e) if e.exit_code() == 3 => return Err(e),
                Err(e) => {
                    let code = if e.exit_code() == 4 {
                        pk_cli_documents::SKIP_NO_FILE
                    } else {
                        pk_cli_documents::SKIP_UPSTREAM
                    };
                    skipped.push(SkippedDocument::new(doc.id.clone(), e.message()).with_code(code));
                    continue;
                }
            };
            let name = file_name(&book, s, file.extension());
            let path = dir.join(&name);
            if !args.overwrite && std::fs::symlink_metadata(&path).is_ok() {
                let reason = if same_content(&path, &file.bytes) {
                    "already saved"
                } else {
                    "another file is there; --overwrite replaces it"
                };
                skipped.push(SkippedDocument::new(doc.id.clone(), reason).with_code("exists"));
                continue;
            }
            write_private(&path, &file.bytes, args.overwrite)?;
            if file.format.is_none() {
                as_sent.push(name.clone());
            }
            let mut d = doc.clone();
            d.file = Some(name);
            saved.push(SavedDocument::from_document(
                &d,
                path.display().to_string(),
                file.bytes.len() as u64,
            ));
        }
        let batch = DownloadBatch::new(dir.display().to_string(), saved).with_skipped(skipped);
        return Ok(Downloaded::Batch { batch, as_sent });
    }
    let (doc, s) = find_document(&docs, args.id.as_deref().unwrap_or_default())?;
    let file = site.statement_file(&s.id)?;
    if args.output.as_deref().is_some_and(|p| p.as_os_str() == "-") {
        return Ok(Downloaded::Stdout(file.bytes));
    }
    let name = file_name(&book, &s, file.extension());
    let path = match args.output.as_deref() {
        Some(p) if p.is_dir() => p.join(&name),
        Some(p) => p.to_path_buf(),
        None => PathBuf::from(&name),
    };
    write_private(&path, &file.bytes, args.overwrite)?;
    let mut d = doc;
    d.file = Some(name);
    let saved = SavedDocument::from_document(&d, path.display().to_string(), file.bytes.len() as u64);
    Ok(Downloaded::One {
        saved,
        as_sent: file.format.is_none(),
    })
}

// --------------------------------------------------------------- export

fn meta(last_updated: &str) -> Value {
    json!({
        "lastUpdated": last_updated,
        "source": META_SOURCE,
        "tag": [{ "system": TAG_SYSTEM, "code": TAG_MAPPED, "display": TAG_DISPLAY }],
    })
}

/// An account's payment plan as the Contract `records export` writes
/// (medical-common DESIGN.md §1.10): what the portal states and no more, so none
/// of the installments between the next and the last, and no day or amount
/// flywire worked out. `None` without an id: no plan number and no first day.
pub fn plan_contract(m: &Mapper, a: &PortalAccount, p: &PortalPlan, last_updated: &str) -> Option<Value> {
    let stated = |d: &Option<String>| d.as_deref().and_then(plan::Day::new);
    let count = |n: Option<i64>| n.and_then(|n| u32::try_from(n).ok());
    let amount = |c: Option<Cents>| c.map(Cents::number);
    let account = m.account_id(&a.number);
    let number = p.id.clone().map(|n| (m.system("payment-plan"), n));
    let id = match (&number, stated(&p.start)) {
        (Some((system, n)), _) => plan::PlanId::from_number(system, n),
        (None, Some(start)) => plan::PlanId::from_facts(&m.patient_id, &account, &start, count(p.total_count), None),
        (None, None) => return None,
    };
    let mut out = plan::Plan::new(id, format!("Patient/{}", m.patient_id));
    out.number = number;
    // The app's other words (closed, pending, offboarding) name no one state.
    out.status = match p.status.as_deref() {
        Some("good_standing" | "delinquent" | "frozen") => Some(plan::PlanStatus::Executed),
        _ => None,
    };
    out.site_status = p.status.clone();
    out.provider = Some(format!("Organization/{}", m.organization_id));
    out.bills = p
        .bills
        .iter()
        .map(|b| format!("Invoice/{}", m.bill_id(&a.number, b)))
        .collect();
    if out.bills.is_empty() {
        out.bills = vec![format!("Account/{account}")];
    }
    out.first_date = stated(&p.start);
    out.last_date = stated(&p.last.0);
    out.automatic = p.kind.as_deref() == Some("auto");
    out.remaining = amount(p.remaining);
    out.regular = amount(p.regular);
    out.count = count(p.total_count);
    out.left = count(p.left_count);
    out.missed_count = count(p.missed_count);
    out.missed_amount = amount(p.missed_amount);
    let item = |roles: Vec<plan::Role>, date: &Option<String>, cents: Option<Cents>| {
        let mut i = plan::Installment::default();
        i.roles = roles;
        i.state = Some(plan::InstallmentState::Scheduled);
        i.date = stated(date);
        i.amount = amount(cents);
        i
    };
    let (next, last) = (&p.next, &p.last);
    let said = |(d, c): &(Option<String>, Option<Cents>)| d.is_some() || c.is_some();
    out.installments = match p.left_count {
        Some(n) if n <= 0 => Vec::new(),
        Some(1) if said(next) || said(last) => vec![item(
            vec![plan::Role::Next, plan::Role::Last],
            &next.0.clone().or_else(|| last.0.clone()),
            next.1.or(last.1),
        )],
        _ => [(plan::Role::Next, next), (plan::Role::Last, last)]
            .into_iter()
            .filter(|(_, i)| said(i))
            .map(|(role, i)| item(vec![role], &i.0, i.1))
            .collect(),
    };
    let mut v = out.contract();
    v["meta"] = meta(last_updated);
    Some(v)
}

/// The stream header for a sign-in.
pub fn header(book: &Book, origin: &str, since: Option<&str>) -> Header {
    let mut h = Header::new(
        Source::new(BIN, env!("CARGO_PKG_VERSION")),
        Organization {
            id: book.mapper.organization_id.clone(),
            name: book.mapper.organization_name.clone(),
            fhir_base: origin.to_string(),
            vendor: Some("flywire".into()),
            location: None,
            aliases: Vec::new(),
        },
        book.context(),
        now_rfc3339(),
    );
    h.method = Some(method::PORTAL.into());
    if let Some(s) = since {
        h.since = Some(s.into());
        h.since_unbounded = vec![
            "Organization".into(),
            "Patient".into(),
            "Account".into(),
            "Contract".into(),
        ];
    }
    h
}

/// `--patient` and `--org` must name this sign-in's: one sign-in is one
/// patient at one provider. Errors name the id given, never another.
fn check_ids(book: &Book, patient: Option<&str>, org: Option<&str>) -> Result<(), CliError> {
    if let Some(p) = patient.map(str::trim).filter(|p| !p.is_empty()) {
        if p != book.mapper.patient_id {
            return Err(CliError::NotFound(format!(
                "no patient `{p}` at this sign-in: a portal sign-in is one patient"
            ))
            .with_remedy(format!("`{BIN} patients list --profile <NAME>` shows its id")));
        }
    }
    if let Some(o) = org.map(str::trim).filter(|o| !o.is_empty()) {
        if o != book.mapper.organization_id {
            return Err(
                CliError::NotFound(format!("no organization `{o}` at this sign-in: it reads one provider"))
                    .with_remedy(format!("`{BIN} patients list --profile <NAME>` shows its organization")),
            );
        }
    }
    Ok(())
}

/// A bill's Invoice: the model's, with the portal's visit and claim numbers
/// as further identifiers.
fn invoice(book: &Book, b: &bill::Bill, visit: Option<&str>, claim: Option<&str>, now: &str) -> Value {
    let mut v = book.mapper.bill(b, now);
    if let Some(ids) = v.get_mut("identifier").and_then(Value::as_array_mut) {
        let system = |what: &str| format!("urn:{BIN}:{}:{what}", book.mapper.organization_id);
        if let Some(n) = visit {
            ids.push(json!({ "type": { "text": "visit" }, "system": system("visit"), "value": n }));
        }
        if let Some(n) = claim {
            ids.push(json!({ "type": { "text": "claim" }, "system": system("claim"), "value": n }));
        }
    }
    v
}

/// One read of the export: its value, or `None` once a failure that
/// leaves only this item out (a 4 or a 5: the portal's error, an answer
/// flywire cannot read) is written as a skip naming what it was. Anything
/// else ends the export: a session that ended fails every later read too.
fn or_skip<T, W: Write>(
    w: &mut RecordsWriter<W>,
    read: Result<T, CliError>,
    resource_type: &str,
    id: &str,
    what: &str,
) -> Result<Option<T>, CliError> {
    let e = match read {
        Ok(v) => return Ok(Some(v)),
        Err(e) => e,
    };
    let code = match e.exit_code() {
        4 => skip::NOT_FOUND,
        5 => skip::UPSTREAM,
        _ => return Err(e),
    };
    w.skip(Skip::resource(
        resource_type,
        id,
        code,
        format!("{what} could not be read: {}", e.message()),
    ));
    Ok(None)
}

/// `records export`: the stream on `out`. Nothing reaches `out` before the
/// accounts are read, so a refused session is an ordinary error; once the
/// header is out, one item the portal fails on is a skip ([`or_skip`]) and
/// a session that ends ends the stream with an incomplete trailer.
///
/// A bill that does not say what is owed on it is a skip, voided ones aside:
/// a store sums the open Invoices, and would read one without a total as
/// open for nothing.
pub fn export<W: Write>(
    site: &Site,
    origin: &str,
    out: W,
    patient: Option<&str>,
    org: Option<&str>,
    since: Option<&str>,
) -> Result<Finished, CliError> {
    let since = since.map(iso_day).transpose()?;
    let since = since.as_deref();
    let book = patient_book(site)?;
    check_ids(&book, patient, org)?;
    let now = now_rfc3339();
    let mut w = RecordsWriter::start(out, &header(&book, origin, since))?;
    let result = (|| -> Result<(), CliError> {
        let m = &book.mapper;
        w.resource(&RawResource::from_value(&json!({
            "resourceType": "Organization",
            "id": m.organization_id,
            "meta": meta(&now),
            "name": m.organization_name,
        }))?)?;
        w.resource(&RawResource::from_value(&json!({
            "resourceType": "Patient",
            "id": m.patient_id,
            "meta": meta(&now),
            "managingOrganization": { "reference": format!("Organization/{}", m.organization_id) },
        }))?)?;
        let provider = book.provider();
        for a in &book.accounts {
            w.resource(&RawResource::from_value(
                &m.account(&reads::account(a, &provider), &now),
            )?)?;
        }
        for a in &book.accounts {
            for b in &a.bills {
                if since.is_some_and(|s| b.date.as_deref().is_some_and(|d| d < s)) {
                    continue;
                }
                let id = m.bill_id(&a.number, &b.id);
                let Some(d) = or_skip(&mut w, site.bill_detail(&b.id), "Invoice", &id, "the bill's page")? else {
                    continue;
                };
                let Some(model) = reads::bill(a, b, Some(&d)) else {
                    w.skip(Skip::resource(
                        "Invoice",
                        id,
                        "unreadable",
                        "the bill came with no date of service",
                    ));
                    continue;
                };
                if since.is_some_and(|s| model.service_start.as_str() < s) {
                    continue;
                }
                if b.is_unsaid() {
                    w.skip(Skip::resource(
                        "Invoice",
                        id,
                        "unreadable",
                        "the bill does not say what is owed on it",
                    ));
                    continue;
                }
                let v = invoice(&book, &model, d.visit_number.as_deref(), b.claim.as_deref(), &now);
                w.resource(&RawResource::from_value(&v)?)?;
            }
        }
        for a in &book.accounts {
            let why = match &a.plan {
                Ok(None) => continue,
                Ok(Some(p)) => match plan_contract(m, a, p, &now) {
                    Some(v) => {
                        w.resource(&RawResource::from_value(&v)?)?;
                        continue;
                    }
                    None => "the payment plan came without a number and a start date",
                },
                Err(reads::PlanUnreadable(why)) => why,
            };
            // It has no id of its own, so the reason says whose it is.
            let account = m.account_id(&a.number);
            w.skip(Skip::resource(
                "Contract",
                "",
                "unreadable",
                format!("Account/{account}: {why}"),
            ));
        }
        // Only a settled payment is a payment made: a scheduled, pending,
        // failed or unconfirmed one is counted, never written as paid.
        let today = today();
        for a in &book.accounts {
            let (mut failed, mut waiting, mut unconfirmed, mut undated) = (0, 0, 0, 0);
            let mut seen: BTreeMap<(String, i64), usize> = BTreeMap::new();
            let Some(payments) = or_skip(
                &mut w,
                site.payments(a),
                "PaymentReconciliation",
                "",
                "an account's payments",
            )?
            else {
                continue;
            };
            for p in payments {
                match p.settlement(&today) {
                    Settlement::Settled => {}
                    Settlement::Failed => {
                        failed += 1;
                        continue;
                    }
                    Settlement::Scheduled | Settlement::Pending => {
                        waiting += 1;
                        continue;
                    }
                    Settlement::Unconfirmed => {
                        unconfirmed += 1;
                        continue;
                    }
                }
                let Some(model) = reads::payment(&p) else {
                    undated += 1;
                    continue;
                };
                if since.is_some_and(|s| model.date.as_str() < s) {
                    continue;
                }
                let n = seen.entry((model.date.clone(), model.amount.0)).or_insert(0);
                let v = m.payment(&model, *n, |_| false);
                *n += 1;
                w.resource(&RawResource::from_value(&v)?)?;
            }
            if failed + waiting + unconfirmed > 0 {
                w.skip(Skip::resource(
                    "PaymentReconciliation",
                    "",
                    "not_settled",
                    format!(
                        "{failed} payment(s) turned down (declined, failed, voided), {waiting} scheduled or pending \
                         and {unconfirmed} not shown to have settled were left out"
                    ),
                ));
            }
            if undated > 0 {
                w.skip(Skip::resource(
                    "PaymentReconciliation",
                    "",
                    "unreadable",
                    format!("{undated} payment(s) came without a date or an amount"),
                ));
            }
        }
        for a in &book.accounts {
            let Some(statements) = or_skip(
                &mut w,
                site.statements(a),
                "DocumentReference",
                "",
                "an account's statements",
            )?
            else {
                continue;
            };
            for s in statements {
                if !s.is_viewable() {
                    continue;
                }
                let Some(model) = reads::statement(&s) else {
                    w.skip(Skip::resource(
                        "DocumentReference",
                        m.statement_id(&a.number, &s.id),
                        "unreadable",
                        "the statement came without a date",
                    ));
                    continue;
                };
                if since.is_some_and(|x| model.date.as_str() < x) {
                    continue;
                }
                let doc_id = m.statement_id(&a.number, &s.id);
                let file = match site.statement_file(&s.id) {
                    Ok(f) => f,
                    Err(e) if e.exit_code() == 4 => {
                        w.skip(Skip::resource(
                            "DocumentReference",
                            doc_id,
                            skip::NO_FILE,
                            "the portal answered with no file for the statement",
                        ));
                        continue;
                    }
                    Err(e) => {
                        or_skip::<(), _>(&mut w, Err(e), "DocumentReference", &doc_id, "the statement's file")?;
                        continue;
                    }
                };
                let Some(format) = file.format else {
                    w.skip(Skip::resource(
                        "DocumentReference",
                        doc_id,
                        skip::VERIFY_FAILED,
                        format!("the statement's file is in a format {BIN} does not recognize; `{BIN} documents download` saves it as sent"),
                    ));
                    continue;
                };
                if pk_cli_documents::verify_download(&file.bytes, Some(format)).is_err() {
                    w.skip(Skip::resource(
                        "DocumentReference",
                        doc_id,
                        skip::VERIFY_FAILED,
                        "the statement's file did not pass its check",
                    ));
                    continue;
                }
                let binary_id = id_of("bin", &doc_id);
                let title = format!("Statement {}", model.date);
                let doc = m.statement(&model, &binary_id, file.content_type(), file.bytes.len(), &title);
                w.resource(&RawResource::from_value(&doc)?)?;
                w.resource(&RawResource::from_value(&json!({
                    "resourceType": "Binary",
                    "id": binary_id,
                    "meta": meta(&format!("{}T00:00:00Z", model.date)),
                    "contentType": file.content_type(),
                    "data": base64::engine::general_purpose::STANDARD.encode(&file.bytes),
                }))?)?;
            }
        }
        Ok(())
    })();
    w.finish(now_rfc3339(), result.as_ref().err())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installment_past_its_day_is_unconfirmed() {
        let on = |date: Option<&str>| Installment {
            date: date.map(str::to_string),
            amount: None,
            derived: false,
        };
        for (date, want) in [
            (Some("2031-03-08"), Settlement::Unconfirmed),
            (Some("2031-03-09"), Settlement::Scheduled),
            (None, Settlement::Scheduled),
        ] {
            assert_eq!(installment_state(&on(date), "2031-03-09"), want, "{date:?}");
        }
    }
}
