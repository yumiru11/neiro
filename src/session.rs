//! 按平台隔离的会话与设备身份持久化。
//!
//! - 文件格式为 JSON（`~/.neiro/session.json`，可用 `--session-file` / `NEIRO_SESSION_FILE` 覆盖）；
//! - `platforms.standard` 与 `platforms.lite` 完全独立，设备 `guid/mid/dev/dfid` 与 token 互不覆盖；
//! - 写入采用同目录临时文件 + 原子 rename，权限强制 `0600`（目录 `0700`）；
//! - 更新前在锁内重读磁盘以合并其它进程对另一平台会话的写入，避免互相覆盖；
//! - 请求时只短暂读锁克隆快照，`.await` 期间绝不持锁。

use crate::crypto::{md5_hex, mid_from_guid, random_alnum};
use crate::error::{Error, Result};
use crate::platform::Platform;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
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

#[derive(Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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

pub struct SessionStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl SessionStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| Error::io_path(parent, e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let store = Self {
            path,
            lock: Mutex::new(()),
        };
        // 确保文件存在且权限为 0600
        {
            let _guard = store.lock.lock().unwrap_or_else(|e| e.into_inner());
            let file = store.read_disk_locked().unwrap_or_default();
            store.write_disk_locked(&file)?;
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_disk_locked(&self) -> Result<SessionFile> {
        if !self.path.exists() {
            return Ok(SessionFile {
                version: 1,
                ..SessionFile::default()
            });
        }
        let text = fs::read_to_string(&self.path).map_err(|e| Error::io_path(&self.path, e))?;
        if text.trim().is_empty() {
            return Ok(SessionFile {
                version: 1,
                ..SessionFile::default()
            });
        }
        serde_json::from_str(&text).map_err(|e| {
            Error::Config(format!(
                "会话文件 {} 已损坏（{}），请备份后删除或使用 --session-file 指定新路径",
                self.path.display(),
                e
            ))
        })
    }

    fn write_disk_locked(&self, file: &SessionFile) -> Result<()> {
        let data = serde_json::to_vec_pretty(file)
            .map_err(|e| Error::Config(format!("序列化会话失败：{e}")))?;
        let tmp = self.path.with_file_name(format!(
            ".{}.tmp-{}-{}",
            self.path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("session"),
            std::process::id(),
            random_alnum(4, b"0123456789abcdef")
        ));
        fs::write(&tmp, data).map_err(|e| Error::io_path(&tmp, e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
                .map_err(|e| Error::io_path(&tmp, e))?;
        }
        fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            Error::io_path(&self.path, e)
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn snapshot(&self, platform: Platform) -> Result<PlatformSession> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read_disk_locked()?;
        if let Some(s) = file.platforms.get(platform.as_str()) {
            return Ok(s.clone());
        }
        let s = PlatformSession::new_device();
        file.platforms
            .insert(platform.as_str().to_string(), s.clone());
        file.last_platform = Some(platform);
        self.write_disk_locked(&file)?;
        Ok(s)
    }

    pub fn last_platform(&self) -> Option<Platform> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.read_disk_locked().ok()?.last_platform
    }

    pub fn update<F>(&self, platform: Platform, mutate: F) -> Result<PlatformSession>
    where
        F: FnOnce(&mut PlatformSession),
    {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read_disk_locked()?;
        let entry = file
            .platforms
            .entry(platform.as_str().to_string())
            .or_insert_with(PlatformSession::new_device);
        mutate(entry);
        entry.updated_at = now_secs();
        file.last_platform = Some(platform);
        let out = entry.clone();
        self.write_disk_locked(&file)?;
        Ok(out)
    }

    pub fn clear_platform(&self, platform: Platform) -> Result<bool> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read_disk_locked()?;
        // 退出登录保留设备身份（guid/mid/dev/dfid），仅清除凭证，避免设备指纹变化触发风控。
        let had_token = file
            .platforms
            .get(platform.as_str())
            .map(|s| !s.token.is_empty())
            .unwrap_or(false);
        if let Some(entry) = file.platforms.get_mut(platform.as_str()) {
            entry.token.clear();
            entry.userid = 0;
            entry.t1.clear();
            entry.nickname = None;
            entry.updated_at = now_secs();
        }
        self.write_disk_locked(&file)?;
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
    fn loose_userid_accepts_string_and_number() {
        let a: PlatformSession =
            serde_json::from_str(r#"{"guid":"g","mid":"m","dev":"d","mac":"m","userid":"12345"}"#)
                .unwrap();
        assert_eq!(a.userid, 12345);
    }
}
