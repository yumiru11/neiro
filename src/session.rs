//! 按平台隔离的会话与设备身份持久化。
//!
//! - 文件格式为 JSON（`~/.neiro/session.json`，可用 `--session-file` / `NEIRO_SESSION_FILE` 覆盖）；
//! - `platforms.standard` 与 `platforms.lite` 完全独立，设备 `guid/mid/dev/dfid` 与 token 互不覆盖；
//! - 会话文件使用同目录临时文件提交，Unix 下从创建起使用私有权限。
//! - 独立锁文件保护跨进程的读取、修改和提交。

use crate::crypto::{md5_hex, mid_from_guid, random_alnum};
use crate::error::{Error, Result};
use crate::platform::Platform;
use crate::tf;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn de_u64_loose<'de, D>(d: D) -> std::result::Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

fn random_mac() -> String {
    let mut bytes = [0u8; 6];
    bytes[0] = 0x02; // locally administered unicast
    for b in &mut bytes[1..] {
        *b = (rand::RngCore::next_u32(&mut rand::rngs::OsRng) & 0xff) as u8;
    }
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformSession {
    pub guid: String,
    pub mid: String,
    pub dev: String,
    pub mac: String,
    #[serde(default)]
    pub dfid: String,
    #[serde(default)]
    pub token: String,
    #[serde(default, deserialize_with = "de_u64_loose")]
    pub userid: u64,
    #[serde(default)]
    pub t1: String,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

impl std::fmt::Debug for PlatformSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformSession")
            .field("guid", &self.guid)
            .field("mid", &self.mid)
            .field("dev", &self.dev)
            .field("dfid", &self.dfid)
            .field(
                "token",
                &if self.token.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .field("userid", &self.userid)
            .field("t1", &if self.t1.is_empty() { "" } else { "<redacted>" })
            .field("nickname", &self.nickname)
            .finish()
    }
}

impl Default for PlatformSession {
    fn default() -> Self {
        Self::new_device()
    }
}

impl PlatformSession {
    pub fn new_device() -> Self {
        let guid = md5_hex(Uuid::new_v4().as_bytes());
        let mid = mid_from_guid(&guid);
        Self {
            guid,
            mid,
            dev: random_alnum(10, b"1234567890ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
            mac: random_mac(),
            dfid: String::new(),
            token: String::new(),
            userid: 0,
            t1: String::new(),
            nickname: None,
            updated_at: now_secs(),
        }
    }

    pub fn is_logged_in(&self) -> bool {
        !self.token.is_empty() && self.userid != 0
    }

    pub fn dfid_or_dash(&self) -> &str {
        if self.dfid.is_empty() {
            "-"
        } else {
            &self.dfid
        }
    }

    pub fn userid_param(&self) -> String {
        if self.userid == 0 {
            "0".to_string()
        } else {
            self.userid.to_string()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    last_platform: Option<Platform>,
    #[serde(default)]
    platforms: BTreeMap<String, PlatformSession>,
}

fn default_version() -> u32 {
    1
}

impl Default for SessionFile {
    fn default() -> Self {
        Self {
            version: default_version(),
            last_platform: None,
            platforms: BTreeMap::new(),
        }
    }
}

pub struct SessionStore {
    path: PathBuf,
}

impl SessionStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let store = Self { path: path.into() };
        store.read_disk()?;
        Ok(store)
    }

    /// 构造不预先校验文件内容的句柄（供 `logout` 等需要清理损坏会话的路径使用）。
    /// 各读写方法仍会自行校验文件格式。
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn parent(&self) -> &Path {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }

    fn write_lock(&self) -> Result<fs::File> {
        let parent = self.parent();
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            dir.mode(0o700);
            options.mode(0o600);
        }
        dir.create(parent).map_err(|e| Error::io_path(parent, e))?;
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let path = parent.join(name);
        let lock = options.open(&path).map_err(|e| Error::io_path(&path, e))?;
        lock.lock().map_err(|e| Error::io_path(&path, e))?;
        Ok(lock)
    }

    fn read_disk(&self) -> Result<SessionFile> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SessionFile::default()),
            Err(e) => return Err(Error::io_path(&self.path, e)),
        };
        let file: SessionFile = serde_json::from_str(&text).map_err(|e| {
            Error::Config(tf!(
                "domain.session.corrupt_file",
                "path" => self.path.display(),
                "error" => e
            ))
        })?;
        if file.version != default_version() {
            return Err(Error::Config(tf!(
                "domain.session.unsupported_version",
                "version" => file.version
            )));
        }
        Ok(file)
    }

    fn write_disk(&self, file: &SessionFile) -> Result<()> {
        use std::io::Write;

        let mut tmp = tempfile::NamedTempFile::new_in(self.parent())
            .map_err(|e| Error::io_path(self.parent(), e))?;
        let data = serde_json::to_vec_pretty(file)
            .map_err(|e| Error::Config(tf!("domain.session.serialize_failed", "error" => e)))?;
        tmp.write_all(&data)
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|e| Error::io_path(tmp.path(), e))?;
        tmp.persist(&self.path)
            .map_err(|e| Error::io_path(&self.path, e.error))?;
        Ok(())
    }

    pub fn existing(&self, platform: Platform) -> Result<Option<PlatformSession>> {
        Ok(self.read_disk()?.platforms.remove(platform.as_str()))
    }

    pub fn snapshot(&self, platform: Platform) -> Result<PlatformSession> {
        if let Some(session) = self.existing(platform)? {
            return Ok(session);
        }
        let _lock = self.write_lock()?;
        let mut file = self.read_disk()?;
        if let Some(session) = file.platforms.get(platform.as_str()) {
            return Ok(session.clone());
        }
        let session = PlatformSession::new_device();
        file.platforms
            .insert(platform.as_str().to_owned(), session.clone());
        file.last_platform = Some(platform);
        self.write_disk(&file)?;
        Ok(session)
    }

    pub fn update<F>(&self, platform: Platform, mutate: F) -> Result<PlatformSession>
    where
        F: FnOnce(&mut PlatformSession),
    {
        let _lock = self.write_lock()?;
        let mut file = self.read_disk()?;
        if let Some(entry) = file.platforms.get_mut(platform.as_str()) {
            let before = entry.clone();
            mutate(entry);
            if *entry == before {
                return Ok(before);
            }
            entry.updated_at = now_secs();
            let out = entry.clone();
            file.last_platform = Some(platform);
            self.write_disk(&file)?;
            return Ok(out);
        }
        let mut entry = PlatformSession::default();
        mutate(&mut entry);
        entry.updated_at = now_secs();
        file.platforms
            .insert(platform.as_str().to_owned(), entry.clone());
        file.last_platform = Some(platform);
        self.write_disk(&file)?;
        Ok(entry)
    }

    /// 若会话文件内容损坏或版本不受支持，在持有写锁的情况下将其重命名为 `.bak` 备份
    /// 并重建空会话文件，返回备份路径；文件健康或不存在时不做任何改动并返回 `Ok(None)`。
    pub fn quarantine_corrupt(&self) -> Result<Option<PathBuf>> {
        let _lock = self.write_lock()?;
        match self.read_disk() {
            Ok(_) => Ok(None),
            Err(e @ Error::Io { .. }) => Err(e),
            Err(Error::Config(_)) => {
                if self.path.symlink_metadata().is_err() {
                    return Err(Error::Config(tf!(
                        "domain.session.unreadable_preserved",
                        "path" => self.path.display()
                    )));
                }
                let stamp = now_secs();
                let base = self.path.file_name().unwrap_or_default().to_string_lossy();
                let mut backup = self.parent().join(format!("{base}.{stamp}.bak"));
                for n in 1..100 {
                    if backup.symlink_metadata().is_err() {
                        break;
                    }
                    backup = self.parent().join(format!("{base}.{stamp}-{n}.bak"));
                }
                fs::rename(&self.path, &backup).map_err(|e| Error::io_path(&self.path, e))?;
                if let Err(e) = self.write_disk(&SessionFile::default()) {
                    return match fs::rename(&backup, &self.path) {
                        Ok(()) => Err(e),
                        Err(rb) => Err(Error::Config(tf!(
                            "domain.session.rebuild_failed_restore_failed",
                            "error" => e,
                            "path" => self.path.display(),
                            "restore_error" => rb,
                            "backup" => backup.display()
                        ))),
                    };
                }
                Ok(Some(backup))
            }
            Err(e) => Err(e),
        }
    }

    pub fn clear_platform(&self, platform: Platform) -> Result<bool> {
        if self.existing(platform)?.is_none() {
            return Ok(false);
        }
        let _lock = self.write_lock()?;
        let mut file = self.read_disk()?;
        let Some(entry) = file.platforms.get_mut(platform.as_str()) else {
            return Ok(false);
        };
        let had_token = !entry.token.is_empty();
        entry.token.clear();
        entry.userid = 0;
        entry.t1.clear();
        entry.nickname = None;
        entry.updated_at = now_secs();
        self.write_disk(&file)?;
        Ok(had_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn platforms_are_isolated_and_logout_keeps_device() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested/session.json");
        let store = SessionStore::open(&path).unwrap();
        let s_init = store.snapshot(Platform::Lite).unwrap();
        store
            .update(Platform::Lite, |s| {
                s.token = "lite-secret-token".into();
                s.userid = 12345;
                s.dfid = "dfid-lite".into();
            })
            .unwrap();
        store
            .update(Platform::Standard, |s| {
                s.token = "std-secret-token".into();
                s.userid = 999;
            })
            .unwrap();
        assert_eq!(
            store.snapshot(Platform::Lite).unwrap().token,
            "lite-secret-token"
        );
        assert_eq!(
            store.snapshot(Platform::Standard).unwrap().token,
            "std-secret-token"
        );
        store.clear_platform(Platform::Lite).unwrap();
        let after = store.snapshot(Platform::Lite).unwrap();
        assert!(after.token.is_empty());
        assert_eq!(after.guid, s_init.guid);
        assert_eq!(after.dev, s_init.dev);
        assert_eq!(after.dfid, "dfid-lite");
        assert_eq!(
            store.snapshot(Platform::Standard).unwrap().token,
            "std-secret-token"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("standard") && raw.contains("lite"));
    }

    #[test]
    fn corrupt_session_is_preserved_and_open_keeps_parent_permissions() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("session.json");
        let before = fs::metadata(dir.path()).unwrap().permissions();
        fs::write(&path, "{broken").unwrap();
        assert!(SessionStore::open(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
        assert_eq!(fs::metadata(dir.path()).unwrap().permissions(), before);
    }

    #[test]
    fn two_stores_preserve_both_platform_updates() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("session.json");
        let standard = SessionStore::open(&path).unwrap();
        let lite = SessionStore::open(&path).unwrap();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for (store, platform, userid) in [
                (&standard, Platform::Standard, 10),
                (&lite, Platform::Lite, 20),
            ] {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    store
                        .update(platform, |session| session.userid = userid)
                        .unwrap();
                });
            }
        });
        assert_eq!(standard.snapshot(Platform::Standard).unwrap().userid, 10);
        assert_eq!(lite.snapshot(Platform::Lite).unwrap().userid, 20);
    }

    #[test]
    fn debug_never_prints_token() {
        let mut s = PlatformSession::new_device();
        s.token = "super-secret-value".into();
        s.t1 = "secret-t1".into();
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("super-secret-value"));
        assert!(!dbg.contains("secret-t1"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn noop_update_does_not_rewrite_disk_or_change_last_platform() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("session.json");
        let store = SessionStore::open(&path).unwrap();
        store.snapshot(Platform::Lite).unwrap();
        let before = fs::read(&path).unwrap();

        store.update(Platform::Lite, |_| {}).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "未修改会话内容的 update 不应重写文件或改动 last_platform"
        );
    }

    #[test]
    fn loose_userid_accepts_string_and_number() {
        let a: PlatformSession =
            serde_json::from_str(r#"{"guid":"g","mid":"m","dev":"d","mac":"m","userid":"12345"}"#)
                .unwrap();
        assert_eq!(a.userid, 12345);
    }
}
