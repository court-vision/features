//! What `cv` keeps between runs, in `~/.config/cv` (or `$XDG_CONFIG_HOME/cv`): the token each API
//! gave this terminal (`auth.json`), and what the shell remembers (`state.json`: its history, the
//! place the prompt was in, the chat `dime -c` follows). Both are yours alone to read.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// This terminal's sign-in to one API.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub token: String,
    pub email: String,
    /// What this terminal is called on the Account desk.
    pub name: String,
}

/// The token stays out of whatever prints an account.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// What the shell remembers, under the names it keeps it by (its `persist` call).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Kept {
    pub history: Vec<String>,
    pub cwd: Option<Vec<String>>,
    pub dime_last: std::collections::HashMap<String, i64>,
}

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn from_env() -> Result<Store, String> {
        let set = |k: &str| {
            std::env::var_os(k)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let config = set("XDG_CONFIG_HOME")
            .or_else(|| set("HOME").map(|h| h.join(".config")))
            .or_else(|| set("USERPROFILE").map(|h| h.join(".config")))
            .ok_or("no home folder to keep the sign-in in: set HOME")?;
        Ok(Store::at(config.join("cv")))
    }

    pub fn at(dir: PathBuf) -> Store {
        Store { dir }
    }

    /// This terminal's sign-in to the API at `base`, if it has one.
    pub fn account(&self, base: &str) -> Option<Account> {
        self.accounts()
            .ok()?
            .remove(base)
            .filter(|a| !a.token.is_empty())
    }

    pub fn sign_in(&self, base: &str, account: Account) -> io::Result<()> {
        let _alone = self.alone()?;
        let mut all = self.accounts()?;
        all.insert(base.into(), account);
        self.write("auth.json", &all)
    }

    pub fn sign_out(&self, base: &str) -> io::Result<()> {
        let _alone = self.alone()?;
        let mut all = self.accounts()?;
        if all.remove(base).is_none() {
            return Ok(());
        }
        self.write("auth.json", &all)
    }

    /// Has `auth.json` to itself while it is read and written again (until the file this gives
    /// closes): another cv signing in at the same moment waits, so neither drops the other's.
    fn alone(&self) -> io::Result<fs::File> {
        make_private_dir(&self.dir)?;
        let mut open = fs::OpenOptions::new();
        open.write(true).create(true).truncate(false);
        let file = owner_only(&mut open).open(self.dir.join("auth.lock"))?;
        // A disk that has no locks (some network homes) goes without.
        let _ = file.lock();
        Ok(file)
    }

    fn accounts(&self) -> io::Result<BTreeMap<String, Account>> {
        match fs::read_to_string(self.dir.join("auth.json")) {
            // A file someone broke by hand holds no sign-in; the next one writes it whole again.
            Ok(text) => Ok(serde_json::from_str(&text).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e),
        }
    }

    pub fn kept(&self) -> Kept {
        fs::read_to_string(self.dir.join("state.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Keeps what the shell's `persist` call says.
    pub fn keep(&self, state: &Value) -> io::Result<()> {
        self.write("state.json", state)
    }

    /// Writes a file whole or not at all, for its owner's eyes only.
    fn write(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        make_private_dir(&self.dir)?;
        let tmp = self.dir.join(format!("{name}.{}.tmp", std::process::id()));
        let text = serde_json::to_string_pretty(value)?;
        let written = private_file(&tmp)
            .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
            .and_then(|()| fs::rename(&tmp, self.dir.join(name)));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }
}

#[cfg(unix)]
fn make_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if dir.is_dir() {
        return fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn make_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

fn private_file(path: &Path) -> io::Result<fs::File> {
    // One left by a run that was killed goes first, so the file is always made anew.
    let _ = fs::remove_file(path);
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    owner_only(&mut open).open(path)
}

/// A file made this way is its owner's alone to read.
fn owner_only(open: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("cv-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Store::at(dir.join("cv"))
    }

    fn account(token: &str) -> Account {
        Account {
            token: token.into(),
            email: "a@b.c".into(),
            name: "laptop (Linux)".into(),
        }
    }

    #[test]
    fn a_token_belongs_to_one_api() {
        let s = store("token");
        assert_eq!(s.account("https://a"), None);
        s.sign_in("https://a", account("cvt_1")).unwrap();
        s.sign_in("http://localhost:8000", account("cvt_2"))
            .unwrap();
        assert_eq!(s.account("https://a"), Some(account("cvt_1")));
        assert_eq!(s.account("https://b"), None);
        s.sign_out("https://a").unwrap();
        assert_eq!(s.account("https://a"), None);
        assert_eq!(s.account("http://localhost:8000"), Some(account("cvt_2")));
        assert!(!format!("{:?}", account("cvt_1")).contains("cvt_1"));
    }

    #[cfg(unix)]
    #[test]
    fn only_you_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let s = store("mode");
        s.sign_in("https://a", account("cvt_1")).unwrap();
        s.keep(&json!({ "history": ["ls"] })).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&s.dir), 0o700);
        assert_eq!(mode(&s.dir.join("auth.json")), 0o600);
        assert_eq!(mode(&s.dir.join("auth.lock")), 0o600);
        assert_eq!(mode(&s.dir.join("state.json")), 0o600);
        // Nothing half written is left beside them.
        assert_eq!(fs::read_dir(&s.dir).unwrap().count(), 3);
    }

    #[test]
    fn two_sign_ins_at_once_both_stay() {
        let s = store("both");
        std::thread::scope(|scope| {
            for i in 0..8 {
                let s = &s;
                scope.spawn(move || {
                    s.sign_in(&format!("https://{i}"), account("cvt_1"))
                        .unwrap()
                });
            }
        });
        for i in 0..8 {
            assert!(s.account(&format!("https://{i}")).is_some(), "{i}");
        }
    }

    #[test]
    fn the_shell_reads_back_what_it_kept() {
        let s = store("state");
        assert_eq!(s.kept(), Kept::default());
        s.keep(&json!({ "history": ["ls", "cd finest"], "cwd": ["week", "finest"], "dimeLast": { "u:21": 7 } }))
            .unwrap();
        let k = s.kept();
        assert_eq!(k.history, vec!["ls", "cd finest"]);
        assert_eq!(k.cwd, Some(vec!["week".into(), "finest".into()]));
        assert_eq!(k.dime_last["u:21"], 7);
    }
}
