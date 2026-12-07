//! Where the bridge keeps bearer tokens. Two slots, one per purpose:
//! - the **device** token (sync's sign-in, `POST /api/auth/token`, and its refreshes): kept in Windows Credential
//!   Manager (generic credential, DPAPI-protected for this Windows user) under `com.onelifestack.desktop/<server origin>`,
//!   so it survives Quit and restart. Never a plain file.
//! - the **pairing** token (`GET /api/pair/{id}` mints one once): in memory only, and it becomes the device token only
//!   when the pairing completes (the bridge decides that, `bridge.rs`). A pairing never overwrites a sync token.
//!
//! Elsewhere than Windows the device slot is in memory (Windows is the only target for now).
use std::sync::Mutex;

use url::Url;

/// The service part of the Credential Manager target name: the app's identifier. Every target is made with [`prefix`],
/// which is this in a release build.
pub const TARGET_PREFIX: &str = "com.onelifestack.desktop/";
/// What a debug build uses when `OLS_CRED_PREFIX` is set but would land under the app's own targets (issue #19).
pub const LAB_PREFIX: &str = "com.onelifestack.desktop.lab/";

/// The prefix of every Credential Manager target this run uses (tokens, device id, device account, settings).
///
/// Debug builds only (the window check's lab, like `OLS_API_BASE`): `OLS_CRED_PREFIX` replaces [`TARGET_PREFIX`], so a
/// lab run never reads or writes the owner's own targets (Credential Manager is per Windows user, and the lab runs as
/// the owner, issue #19). A release build never reads it. Read once per run.
pub fn prefix() -> &'static str {
    static PREFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PREFIX.get_or_init(|| {
        #[cfg(debug_assertions)]
        let env = std::env::var("OLS_CRED_PREFIX").ok();
        #[cfg(not(debug_assertions))]
        let env: Option<String> = None;
        resolve_prefix(env.as_deref(), cfg!(debug_assertions))
    })
}

/// [`prefix`]'s rule: in a debug build a chosen prefix wins, ending in `/`; one that is empty or under the app's own
/// targets becomes [`LAB_PREFIX`] (never the owner's). A release build always has [`TARGET_PREFIX`].
pub fn resolve_prefix(env: Option<&str>, debug: bool) -> String {
    match env.map(str::trim) {
        Some(p) if debug => {
            let p = if p.ends_with('/') { p.to_string() } else { format!("{p}/") };
            // Credential Manager's target names are case-insensitive
            if p.len() <= 1 || p.to_ascii_lowercase().starts_with(TARGET_PREFIX) {
                LAB_PREFIX.to_string()
            } else {
                p
            }
        }
        _ => TARGET_PREFIX.to_string(),
    }
}
/// What the page gets instead of a token that is not a JWT (and a JWT's signature is replaced with).
pub const HELD: &str = "held-by-the-app";
/// The pairing slot's stand-in for a token that is not a JWT: unlike the device's, so the bridge can tell them apart.
pub const HELD_PAIRING: &str = "held-by-the-app-for-pairing";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Device,
    Pairing,
}

pub trait TokenStore: Send + Sync {
    fn get(&self) -> Option<String>;
    fn set(&self, token: Option<String>);
}

/// A slot that lasts until Quit (the pairing slot; tests).
#[derive(Default)]
pub struct MemoryTokenStore(Mutex<Option<String>>);
impl TokenStore for MemoryTokenStore {
    fn get(&self) -> Option<String> {
        self.0.lock().ok().and_then(|t| t.clone())
    }
    fn set(&self, token: Option<String>) {
        if let Ok(mut t) = self.0.lock() {
            *t = token;
        }
    }
}

/// The Credential Manager target for a server: `com.onelifestack.desktop/https://host:port`.
pub fn target_name(base: &Url) -> String {
    format!("{}{}", prefix(), base.origin().ascii_serialization())
}

/// What the page holds instead of a token. A JWT keeps its header and claims (not secret; the pinned SPA reads the `sid`
/// claim) and loses its signature, so the page holds nothing the server would accept. Anything else is replaced whole,
/// with a stand-in that says which slot it stands for.
pub fn page_token(token: &str, slot: Slot) -> String {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
        format!("{}.{}.{HELD}", parts[0], parts[1])
    } else if slot == Slot::Pairing {
        HELD_PAIRING.to_string()
    } else {
        HELD.to_string()
    }
}

/// A secret store keyed by target name (Credential Manager on Windows; a fake in tests).
pub trait Vault: Send + Sync {
    fn read(&self, target: &str) -> Result<Option<String>, String>;
    fn write(&self, target: &str, secret: &str) -> Result<(), String>;
    /// Deleting what isn't there is fine.
    fn delete(&self, target: &str) -> Result<(), String>;
}

/// The device slot: loaded from the vault once at start, written through on every change. A vault failure is logged
/// with the target name and leaves the slot empty (sync asks to sign in again), so what is used and what a restart
/// loads never differ.
pub struct PersistentTokenStore<V: Vault> {
    vault: V,
    target: String,
    cache: Mutex<Option<String>>,
}

impl<V: Vault> PersistentTokenStore<V> {
    /// An empty secret is a tombstone (a delete that failed): it counts as none, and the delete is tried again now.
    pub fn load(vault: V, target: String) -> Self {
        let token = match vault.read(&target) {
            Ok(Some(t)) if t.is_empty() => {
                if let Err(e) = vault.delete(&target) {
                    eprintln!("token store: deleting the tombstone {target}: {e}");
                }
                None
            }
            Ok(t) => t,
            Err(e) => {
                eprintln!("token store: reading {target}: {e}");
                None
            }
        };
        Self { vault, target, cache: Mutex::new(token) }
    }

    /// Deletes the credential; when Windows refuses, writes an empty one over it (a tombstone, deleted at the next
    /// start), so a restart never loads a token that was signed out.
    fn erase(&self) {
        if let Err(e) = self.vault.delete(&self.target) {
            eprintln!("token store: deleting {}: {e}; writing a tombstone", self.target);
            if let Err(e) = self.vault.write(&self.target, "") {
                eprintln!("token store: the tombstone for {} failed too: {e}", self.target);
            }
        }
    }
}

impl<V: Vault> TokenStore for PersistentTokenStore<V> {
    fn get(&self) -> Option<String> {
        self.cache.lock().map(|t| t.clone()).unwrap_or_else(|p| p.into_inner().clone())
    }
    /// A failed write leaves the slot empty and deletes what the vault held before (else a restart would bring back an
    /// older token than the one in use); a failed delete is logged with the target, and the slot is empty all the same.
    fn set(&self, token: Option<String>) {
        // the lock is held across the write, so the vault ends up with the last value set
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let kept = match &token {
            Some(t) => match self.vault.write(&self.target, t) {
                Ok(()) => token,
                Err(e) => {
                    eprintln!("token store: writing {}: {e}; the token is not kept", self.target);
                    self.erase();
                    None
                }
            },
            None => {
                self.erase();
                None
            }
        };
        *cache = kept;
    }
}

/// Windows Credential Manager: one generic credential per target, persisted for this user on this computer.
#[cfg(windows)]
pub struct CredentialManager;

#[cfg(windows)]
mod wincred {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND, FILETIME};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    /// CRED_MAX_CREDENTIAL_BLOB_SIZE (5 * 512 bytes)
    const MAX_BLOB: usize = 2560;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(what: &str) -> String {
        // SAFETY: reads this thread's last-error value; no pointers involved.
        let code = unsafe { GetLastError() };
        format!("{what} failed (Windows error {code})")
    }

    pub fn write(target: &str, secret: &str) -> Result<(), String> {
        let blob = secret.as_bytes();
        if blob.len() > MAX_BLOB {
            return Err(format!("token too long for Credential Manager ({} bytes)", blob.len()));
        }
        let mut name = wide(target);
        let mut user = wide("OneLifeStack");
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user.as_mut_ptr(),
        };
        // SAFETY: every pointer in `cred` points into `name`, `user` or `blob`, which outlive the call; CredWriteW only
        // reads them.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            Err(last_error("CredWriteW"))
        } else {
            Ok(())
        }
    }

    pub fn read(target: &str) -> Result<Option<String>, String> {
        let name = wide(target);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call; `found` receives a buffer that
        // Windows allocates and that is freed below with CredFree.
        let ok = unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if ok == 0 {
            // SAFETY: as in last_error
            let code = unsafe { GetLastError() };
            return if code == ERROR_NOT_FOUND { Ok(None) } else { Err(format!("CredReadW failed (Windows error {code})")) };
        }
        // SAFETY: CredReadW succeeded, so `found` points to a valid CREDENTIALW whose blob is CredentialBlobSize bytes
        // (or null when that is 0). The bytes are copied before the buffer is freed, once.
        let bytes = unsafe {
            let c = &*found;
            let b = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(found as *const _);
            b
        };
        // an empty secret is a tombstone (PersistentTokenStore::erase): handed back as "", so the store deletes it
        String::from_utf8(bytes).map(Some).map_err(|_| "the stored token is not text".to_string())
    }

    /// The target names (never the secrets) of this user's credentials that start with `prefix`.
    pub fn list(prefix: &str) -> Result<Vec<String>, String> {
        let filter = wide(&format!("{prefix}*"));
        let mut count: u32 = 0;
        let mut found: *mut *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `filter` is a NUL-terminated UTF-16 string that outlives the call; `found` receives an array of `count`
        // credential pointers that Windows allocates as one buffer, freed below with CredFree.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut found) };
        if ok == 0 {
            // SAFETY: as in last_error
            let code = unsafe { GetLastError() };
            return if code == ERROR_NOT_FOUND { Ok(Vec::new()) } else { Err(format!("CredEnumerateW failed (Windows error {code})")) };
        }
        let mut names = Vec::with_capacity(count as usize);
        // SAFETY: CredEnumerateW succeeded, so `found` points to `count` valid CREDENTIALW pointers whose TargetName is a
        // NUL-terminated UTF-16 string (or null). The names are copied before the buffer is freed, once.
        unsafe {
            for i in 0..count as usize {
                let c = &**found.add(i);
                if c.TargetName.is_null() {
                    continue;
                }
                let mut n = 0;
                while *c.TargetName.add(n) != 0 {
                    n += 1;
                }
                names.push(String::from_utf16_lossy(std::slice::from_raw_parts(c.TargetName, n)));
            }
            CredFree(found as *const _);
        }
        // the filter's `*` is Windows' own matching: only the exact prefix counts
        names.retain(|n| n.starts_with(prefix));
        Ok(names)
    }

    pub fn delete(target: &str) -> Result<(), String> {
        let name = wide(target);
        // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
        let ok = unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            // SAFETY: as in last_error
            let code = unsafe { GetLastError() };
            if code != ERROR_NOT_FOUND {
                return Err(format!("CredDeleteW failed (Windows error {code})"));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Vault for CredentialManager {
    fn read(&self, target: &str) -> Result<Option<String>, String> {
        wincred::read(target)
    }
    fn write(&self, target: &str, secret: &str) -> Result<(), String> {
        wincred::write(target, secret)
    }
    fn delete(&self, target: &str) -> Result<(), String> {
        wincred::delete(target)
    }
}

/// The device slot for this server: Credential Manager on Windows, memory elsewhere.
pub fn device_store(base: &Url) -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        Box::new(PersistentTokenStore::load(CredentialManager, target_name(base)))
    }
    #[cfg(not(windows))]
    {
        let _ = base;
        Box::new(MemoryTokenStore::default())
    }
}

/// The Credential Manager target of this computer's device id on a server (`com.onelifestack.desktop/device-id/<origin>`):
/// not a secret, kept beside the token; an unlink is judged on it (bridge.rs, issue #29).
pub fn device_id_target(base: &Url) -> String {
    format!("{}device-id/{}", prefix(), base.origin().ascii_serialization())
}

/// This computer's device id on the server: Credential Manager on Windows, memory elsewhere.
pub fn device_id_store(base: &Url) -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        Box::new(PersistentTokenStore::load(CredentialManager, device_id_target(base)))
    }
    #[cfg(not(windows))]
    {
        let _ = base;
        Box::new(MemoryTokenStore::default())
    }
}

/// The Credential Manager target of the account this computer's device was registered with
/// (`com.onelifestack.desktop/device-account/<origin>`): not a secret; an unlink is judged only when it is the account
/// signed in.
pub fn paired_account_target(base: &Url) -> String {
    format!("{}device-account/{}", prefix(), base.origin().ascii_serialization())
}

/// The Credential Manager target of the self sign-out mark (`com.onelifestack.desktop/signed-out-here/<origin>`): the
/// device id this computer itself unlinked or signed out from (issue #29). Not a secret.
pub fn signed_out_here_target(base: &Url) -> String {
    format!("{}signed-out-here/{}", prefix(), base.origin().ascii_serialization())
}

/// The self sign-out mark's slot: Credential Manager on Windows (so it outlives a crash), memory elsewhere.
pub fn signed_out_here_store(base: &Url) -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        Box::new(PersistentTokenStore::load(CredentialManager, signed_out_here_target(base)))
    }
    #[cfg(not(windows))]
    {
        let _ = base;
        Box::new(MemoryTokenStore::default())
    }
}

/// The Credential Manager target of the account's refresh token (`com.onelifestack.desktop/refresh/<accounts origin>`):
/// the sign-in through accounts (account.rs), kept so the app stays signed in across restarts and updates.
pub fn refresh_target(accounts: &Url) -> String {
    format!("{}refresh/{}", prefix(), accounts.origin().ascii_serialization())
}

/// The refresh token's slot: Credential Manager on Windows, memory elsewhere.
pub fn refresh_store(accounts: &Url) -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        Box::new(PersistentTokenStore::load(CredentialManager, refresh_target(accounts)))
    }
    #[cfg(not(windows))]
    {
        let _ = accounts;
        Box::new(MemoryTokenStore::default())
    }
}

/// Whether a target is a leftover of an earlier lab run (issue #19): under the app's own [`TARGET_PREFIX`], a bare
/// token, `device-id/`, `device-account/`, `refresh/` or `signed-out-here/` target whose server is `http://127.0.0.1:<port>` or
/// `http://localhost:<port>`. Settings and every other target are never leftovers.
pub fn is_loopback_leftover(target: &str) -> bool {
    let Some(rest) = target.strip_prefix(TARGET_PREFIX) else { return false };
    let origin = ["device-id/", "device-account/", "refresh/", "signed-out-here/"].iter().find_map(|p| rest.strip_prefix(p)).unwrap_or(rest);
    let Some(port) = origin.strip_prefix("http://127.0.0.1:").or_else(|| origin.strip_prefix("http://localhost:")) else {
        return false;
    };
    !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
}

/// At start: deletes the lab leftovers among `targets` (the names under [`TARGET_PREFIX`]), except the targets of
/// `keep` (the server and accounts this run talks to: a debug build run by hand on a local server keeps its sign-in).
/// Only when this run's [`prefix`] is the app's own: a lab run never touches the app's targets. Returns what was deleted.
pub fn sweep_leftovers(vault: &dyn Vault, run_prefix: &str, targets: &[String], keep: &[&Url]) -> Vec<String> {
    if run_prefix != TARGET_PREFIX {
        return Vec::new();
    }
    // what follows the prefix in this run's own server's (and accounts') targets
    let kept: Vec<String> = keep
        .iter()
        .flat_map(|k| {
            let origin = k.origin().ascii_serialization();
            [
                origin.clone(),
                format!("device-id/{origin}"),
                format!("device-account/{origin}"),
                format!("refresh/{origin}"),
                format!("signed-out-here/{origin}"),
            ]
        })
        .collect();
    let ours = |t: &str| t.strip_prefix(TARGET_PREFIX).is_some_and(|rest| kept.iter().any(|k| k == rest));
    let mut gone = Vec::new();
    for t in targets.iter().filter(|t| is_loopback_leftover(t) && !ours(t)) {
        match vault.delete(t) {
            Ok(()) => gone.push(t.clone()),
            Err(e) => eprintln!("leftovers: deleting {t}: {e}"),
        }
    }
    gone
}

/// The lab leftovers of earlier runs go (issue #19): Credential Manager's targets under the app's own prefix, listed,
/// and [`sweep_leftovers`] on them. Nothing elsewhere than Windows.
pub fn sweep_leftovers_at_start(base: &Url, accounts: &Url) {
    #[cfg(windows)]
    {
        if prefix() != TARGET_PREFIX {
            return;
        }
        match wincred::list(TARGET_PREFIX) {
            Ok(names) => {
                for t in sweep_leftovers(&CredentialManager, prefix(), &names, &[base, accounts]) {
                    eprintln!("leftovers: deleted {t}");
                }
            }
            Err(e) => eprintln!("leftovers: listing {TARGET_PREFIX}*: {e}"),
        }
    }
    #[cfg(not(windows))]
    let _ = (base, accounts);
}

/// The account the device was paired with: Credential Manager on Windows, memory elsewhere.
pub fn paired_account_store(base: &Url) -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        Box::new(PersistentTokenStore::load(CredentialManager, paired_account_target(base)))
    }
    #[cfg(not(windows))]
    {
        let _ = base;
        Box::new(MemoryTokenStore::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// A vault in memory that counts its calls; shared so a second store can "start again" on the same contents.
    #[derive(Clone, Default)]
    struct FakeVault(Arc<Mutex<HashMap<String, String>>>);
    impl Vault for FakeVault {
        fn read(&self, target: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(target).cloned())
        }
        fn write(&self, target: &str, secret: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(target.into(), secret.into());
            Ok(())
        }
        fn delete(&self, target: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(target);
            Ok(())
        }
    }

    struct BrokenVault;
    impl Vault for BrokenVault {
        fn read(&self, _: &str) -> Result<Option<String>, String> {
            Err("locked".into())
        }
        fn write(&self, _: &str, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
    }

    #[test]
    fn target_name_is_the_app_and_the_server_origin() {
        let u = Url::parse("https://homelab.tail38d2ad.ts.net:8445/").unwrap();
        assert_eq!(target_name(&u), "com.onelifestack.desktop/https://homelab.tail38d2ad.ts.net:8445");
        assert_eq!(target_name(&Url::parse("http://127.0.0.1:8080").unwrap()), "com.onelifestack.desktop/http://127.0.0.1:8080");
    }

    #[test]
    fn stored_tokens_load_again_after_a_restart() {
        let v = FakeVault::default();
        let s = PersistentTokenStore::load(v.clone(), "t/1".into());
        assert_eq!(s.get(), None);
        s.set(Some("device-secret".into()));
        assert_eq!(v.0.lock().unwrap().get("t/1").map(String::as_str), Some("device-secret"));
        drop(s);
        // Quit, start: a new store on the same vault has it
        let again = PersistentTokenStore::load(v.clone(), "t/1".into());
        assert_eq!(again.get().as_deref(), Some("device-secret"));
    }

    #[test]
    fn forgetting_deletes_the_credential() {
        let v = FakeVault::default();
        let s = PersistentTokenStore::load(v.clone(), "t/2".into());
        s.set(Some("x".into()));
        s.set(None);
        assert!(v.0.lock().unwrap().is_empty());
        assert_eq!(PersistentTokenStore::load(v, "t/2".into()).get(), None);
    }

    #[test]
    fn each_server_has_its_own_credential() {
        let v = FakeVault::default();
        PersistentTokenStore::load(v.clone(), "a".into()).set(Some("for-a".into()));
        assert_eq!(PersistentTokenStore::load(v, "b".into()).get(), None);
    }

    #[test]
    fn a_vault_that_fails_keeps_no_token() {
        // follow-up 10 (replaces "still keeps the token for this run"): a token Credential Manager didn't take is not
        // used either, so what is in use and what comes back after a restart can't differ
        let s = PersistentTokenStore::load(BrokenVault, "t".into());
        assert_eq!(s.get(), None);
        s.set(Some("k".into()));
        assert_eq!(s.get(), None);
        s.set(None);
        assert_eq!(s.get(), None);
    }

    /// Writes fail, reads and deletes work: the old credential is there from before.
    #[derive(Clone, Default)]
    struct WriteFails(FakeVault);
    impl Vault for WriteFails {
        fn read(&self, target: &str) -> Result<Option<String>, String> {
            self.0.read(target)
        }
        fn write(&self, _: &str, _: &str) -> Result<(), String> {
            Err("Windows error 1312".into())
        }
        fn delete(&self, target: &str) -> Result<(), String> {
            self.0.delete(target)
        }
    }

    #[test]
    fn a_failed_write_clears_the_slot_and_deletes_the_old_credential() {
        let v = WriteFails::default();
        v.0.write("t/w", "old-token").unwrap();
        let s = PersistentTokenStore::load(v.clone(), "t/w".into());
        assert_eq!(s.get().as_deref(), Some("old-token"));
        s.set(Some("new-token".into()));
        assert_eq!(s.get(), None, "a token the vault didn't take is not used");
        assert_eq!(v.read("t/w"), Ok(None), "the old token would come back after a restart");
        assert_eq!(PersistentTokenStore::load(v, "t/w".into()).get(), None);
    }

    /// Deletes fail while `failing` is set; reads and writes work.
    #[derive(Clone, Default)]
    struct DeleteFails(FakeVault, Arc<std::sync::atomic::AtomicBool>);
    impl Vault for DeleteFails {
        fn read(&self, target: &str) -> Result<Option<String>, String> {
            self.0.read(target)
        }
        fn write(&self, target: &str, secret: &str) -> Result<(), String> {
            self.0.write(target, secret)
        }
        fn delete(&self, target: &str) -> Result<(), String> {
            if self.1.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("Windows error 5".into());
            }
            self.0.delete(target)
        }
    }

    #[test]
    fn a_failed_delete_does_not_bring_the_token_back_after_a_restart() {
        // PR #8 follow-up 9: the delete failed, so a tombstone (an empty secret) is written over it, and the next start
        // treats it as none and deletes it then
        let v = DeleteFails::default();
        v.1.store(true, std::sync::atomic::Ordering::SeqCst);
        let s = PersistentTokenStore::load(v.clone(), "t/d".into());
        s.set(Some("signed-out-token-9d9d".into()));
        s.set(None);
        assert_eq!(s.get(), None);
        assert_eq!(PersistentTokenStore::load(v.clone(), "t/d".into()).get(), None, "the token came back after a restart");
        // the next start, deletes work again: the tombstone goes
        v.1.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(PersistentTokenStore::load(v.clone(), "t/d".into()).get(), None);
        assert!(v.0 .0.lock().unwrap().is_empty(), "the tombstone was left");
    }

    #[test]
    fn a_release_build_always_uses_the_apps_own_prefix() {
        // issue #19: OLS_CRED_PREFIX is a debug build's only
        assert_eq!(resolve_prefix(None, false), "com.onelifestack.desktop/");
        assert_eq!(resolve_prefix(Some("com.onelifestack.desktop.lab/"), false), "com.onelifestack.desktop/");
        assert_eq!(resolve_prefix(None, true), "com.onelifestack.desktop/", "a debug build run by hand is the app");
        let src = include_str!("tokens.rs");
        let body = src.split("pub fn prefix()").nth(1).unwrap().split("pub fn resolve_prefix").next().unwrap();
        assert!(body.contains("#[cfg(not(debug_assertions))]\n        let env: Option<String> = None;"), "a release build reads no variable");
        // with no variable in the test run, every target is the app's own (a variable in the developer's shell: the lab's)
        if std::env::var_os("OLS_CRED_PREFIX").is_none() {
            assert_eq!(prefix(), TARGET_PREFIX);
        }
    }

    #[test]
    fn a_debug_run_with_the_variable_never_lands_under_the_apps_own_targets() {
        let lab = resolve_prefix(Some("com.onelifestack.desktop.lab/"), true);
        assert_eq!(lab, "com.onelifestack.desktop.lab/");
        assert_eq!(resolve_prefix(Some("ols-lab-1234"), true), "ols-lab-1234/");
        // anything that would land under the app's own targets becomes the lab's
        for bad in ["", " ", "/", "com.onelifestack.desktop/", "com.onelifestack.desktop", "com.onelifestack.desktop/x/", "COM.OneLifeStack.Desktop/"] {
            assert_eq!(resolve_prefix(Some(bad), true), LAB_PREFIX, "{bad:?}");
        }
        assert!(!LAB_PREFIX.starts_with(TARGET_PREFIX));
        // every target is made from prefix(), never from TARGET_PREFIX itself (the settings' too)
        for (file, src) in [("tokens.rs", include_str!("tokens.rs")), ("tracking.rs", include_str!("tracking.rs"))] {
            let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
            assert!(!code.contains(concat!("format!(\"{", "TARGET_PREFIX}")), "{file} makes a target from TARGET_PREFIX");
        }
    }

    #[test]
    fn only_loopback_lab_leftovers_are_swept() {
        for t in [
            "com.onelifestack.desktop/http://127.0.0.1:49676",
            "com.onelifestack.desktop/device-id/http://127.0.0.1:49676",
            "com.onelifestack.desktop/device-account/http://127.0.0.1:49676",
            "com.onelifestack.desktop/http://localhost:8080",
            "com.onelifestack.desktop/device-id/http://localhost:1",
            "com.onelifestack.desktop/refresh/http://127.0.0.1:49677",
            "com.onelifestack.desktop/signed-out-here/http://127.0.0.1:49676",
        ] {
            assert!(is_loopback_leftover(t), "{t}");
        }
        for t in [
            "com.onelifestack.desktop/https://homelab.tail38d2ad.ts.net:8445",
            "com.onelifestack.desktop/device-id/https://homelab.tail38d2ad.ts.net:8445",
            "com.onelifestack.desktop/refresh/https://homelab.tail38d2ad.ts.net:8447",
            "com.onelifestack.desktop/signed-out-here/https://homelab.tail38d2ad.ts.net:8445",
            "com.onelifestack.desktop/settings/tracking",
            "com.onelifestack.desktop/settings/ignored-apps",
            "com.onelifestack.desktop/settings/paused-until",
            "com.onelifestack.desktop/https://127.0.0.1:49676",
            "com.onelifestack.desktop/http://127.0.0.1",
            "com.onelifestack.desktop/http://127.0.0.1:",
            "com.onelifestack.desktop/http://127.0.0.1:80/x",
            "com.onelifestack.desktop/http://127.0.0.10:80",
            "com.onelifestack.desktop/http://localhost.example:80",
            "com.onelifestack.desktop/other/http://127.0.0.1:80",
            "com.onelifestack.desktop.lab/http://127.0.0.1:49676",
            "com.onelifestack.desktop.test/http://127.0.0.1:49676",
            "other/http://127.0.0.1:49676",
        ] {
            assert!(!is_loopback_leftover(t), "{t}");
        }
    }

    #[test]
    fn the_sweep_deletes_the_leftovers_and_nothing_else() {
        let v = FakeVault::default();
        let keep = [
            "com.onelifestack.desktop/https://homelab.tail38d2ad.ts.net:8445",
            "com.onelifestack.desktop/device-id/https://homelab.tail38d2ad.ts.net:8445",
            "com.onelifestack.desktop/device-account/https://homelab.tail38d2ad.ts.net:8445",
            "com.onelifestack.desktop/settings/tracking",
            "com.onelifestack.desktop/refresh/https://homelab.tail38d2ad.ts.net:8447",
            "com.onelifestack.desktop/http://127.0.0.1:5000",
            "com.onelifestack.desktop/device-id/http://127.0.0.1:5000",
            "com.onelifestack.desktop/refresh/http://127.0.0.1:5001",
            "com.onelifestack.desktop/signed-out-here/http://127.0.0.1:5000",
        ];
        let gone = [
            "com.onelifestack.desktop/signed-out-here/http://127.0.0.1:49676",
            "com.onelifestack.desktop/device-id/http://127.0.0.1:49676",
            "com.onelifestack.desktop/device-account/http://127.0.0.1:49676",
            "com.onelifestack.desktop/http://localhost:3000",
            "com.onelifestack.desktop/refresh/http://127.0.0.1:49677",
        ];
        for t in keep.iter().chain(gone.iter()) {
            v.write(t, "x").unwrap();
        }
        let names: Vec<String> = v.0.lock().unwrap().keys().cloned().collect();
        // this run talks to 127.0.0.1:5000 with accounts on :5001 (a debug build run by hand): its own sign-in stays
        let base = Url::parse("http://127.0.0.1:5000").unwrap();
        let accounts = Url::parse("http://127.0.0.1:5001").unwrap();
        let keep_urls = [&base, &accounts];
        // a lab run (another prefix) touches nothing of the app's
        assert!(sweep_leftovers(&v, LAB_PREFIX, &names, &keep_urls).is_empty());
        assert_eq!(v.0.lock().unwrap().len(), keep.len() + gone.len());
        let mut deleted = sweep_leftovers(&v, TARGET_PREFIX, &names, &keep_urls);
        deleted.sort();
        let mut want: Vec<String> = gone.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(deleted, want);
        let mut left: Vec<String> = v.0.lock().unwrap().keys().cloned().collect();
        left.sort();
        let mut kept: Vec<String> = keep.iter().map(|s| s.to_string()).collect();
        kept.sort();
        assert_eq!(left, kept, "the tracking answer and the real server's sign-in stay");
        assert!(include_str!("lib.rs").contains("tokens::sweep_leftovers_at_start(&base, &accounts);"), "the app sweeps at start");
    }

    #[test]
    fn stand_ins_say_which_slot() {
        assert_eq!(page_token("opaque", Slot::Device), HELD);
        assert_eq!(page_token("opaque", Slot::Pairing), HELD_PAIRING);
        assert_eq!(page_token("a.b.c", Slot::Pairing), "a.b.held-by-the-app");
        assert_eq!(page_token("a.b", Slot::Device), HELD);
    }

    /// The real Credential Manager, under a test-only target (never the app's own name), cleaned up after.
    #[cfg(windows)]
    #[test]
    fn credential_manager_stores_loads_and_deletes() {
        let target = format!("com.onelifestack.desktop.test/{}-{}", std::process::id(), line!());
        assert!(!target.starts_with(TARGET_PREFIX), "tests never touch the app's own credentials");
        let _ = wincred::delete(&target);
        assert_eq!(wincred::read(&target), Ok(None));
        let s = PersistentTokenStore::load(CredentialManager, target.clone());
        s.set(Some("planted-device-token-5c1e".into()));
        assert_eq!(wincred::read(&target).unwrap().as_deref(), Some("planted-device-token-5c1e"));
        assert_eq!(PersistentTokenStore::load(CredentialManager, target.clone()).get().as_deref(), Some("planted-device-token-5c1e"));
        s.set(None);
        assert_eq!(wincred::read(&target), Ok(None));
        assert_eq!(wincred::delete(&target), Ok(()), "deleting what isn't there is fine");
        // a tombstone (follow-up 9): read back as "", none to the store, and gone after the load
        wincred::write(&target, "").unwrap();
        assert_eq!(wincred::read(&target).unwrap().as_deref(), Some(""));
        assert_eq!(PersistentTokenStore::load(CredentialManager, target.clone()).get(), None);
        assert_eq!(wincred::read(&target), Ok(None));
    }

    /// Listing by prefix, on the real Credential Manager under a test-only prefix (never the app's own).
    #[cfg(windows)]
    #[test]
    fn credential_manager_lists_names_under_a_prefix() {
        let p = format!("com.onelifestack.desktop.test-list-{}/", std::process::id());
        assert!(!p.starts_with(TARGET_PREFIX));
        let a = format!("{p}device-id/http://127.0.0.1:1");
        let b = format!("{p}settings/tracking");
        wincred::write(&a, "x").unwrap();
        wincred::write(&b, "on").unwrap();
        let mut names = wincred::list(&p).unwrap();
        names.sort();
        let _ = wincred::delete(&a);
        let _ = wincred::delete(&b);
        assert_eq!(names, vec![a, b]);
        assert_eq!(wincred::list(&p), Ok(Vec::new()), "none left: an empty list, not an error");
    }
}
