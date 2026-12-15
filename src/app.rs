//! The commands: argument checks, which profile, and output.

use clap::{CommandFactory, Parser};
use pk_cli_config::profile::command::{run_without_adopt, update_in, Change, DropEntry, ProfileHost};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{ProfileName, Profiles, StoredProfile};
use pk_cli_config::ConfigStore;
use pk_cli_core::info::{AuthInfo, CliInfo};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use pk_cli_core::{output, CliError, Paged, RangeArgs};
use pk_cli_selfupdate::Updater;
use pk_med_records::{
    create_export_file, refuse_profile, require_profile, EarlierSignIns, Finished, RecordsExport, Trailer,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::*;
use crate::portal::{Env, Site};
use crate::readers::{self, Downloaded};

const REPO: &str = "own-your-health/flywire-cli";
/// The profiles `info` names (cli-info/v1).
pub const PROFILES: &[&str] = &[pk_med_records::PROFILE, pk_cli_documents::PROFILE];

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    /// The portal logins, one per patient account (`flywire profiles add <NAME>`).
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    pub profiles: Profiles,
}

pub fn main() {
    // A reader that closes the pipe early (`flywire api GET ... | head`)
    // ends the process quietly, as it does any Unix tool.
    #[cfg(unix)]
    // SAFETY: called first, before any thread starts; it only resets the
    // disposition Rust's runtime set for SIGPIPE back to the default.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    match run(&cli) {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            // An export that failed before its stream began: after the line
            // people read, its `--json` document as stderr's last line, for
            // medrec to read its reason (medical-common v0.6.20). One that
            // failed after the header ended its stream already.
            if let Command::Records(RecordsCmd::Export(a)) = &cli.command {
                if a.ndjson && !cli.common.json {
                    std::process::exit(pk_med_records::fail_before_header(&e));
                }
            }
            std::process::exit(output::fail(&e, cli.common.json));
        }
    }
}

/// `auth key`: the vault's key read past every cache, with a lost key naming
/// `auth reset`, as every other read does. Its report is printed here, and its
/// exit code returned for `main` to end with.
pub fn auth_key(cli: &Cli, args: &pk_cli_auth::key::KeyArgs) -> Result<i32, CliError> {
    no_profile(cli, "auth key")?;
    let store = crate::session::SessionStore::open()?;
    let check = store.vault().check_key(args)?.map_failure(crate::session::lost_key);
    Ok(check.emit(cli.common.json))
}

/// For a command that uses no one profile's sign-in: `--profile` is exit 2.
fn no_profile(cli: &Cli, command: &str) -> Result<(), CliError> {
    refuse_profile(cli.profile.profile.as_deref(), BIN, command)
}

fn store(cli: &Cli) -> ConfigStore {
    ConfigStore::new(BIN).with_override(cli.config.clone())
}

fn note(cli: &Cli, msg: &str) {
    if !cli.common.quiet {
        eprintln!("{msg}");
    }
}

/// The process's exit code: 0, or an incomplete stream's error code.
pub fn run(cli: &Cli) -> Result<i32, CliError> {
    let profiles = || configured(&store(cli));
    // The login `--profile` names, which must be configured: exit 2 otherwise,
    // before any keychain read or request.
    let signed_in = || {
        let given = cli.profile.profile.as_deref();
        require_profile(given, &profiles()?, BIN, EarlierSignIns::Never)
    };
    match &cli.command {
        Command::Auth(cmd) => {
            let (json, quiet) = (cli.common.json, cli.common.quiet);
            match cmd {
                AuthCmd::Key(args) => return auth_key(cli, args),
                AuthCmd::Reset { force } => {
                    no_profile(cli, "auth reset")?;
                    crate::auth::reset(*force, cli.common.interactive(), json, quiet, profiles)?;
                }
                AuthCmd::Login(args) => crate::auth::login(args, &signed_in()?, json, quiet, profiles)?,
                AuthCmd::Status => crate::auth::status(&signed_in()?, json, quiet)?,
                AuthCmd::Logout => crate::auth::logout(&signed_in()?, json, quiet)?,
            }
        }
        Command::Profiles(cmd) => {
            no_profile(cli, "profiles")?;
            run_without_adopt(cmd, &Host(&store(cli)), &cli.common)?;
        }
        Command::Config(cmd) => {
            no_profile(cli, "config")?;
            config(cli, cmd)?;
        }
        Command::Patients(PatientsCmd::List) => {
            let profile = signed_in()?;
            let v = read(cli, &profile, readers::patients)?;
            print_list(cli, &v, &["id", "organization", "relationship", "kind"], "patients");
        }
        Command::Accounts(AccountsCmd::List) => {
            let profile = signed_in()?;
            let v = read(cli, &profile, readers::accounts_list)?;
            print_list(cli, &v, readers::ACCOUNT_COLUMNS, "accounts");
        }
        Command::Bills(BillsCmd::List(args)) => {
            args.range.validate()?;
            let profile = signed_in()?;
            let v = read(cli, &profile, |site| {
                readers::bills_list(site, args.account.account.as_deref(), args.open, &args.range)
            })?;
            print_list(cli, &v, readers::BILL_COLUMNS, "bills");
        }
        Command::Bills(BillsCmd::Show(args)) => {
            if args.id.trim().is_empty() {
                return Err(CliError::Usage("give the bill's id from `flywire bills list`".into()));
            }
            let profile = signed_in()?;
            let v = read(cli, &profile, |site| {
                readers::bill_show(site, &args.id, args.account.account.as_deref())
            })?;
            print_bill(cli, &v);
        }
        Command::Payments(PaymentsCmd::List(args)) => {
            args.range.validate()?;
            let profile = signed_in()?;
            let v = read(cli, &profile, |site| {
                readers::payments_list(site, args.account.account.as_deref(), &args.range)
            })?;
            print_list(cli, &labelled(cli, v), readers::PAYMENT_COLUMNS, "payments");
        }
        Command::Plans(PlansCmd::List(args)) => {
            let profile = signed_in()?;
            let v = read(cli, &profile, |site| readers::plans_list(site, args.account.as_deref()))?;
            print_plans(cli, &v);
        }
        Command::Records(RecordsCmd::Export(args)) => {
            // Its own checks first: they reach neither the vault nor the site.
            export_args(cli, args)?;
            let profile = signed_in()?;
            return export(cli, &Env::for_binary(store(cli))?, &profile, args);
        }
        Command::Documents(DocumentsCmd::List(args)) => {
            args.range.validate()?;
            let profile = signed_in()?;
            let docs = read(cli, &profile, |site| {
                readers::documents(site, args.account.account.as_deref(), &args.range)
            })?
            .1;
            if !cli.common.json && docs.is_empty() {
                note(cli, "no statements");
            } else {
                Paged::new("document", docs.into_iter().map(|(d, _)| d).collect()).emit(cli.common.json);
            }
        }
        Command::Documents(DocumentsCmd::Download(args)) => {
            args.range.validate()?;
            if args.all && args.output.as_deref().is_some_and(|p| p.as_os_str() == "-") {
                return Err(CliError::Usage("--all writes a directory, not stdout".into()));
            }
            let profile = signed_in()?;
            read(cli, &profile, |site| download(cli, site, args))?;
        }
        Command::Api(args) => {
            let request = crate::client::api_request(args.method, &args.path, args.data.as_deref())?;
            let profile = signed_in()?;
            let env = Env::for_binary(store(cli))?;
            let site = Site::open(&env, &profile)?;
            let answer = site.api(&request)?;
            site.finish_quietly();
            print_api(cli, &answer);
        }
        Command::SelfUpdate(args) => {
            no_profile(cli, "self-update")?;
            Updater {
                repo: REPO.into(),
                binary: BIN.into(),
                target: env!("BUILD_TARGET").into(),
                current: env!("CARGO_PKG_VERSION").into(),
            }
            .run(args, cli.common.json, cli.common.quiet)?;
        }
        Command::Completions { shell } => {
            no_profile(cli, "completions")?;
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
        }
        Command::Info => {
            no_profile(cli, "info")?;
            output::json(&serde_json::to_value(info()).expect("CliInfo serializes"));
        }
    }
    Ok(0)
}

/// `info --json` (cli-info/v1).
pub fn info() -> CliInfo {
    CliInfo::new(
        BIN,
        env!("CARGO_PKG_VERSION"),
        &format!("https://github.com/{REPO}"),
        AuthInfo {
            required: true,
            method: "browser-session".into(),
            login_hint: Some(format!(
                "{BIN} auth login --browser --provider <PROVIDER> --profile <NAME>"
            )),
        },
        &[
            "profiles",
            "patients",
            "accounts",
            "bills",
            "payments",
            "plans",
            "records",
            "documents",
            "api",
            // Every login command, records export among them, takes --profile.
            pk_med_records::LOGIN_PROFILES,
        ],
    )
    .with_profiles(PROFILES)
}

/// One signed-in command's read: the profile's session, `f`, then the
/// refreshed cookies written back.
fn read<T>(cli: &Cli, profile: &StoredProfile, f: impl FnOnce(&Site) -> Result<T, CliError>) -> Result<T, CliError> {
    let env = Env::for_binary(store(cli))?;
    let site = Site::open(&env, profile)?;
    let out = f(&site)?;
    site.finish_quietly();
    Ok(out)
}

fn print_list(cli: &Cli, v: &serde_json::Value, columns: &[&str], what: &str) {
    if cli.common.json {
        output::json(v);
        return;
    }
    let rows = output::rows_of(v, "items");
    if rows.is_empty() {
        note(cli, &format!("no {what}"));
    } else {
        output::table(&output::table_view(&rows, columns));
    }
}

/// For a terminal, a day flywire worked out reads `about 2031-04-09`: the
/// table has no room to say who named it. `--json` keeps the day, and says so in
/// `date_source`.
fn labelled(cli: &Cli, mut v: serde_json::Value) -> serde_json::Value {
    if !cli.common.json {
        v["items"].as_array_mut().into_iter().flatten().for_each(label_derived);
    }
    v
}

fn label_derived(row: &mut serde_json::Value) {
    if row["date_source"] == "derived" {
        row["date"] = format!("about {}", row["date"].as_str().unwrap_or_default()).into();
    }
}

/// `plans list`: the plans, then their installments as a table.
fn print_plans(cli: &Cli, v: &serde_json::Value) {
    print_list(cli, v, readers::PLAN_COLUMNS, "payment plans");
    if cli.common.json {
        return;
    }
    let installments: Vec<_> = output::rows_of(v, "items")
        .iter()
        .flat_map(|plan| {
            let mut rows = output::rows_of(plan, "installments");
            for r in &mut rows {
                r["account"] = plan["account"].clone();
                label_derived(r);
            }
            rows
        })
        .collect();
    if !installments.is_empty() {
        println!("\nInstallments still to come");
        output::table(&output::table_view(&installments, readers::INSTALLMENT_COLUMNS));
    }
}

/// `bills show`: the bill's fields, then its charges as a table.
fn print_bill(cli: &Cli, v: &serde_json::Value) {
    if cli.common.json {
        output::json(v);
        return;
    }
    let mut head = v.clone();
    if let Some(o) = head.as_object_mut() {
        o.remove("charges");
        o.remove("schema");
    }
    output::kv(&head, 0);
    let charges = output::rows_of(v, "charges");
    if !charges.is_empty() {
        println!();
        output::table(&output::table_view(&charges, readers::CHARGE_COLUMNS));
    }
}

// ------------------------------------------------------------- documents

/// `documents download`'s output. A file in a format flywire does not
/// recognize was saved as the portal sent it, with a warning (docs/api.md).
fn download(cli: &Cli, site: &Site, args: &DownloadArgs) -> Result<(), CliError> {
    let as_sent = |name: &str| {
        eprintln!("warning: {name}: the portal's file is in a format {BIN} does not recognize, so it was saved as sent")
    };
    match readers::download(site, args)? {
        Downloaded::Stdout(bytes) => std::io::stdout()
            .write_all(&bytes)
            .map_err(|e| CliError::Other(format!("writing stdout: {e}")))?,
        Downloaded::One { saved, as_sent: raw } => {
            if raw {
                as_sent(saved.file.as_deref().unwrap_or(&saved.path));
            }
            if cli.common.json {
                output::json(&serde_json::to_value(&saved).unwrap_or_default());
            } else {
                note(cli, &format!("saved {}", saved.path));
            }
        }
        Downloaded::Batch { batch, as_sent: raw } => {
            raw.iter().for_each(|name| as_sent(name));
            if cli.common.json {
                output::json(&serde_json::to_value(&batch).unwrap_or_default());
            } else {
                let skipped = match batch.skipped.len() {
                    0 => String::new(),
                    n => format!("; {n} skipped"),
                };
                note(
                    cli,
                    &format!("saved {} statement(s) to {}{skipped}", batch.count, batch.dir),
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- export

/// `records export`'s own checks, before any profile, vault or request.
pub fn export_args(cli: &Cli, args: &ExportArgs) -> Result<(), CliError> {
    if !args.ndjson && args.output.is_none() {
        return Err(CliError::Usage(
            "say where the stream goes: --ndjson for stdout (what `medrec import --from flywire` reads), or -o <DIR>"
                .into(),
        ));
    }
    if args.ndjson && cli.common.json {
        return Err(CliError::Usage(
            "--ndjson writes the records stream, which is the output; drop --json".into(),
        ));
    }
    if let Some(s) = &args.since {
        RangeArgs {
            since: Some(s.clone()),
            ..RangeArgs::default()
        }
        .validate()?;
    }
    Ok(())
}

/// The exit code of a stream that ended incomplete: its error's.
pub fn incomplete_exit(trailer: &Trailer) -> i32 {
    trailer.error.as_ref().and_then(|e| e.exit_code).unwrap_or(1)
}

/// `records export -o` on the real site: a plain file of records is for a
/// test's server only, since medrec reads real records from the stream it
/// runs this command for.
fn plain_file_refused(real_site: bool, profile: &ProfileName) -> Result<(), CliError> {
    if !real_site {
        return Ok(());
    }
    Err(
        CliError::Usage("-o writes records to a plain file, which is for tests against a local server only".into())
            .with_remedy(format!(
                "import real records with medrec, which runs this export itself: `medrec --profile <FOLDER> \
         import --from flywire --from-profile {profile} --patient <ID>` (`{BIN} patients list` shows the id)"
            )),
    )
}

pub fn export(cli: &Cli, env: &Env, profile: &StoredProfile, args: &ExportArgs) -> Result<i32, CliError> {
    let (patient, org, since) = (args.patient.as_deref(), args.org.as_deref(), args.since.as_deref());
    if let Some(dir) = &args.output {
        plain_file_refused(env.is_real_site(), profile.name())?;
        let site = Site::open(env, profile)?;
        let origin = crate::client::origin(env.base.as_deref(), site.provider());
        let (path, finished) = export_to_dir(dir, &site, &origin, patient, org, since)?;
        site.finish_quietly();
        let summary = RecordsExport::new(path.display().to_string(), &finished);
        if cli.common.json {
            output::json(&serde_json::to_value(&summary).unwrap_or_default());
        } else {
            note(
                cli,
                &format!("wrote {} ({} resources)", path.display(), finished.trailer.total()),
            );
        }
        return Ok(if finished.trailer.complete {
            0
        } else {
            incomplete_exit(&finished.trailer)
        });
    }
    let site = Site::open(env, profile)?;
    let origin = crate::client::origin(env.base.as_deref(), site.provider());
    let stdout = std::io::stdout();
    let finished = readers::export(&site, &origin, stdout.lock(), patient, org, since)?;
    // The cookies the reads refreshed are kept whether or not the stream
    // finished, as with -o.
    site.finish_quietly();
    Ok(if finished.trailer.complete {
        0
    } else {
        // The trailer carries the error; exit without a second document.
        incomplete_exit(&finished.trailer)
    })
}

fn export_to_dir(
    dir: &Path,
    site: &Site,
    origin: &str,
    patient: Option<&str>,
    org: Option<&str>,
    since: Option<&str>,
) -> Result<(PathBuf, Finished), CliError> {
    let mut export = create_export_file(dir)?;
    let finished = readers::export(site, origin, std::io::BufWriter::new(&mut export), patient, org, since)?;
    let path = export.commit(&finished)?;
    Ok((path, finished))
}

/// `api`'s answer: a JSON answer as JSON, a page as its text. With --json,
/// one `api-response/v1` document: status, content type, and the body as
/// JSON or text.
fn print_api(cli: &Cli, a: &crate::client::Answer) {
    let json_body = a
        .content_type
        .as_deref()
        .is_some_and(|t| t.contains("json"))
        .then(|| serde_json::from_slice::<serde_json::Value>(&a.body).ok())
        .flatten();
    if cli.common.json {
        let body = json_body.unwrap_or_else(|| String::from_utf8_lossy(&a.body).into_owned().into());
        output::json(&json!({
            "schema": "api-response/v1",
            "status": a.status,
            "content_type": a.content_type,
            "body": body,
        }));
    } else if let Some(v) = json_body {
        output::json(&v);
    } else {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&a.body);
        if !a.body.ends_with(b"\n") {
            let _ = out.write_all(b"\n");
        }
    }
}

// -------------------------------------------------------------- profiles

/// The profiles in the config as it is now.
pub(crate) fn configured(store: &ConfigStore) -> Result<Profiles, CliError> {
    Ok(store.load::<Config>()?.profiles)
}

/// What flywire keeps for a profile beside its config entry: the vault entry
/// and the browser profile, under its storage name.
struct Host<'a>(&'a ConfigStore);

impl ProfileHost for Host<'_> {
    type Help = Help;
    fn bin(&self) -> &str {
        BIN
    }
    fn load(&self) -> Result<Profiles, CliError> {
        configured(self.0)
    }
    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.update(&mut |now| {
            *now = profiles.clone();
            Ok(())
        })
    }
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        update_in(self.0, |cfg: &mut Config| &mut cfg.profiles, change)
    }
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        crate::auth::remove_login(gone, drop_entry)?;
        let now = configured(self.0).ok();
        // Also under --quiet: the config entry that told the name is gone.
        if let Some(note) = crate::auth::removed_note(gone, now.as_ref()) {
            eprintln!("warning: {note}");
        }
        Ok(())
    }
    fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        crate::auth::leftovers(args, found)
    }
    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        crate::auth::remove_leftover(left)
    }
}

// ---------------------------------------------------------------- config

fn config(cli: &Cli, cmd: &ConfigCmd) -> Result<(), CliError> {
    let store = store(cli);
    match cmd {
        ConfigCmd::Path => {
            let path = store.path()?;
            if cli.common.json {
                output::json(&json!({ "schema": "config-path/v1", "path": path.display().to_string() }));
            } else {
                println!("{}", path.display());
            }
        }
        ConfigCmd::Show => {
            let cfg: Config = store.load()?;
            let mut v = serde_json::to_value(&cfg).unwrap_or_default();
            if cli.common.json {
                v["schema"] = "config/v1".into();
                output::json(&v);
            } else if v.as_object().is_some_and(|o| o.is_empty()) {
                note(
                    cli,
                    &format!("no settings; profiles are added with `{BIN} profiles add <NAME>`"),
                );
            } else {
                output::render(&v);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_file_of_real_records_is_refused_naming_medrec() {
        let profile = ProfileName::parse("adult1").unwrap();
        assert!(plain_file_refused(false, &profile).is_ok());
        let e = plain_file_refused(true, &profile).unwrap_err();
        assert_eq!(e.exit_code(), 2);
        let remedy = e.remedy().unwrap_or_default();
        assert!(
            remedy.contains("import --from flywire --from-profile adult1"),
            "{remedy}"
        );
    }
}
