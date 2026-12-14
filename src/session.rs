//! Where a profile's Flywire portal session is kept: the one seam that knows.
//!
//! A [`Session`] is the provider it signs in to (the portal's subdomain on
//! simpleepay.com), the `Cookie` header value, the browser's user agent
//! (none for a `--stdin` import without `--user-agent`) and when it was
//! captured, kept as one JSON entry per profile. [`SessionStore`] gets, puts
//! and deletes it by profile; nothing else in flywire knows where it lives.
//!
//! The entries are the vault's (`pk_cli_auth::vault`, cli-common DESIGN.md
//! §2.5): `<storage name>/session` (the profile's storage name, which a rename
//! leaves alone), each in its own encrypted owner-only file
//! under `~/.config/flywire/vault/`, all under one key, the keychain item
//! `vault-key` in `piekstra.flywire`. A new build of flywire asks the keychain once,
//! however many profiles are signed in, and a run with nothing stored reads
//! no keychain item, except `auth login`, which reads the key when an earlier
//! sign-in left one.
//!
//! [`KEYCHAIN_SERVICE_ENV`] names another keychain service for the key, for
//! the tests and the smoke run, and moves the vault under
//! `$XDG_CONFIG_HOME/flywire/vault`, which must then be set: a test's vault is
//! never the owner's. While it is set ([`hermetic`]) nothing touches the
//! real browser profiles either.

use std::path::PathBuf;

use pk_cli_auth::profile::{remove_vault_leftover, vault_leftovers};
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_auth::vault::{Held, KeyState, Vault, KEY_UNUSABLE};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{ProfileName, StoredProfile};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::{CredentialStore, Secret};
use serde::{Deserialize, Serialize};

use crate::cli::BIN;
use crate::site::Provider;

/// Names the keychain service holding the vault's key instead of
/// `piekstra.flywire`, and moves the vault under `$XDG_CONFIG_HOME`. For the
/// tests and the smoke run only.
pub const KEYCHAIN_SERVICE_ENV: &str = "FLYWIRE_KEYCHAIN_SERVICE";

/// The stored session. The cookie header is the secret; the rest is what
/// `auth status` reports and what a read sends beside it.
pub struct Session {
    /// The provider's portal: `<provider>.simpleepay.com`.
    pub provider: Provider,
    pub cookie_header: Secret,
    pub user_agent: Option<String>,
    /// RFC 3339, UTC.
    pub captured_at: String,
}

#[derive(Serialize)]
struct EntryOut<'a> {
    provider: &'a str,
    cookie_header: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_agent: Option<&'a str>,
    captured_at: &'a str,
}

#[derive(Deserialize)]
struct EntryIn {
    provider: String,
    cookie_header: String,
    #[serde(default)]
    user_agent: Option<String>,
    captured_at: String,
}

impl Session {
    /// A session captured now.
    pub fn new(provider: Provider, cookie_header: Secret, user_agent: Option<String>) -> Self {
        Session {
            provider,
            cookie_header,
            user_agent,
            captured_at: crate::portal::now_rfc3339(),
        }
    }

    /// The same session with the cookie header the site's answers updated;
    /// when it was captured stays.
    pub fn with_cookie_header(&self, cookie_header: Secret) -> Session {
        Session {
            provider: self.provider.clone(),
            cookie_header,
            user_agent: self.user_agent.clone(),
            captured_at: self.captured_at.clone(),
        }
    }

    fn entry(&self) -> EntryOut<'_> {
        EntryOut {
            provider: self.provider.as_str(),
            cookie_header: self.cookie_header.expose(),
            user_agent: self.user_agent.as_deref(),
            captured_at: &self.captured_at,
        }
    }

    /// The session an entry holds; `None` for one with an empty header or
    /// a provider that is not a portal name.
    fn from_entry(read: EntryIn) -> Option<Session> {
        let provider = Provider::parse(&read.provider).ok()?;
        (!read.cookie_header.is_empty()).then(|| Session {
            provider,
            cookie_header: Secret::new(read.cookie_header),
            user_agent: read.user_agent,
            captured_at: read.captured_at,
        })
    }
}

/// The sessions, one per profile.
pub struct SessionStore {
    vault: Vault,
    /// Held around every write and removal of a session.
    pub lock: RefreshLock,
}

impl SessionStore {
    /// The store every command uses: the vault of `piekstra.flywire`, or with
    /// [`KEYCHAIN_SERVICE_ENV`] a test's ([`hermetic`]).
    pub fn open() -> Result<SessionStore, CliError> {
        let vault = match service_override(service_env().as_deref()) {
            None => Vault::for_binary(BIN)?,
            Some(service) => Vault::new(CredentialStore::new(service), test_vault_dir()?),
        };
        let lock = match hermetic() {
            false => RefreshLock::for_binary(BIN)?,
            true => lock_beside(&vault),
        };
        Ok(SessionStore { vault, lock })
    }

    /// A store over `vault`: the tests' in-memory one
    /// (`Vault::new(MemoryKeys::new(), dir)`).
    pub fn with_vault(vault: Vault) -> SessionStore {
        let lock = lock_beside(&vault);
        SessionStore { vault, lock }
    }

    /// The vault: `auth key` reads its key.
    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// What is stored for the profile. An entry that can never be read is
    /// [`Held::Lost`], which names the profile and the command that removes it,
    /// never what it holds. A keychain that did not give the key is an error:
    /// the entry is fine, and the same command works later.
    pub fn held(&self, profile: &StoredProfile) -> Result<Held<Session>, CliError> {
        let read = |raw: &Secret| Ok(serde_json::from_str(raw.expose()).ok().and_then(Session::from_entry));
        let held = self.vault.held(&entry(profile), read)?;
        Ok(held.map_lost(|e| remedied(e, profile.name())))
    }

    /// [`held`](Self::held), with a lost entry as an error.
    pub fn get(&self, profile: &StoredProfile) -> Result<Option<Session>, CliError> {
        self.held(profile)?.into_result()
    }

    /// The profile's session, for a command that reads the site: none
    /// stored is exit 3, with the sign-in that stores one.
    pub fn load(&self, profile: &StoredProfile) -> Result<Session, CliError> {
        let name = profile.name();
        self.get(profile)?.ok_or_else(|| {
            CliError::Auth(format!("no Flywire portal session is stored for profile `{name}`"))
                .because(Reason::NoCredential)
                .with_remedy(format!(
                    "{BIN} auth login --browser --provider <PROVIDER> --profile {name}"
                ))
        })
    }

    pub fn put(&self, profile: &StoredProfile, session: &Session) -> Result<(), CliError> {
        self.vault.put_json(&entry(profile), &session.entry()).map_err(lost_key)
    }

    /// Whether a sign-in could be stored, asked before one starts: the lock is
    /// free and the keychain gives the vault's key.
    pub fn before_signin(&self) -> Result<(), CliError> {
        self.vault.before_signin().map_err(lost_key)?;
        self.lock.before_signin()
    }

    /// Delete the profile's session, which is all flywire keeps for it in the
    /// vault. Whether there was one. By name, not by listing the vault
    /// (`Vault::remove_owned`), so it needs no key: `profiles remove` and
    /// `auth logout` work with the key lost and raise no keychain dialog.
    pub fn delete(&self, profile: &StoredProfile) -> Result<bool, CliError> {
        Ok(self.vault.remove_entries(profile.storage(), &[SESSION])? > 0)
    }

    /// Exit 5 when the keychain is out of reach, where [`delete`](Self::delete)
    /// would refuse. It reads no key.
    pub fn reachable(&self) -> Result<(), CliError> {
        self.vault.reachable()
    }

    /// The vault's part of `profiles leftovers`.
    pub fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        vault_leftovers(&self.vault, args, &[], found).map_err(lost_key)
    }

    /// Read the vault's key, which the removal of a leftover needs: lost or
    /// not given, nothing of it goes.
    pub fn read_key(&self) -> Result<(), CliError> {
        match self.vault.read_key()? {
            KeyState::Lost(e) => Err(lost_key(e)),
            KeyState::NoEntries | KeyState::Read => Ok(()),
        }
    }

    /// Delete the entries counted in `left`, which no profile has.
    pub fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        let removed = self.lock.forget(|| remove_vault_leftover(&self.vault, left));
        removed.map(drop).map_err(lost_key)
    }

    /// Remove every session and the vault's key, for every `--config`
    /// (`auth reset`), and say how many entries went. Through the lock, as
    /// every removal is, so a command that is finishing cannot put its session
    /// back.
    pub fn clear(&self) -> Result<usize, CliError> {
        self.lock.forget(|| self.vault.clear())
    }
}

/// The name the profile was added with. It heads the storage name, so a rename
/// leaves it, and a profile added again under that name has it again. Persisted
/// identity: a records store's patient id is made with it.
pub fn added_as(profile: &StoredProfile) -> &str {
    let storage = profile.storage().as_str();
    storage.split_once('.').map_or(storage, |(name, _)| name)
}

/// The one entry flywire keeps in the vault for a profile.
const SESSION: &str = "session";

/// The vault entry of a profile's session.
fn entry(profile: &StoredProfile) -> String {
    profile.storage().entry(SESSION)
}

/// A lost entry's error with flywire's own command as its remedy.
fn remedied(e: CliError, profile: &ProfileName) -> CliError {
    match e.reason() {
        Some(KEY_UNUSABLE) => lost_key(e),
        _ => e.with_remedy(format!("{BIN} auth logout --profile {profile}, then sign in again")),
    }
}

/// The error of a lost key, naming flywire's own way out.
pub fn lost_key(e: CliError) -> CliError {
    match e.reason() {
        Some(KEY_UNUSABLE) => e.with_remedy(format!(
            "{BIN} auth reset removes every session and the key, for every --config; then sign in again"
        )),
        _ => e,
    }
}

/// Whether [`KEYCHAIN_SERVICE_ENV`] points the store elsewhere: a test or
/// the smoke run, under which nothing reads or removes the owner's kept
/// browser profiles.
pub fn hermetic() -> bool {
    service_override(service_env().as_deref()).is_some()
}

/// Whether the store is a test's own, apart from the owner's in both of its
/// halves: [`KEYCHAIN_SERVICE_ENV`] names a service under
/// `piekstra.flywire.`, never the real one, and `$XDG_CONFIG_HOME` is not
/// the `~/.config` the owner's vault is under. Only then may
/// `FLYWIRE_BASE_URL` send reads elsewhere (`client::base`).
pub fn is_test_store() -> bool {
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    test_store_from(service_env().as_deref(), config.as_deref(), home.as_deref())
}

/// [`is_test_store`] on the values passed in.
fn test_store_from(service: Option<&str>, config: Option<&std::path::Path>, home: Option<&std::path::Path>) -> bool {
    let test_service = service_override(service)
        .and_then(|s| s.strip_prefix(KEYCHAIN_SERVICE_PREFIX))
        .is_some_and(|rest| !rest.is_empty());
    let (Some(config), Some(home)) = (config, home) else {
        return false;
    };
    let owners = home.join(".config");
    let same = config == owners || matches!((config.canonicalize(), owners.canonicalize()), (Ok(a), Ok(b)) if a == b);
    test_service && !same
}

/// What a test keychain service starts with: the real one and a dot.
const KEYCHAIN_SERVICE_PREFIX: &str = "piekstra.flywire.";

/// A test's vault: under `$XDG_CONFIG_HOME/flywire`, which must be set, so a
/// test never opens the owner's `~/.config/flywire/vault`.
fn test_vault_dir() -> Result<PathBuf, CliError> {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(base) => Ok(PathBuf::from(base).join(BIN).join("vault")),
        None => Err(CliError::Usage(format!(
            "{KEYCHAIN_SERVICE_ENV} is for tests and goes with XDG_CONFIG_HOME, so a test's vault is never the \
             owner's"
        ))),
    }
}

/// The variable's value. One that is not UTF-8 still counts as set, so it
/// never falls back to the real service.
fn service_env() -> Option<String> {
    std::env::var_os(KEYCHAIN_SERVICE_ENV).map(|v| v.to_string_lossy().into_owned())
}

/// A blank value names no service.
fn service_override(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

/// A test's lock, beside its vault.
fn lock_beside(vault: &Vault) -> RefreshLock {
    RefreshLock::at(vault.dir().join("../token-refresh.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::MemoryKeys;
    use pk_cli_config::profile::Profiles;
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flywire-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("vault")
    }

    #[test]
    fn a_test_store_is_apart_from_the_owners_in_both_halves() {
        use std::path::Path;
        let home = Path::new("/nonexistent-home");
        let elsewhere = Path::new("/nonexistent-tmp/cfg");
        assert!(test_store_from(
            Some("piekstra.flywire.hermetic-tests"),
            Some(elsewhere),
            Some(home)
        ));
        for service in [
            None,
            Some(""),
            Some("piekstra.flywire"),
            Some("piekstra.flywire."),
            Some("other.test"),
        ] {
            assert!(!test_store_from(service, Some(elsewhere), Some(home)), "{service:?}");
        }
        // The owner's own config directory, spelled out or not set at all.
        let owners = home.join(".config");
        assert!(!test_store_from(Some("piekstra.flywire.x"), Some(&owners), Some(home)));
        assert!(!test_store_from(Some("piekstra.flywire.x"), None, Some(home)));
        assert!(!test_store_from(Some("piekstra.flywire.x"), Some(elsewhere), None));
        // The same directory by another path.
        let real = std::env::temp_dir().join(format!("flywire-home-{}", std::process::id()));
        std::fs::create_dir_all(real.join(".config")).unwrap();
        let other = real.join(".config").join("..").join(".config");
        assert!(!test_store_from(Some("piekstra.flywire.x"), Some(&other), Some(&real)));
        let _ = std::fs::remove_dir_all(&real);
    }

    fn stored(name: &str) -> StoredProfile {
        let p: Profiles = serde_json::from_str(&format!(r#"{{"{name}":{{}}}}"#)).unwrap();
        p.stored(&ProfileName::parse(name).unwrap()).unwrap()
    }

    fn adult1() -> StoredProfile {
        stored("adult1")
    }

    fn dummy_session() -> Session {
        Session::new(
            Provider::parse("exampleclinic").unwrap(),
            Secret::new("dummy_a=1"),
            None,
        )
    }

    #[test]
    fn a_blank_service_names_none() {
        assert_eq!(service_override(None), None);
        assert_eq!(service_override(Some("  ")), None);
        assert_eq!(
            service_override(Some("piekstra.flywire.hermetic-tests")),
            Some("piekstra.flywire.hermetic-tests")
        );
    }

    /// One entry per profile, `<storage name>/session`; storing one profile's
    /// session leaves another's alone, and a store with nothing in it reads
    /// no key.
    #[test]
    fn each_profile_has_its_own_entry() {
        let dir = temp_dir("entries");
        let keys = Arc::new(MemoryKeys::new());
        let store = SessionStore::with_vault(Vault::new(keys.clone(), &dir));
        let adult2 = stored("adult2");
        assert!(store.get(&adult1()).unwrap().is_none());
        assert_eq!(keys.reads(), 0, "nothing stored, nothing read");
        assert_eq!(entry(&adult1()), "adult1/session");

        let session = Session {
            provider: Provider::parse("exampleclinic").unwrap(),
            cookie_header: Secret::new("dummy_a=1; dummy_b=2"),
            user_agent: Some("Mozilla/5.0 (test)".into()),
            captured_at: "2026-01-02T03:04:05Z".into(),
        };
        store.put(&adult1(), &session).unwrap();
        let read = store.get(&adult1()).unwrap().unwrap();
        assert_eq!(read.cookie_header.expose(), "dummy_a=1; dummy_b=2");
        assert_eq!(read.user_agent.as_deref(), Some("Mozilla/5.0 (test)"));
        assert_eq!(read.captured_at, "2026-01-02T03:04:05Z");
        assert_eq!(read.provider.as_str(), "exampleclinic");
        assert!(store.get(&adult2).unwrap().is_none());

        let updated = read.with_cookie_header(Secret::new("dummy_a=2"));
        store.put(&adult1(), &updated).unwrap();
        let read = store.get(&adult1()).unwrap().unwrap();
        assert_eq!(read.cookie_header.expose(), "dummy_a=2");
        assert_eq!(read.captured_at, "2026-01-02T03:04:05Z");

        // No secret on disk in the clear.
        for file in std::fs::read_dir(&dir).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("dummy_a"));
        }
        assert!(store.delete(&adult1()).unwrap());
        assert!(!store.delete(&adult1()).unwrap());
        assert!(store.load(&adult1()).err().unwrap().is_auth());
        assert_eq!(store.clear().unwrap(), 0);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// An entry of another shape names the profile and the command that
    /// removes it, never what it holds.
    #[test]
    fn an_unreadable_entry_is_named_not_quoted() {
        let dir = temp_dir("unreadable");
        let vault = Vault::new(MemoryKeys::new(), &dir);
        vault
            .put("adult1/session", &Secret::new(r#"{"token":"dummy_secret"}"#))
            .unwrap();
        vault
            .put(
                "adult2/session",
                &Secret::new(r#"{"provider":"exampleclinic","cookie_header":"","captured_at":"x"}"#),
            )
            .unwrap();
        let store = SessionStore::with_vault(vault);
        for name in ["adult1", "adult2"] {
            let e = store.get(&stored(name)).err().unwrap();
            assert_eq!(e.exit_code(), 1, "{name}");
            assert_eq!(e.reason(), Some(Reason::CredentialUnreadable), "{name}");
            assert!(!e.to_string().contains("dummy"), "{e}");
            assert!(
                e.remedy().unwrap().contains(&format!("auth logout --profile {name}")),
                "{e}"
            );
        }
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// Entries with no key to read them: the remedy is `auth reset`.
    #[test]
    fn a_lost_key_names_auth_reset() {
        let dir = temp_dir("lost");
        let keys = Arc::new(MemoryKeys::new());
        let store = SessionStore::with_vault(Vault::new(keys.clone(), &dir));
        store
            .put(
                &adult1(),
                &Session::new(
                    Provider::parse("exampleclinic").unwrap(),
                    Secret::new("dummy_a=1"),
                    None,
                ),
            )
            .unwrap();
        keys.forget();
        let fresh = SessionStore::with_vault(Vault::new(keys, &dir));
        let e = fresh.get(&adult1()).err().unwrap();
        assert!(e.remedy().unwrap().contains("auth reset"), "{e}");
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// A rename moves no session, and a profile added again under a name
    /// does not find the session of the earlier one.
    #[test]
    fn a_session_follows_its_profile_through_a_rename() {
        let dir = temp_dir("rename");
        let store = SessionStore::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let name = |n: &str| ProfileName::parse(n).unwrap();
        let mut profiles: Profiles = serde_json::from_str(r#"{"adult1":{}}"#).unwrap();
        let session = dummy_session();
        store.put(&profiles.stored(&name("adult1")).unwrap(), &session).unwrap();

        profiles.rename(&name("adult1"), &name("adult2")).unwrap();
        let renamed = profiles.stored(&name("adult2")).unwrap();
        assert!(store.get(&renamed).unwrap().is_some());

        assert!(profiles.add(name("adult1")));
        let again = profiles.stored(&name("adult1")).unwrap();
        assert!(store.get(&again).unwrap().is_none());
        store.put(&again, &session).unwrap();
        assert!(store.delete(&again).unwrap());
        assert!(store.get(&again).unwrap().is_none());
        assert!(store.get(&renamed).unwrap().is_some());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// A command writes its session back while `auth reset` runs: the reset
    /// waits for it and removes that one too.
    #[test]
    fn a_reset_during_a_write_back_leaves_no_session() {
        let dir = temp_dir("reset");
        let keys = Arc::new(MemoryKeys::new());
        let open = || SessionStore::with_vault(Vault::new(keys.clone(), &dir));
        let session = dummy_session();
        let reading = open();
        reading.put(&adult1(), &session).unwrap();
        std::thread::scope(|s| {
            let held = reading.lock.hold(|| {
                let reset = s.spawn(|| open().clear());
                // The reset's first removal, which does not wait.
                let started = std::time::Instant::now();
                while reading.vault.contains(&entry(&adult1()))? {
                    assert!(started.elapsed().as_secs() < 10, "the reset removed nothing");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                reading.put(&adult1(), &session)?;
                Ok(reset)
            });
            assert_eq!(held.unwrap().join().unwrap().unwrap(), 1);
        });
        assert!(open().get(&adult1()).unwrap().is_none());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// `profiles leftovers` lists and deletes sessions no profile has, and
    /// leaves a configured profile's.
    #[test]
    fn leftovers_are_sessions_no_profile_has() {
        let dir = temp_dir("leftovers");
        let store = SessionStore::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let config: Profiles = serde_json::from_str(r#"{"adult1":{}}"#).unwrap();
        for entry in ["adult1/session", "adult1.0/session", "session"] {
            store.vault.put(entry, &Secret::new("{}")).unwrap();
        }
        let list = || {
            let mut found = Leftovers::new(BIN, &config).unwrap();
            store.leftovers(&LeftoversArgs::default(), &mut found).unwrap();
            found.list().leftovers
        };
        assert_eq!(list().len(), 1);
        assert_eq!(list()[0].storage_name.as_str(), "adult1.0");
        store.remove_leftover(&list()[0]).unwrap();
        assert!(list().is_empty());
        assert_eq!(store.vault.names().unwrap(), ["adult1/session", "session"]);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
