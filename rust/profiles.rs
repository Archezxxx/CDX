use crate::{desktop::Desktop, unix_now, wide};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
    Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH},
    UI::Shell::ShellExecuteW,
};

pub type Result<T> = std::result::Result<T, String>;
pub const HIDE_CONSOLE: u32 = 0x08000000;
const ENTROPY: &[u8] = b"CDX.Windows.Profile.v1";
const SIGN_IN: &str = "Подключите аккаунт повторно.";
const STORAGE_ERROR: &str = "Не удалось записать локальные данные CDX.";
const CODEX_CACHE: &str = "Packages/OpenAI.Codex_2p2nqsd0c76g0/LocalCache/Local/CDX";
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct Limit {
    pub minutes: u64,
    pub remaining: f64,
    pub reset: Option<u64>,
    pub bucket: Option<String>,
}

impl Limit {
    pub fn period(&self) -> String {
        match self.minutes {
            0 => "лимит".into(),
            n if n % 1440 == 0 => format!("{} д", n / 1440),
            n if n % 60 == 0 => format!("{} ч", n / 60),
            n => format!("{n} мин"),
        }
    }

    pub fn countdown(&self, now: u64) -> String {
        match self.reset.map(|at| at.saturating_sub(now).div_ceil(60)) {
            None => "сброс неизвестен".into(),
            Some(0) => "обновляется".into(),
            Some(m) if m >= 1440 => format!("через {} д {} ч", m / 1440, (m / 60) % 24),
            Some(m) if m >= 60 => format!("через {} ч {} мин", m / 60, m % 60),
            Some(m) => format!("через {m} мин"),
        }
    }

    pub fn percent(&self) -> String {
        let tenths = (self.remaining * 10.0).floor() as u64;
        if tenths % 10 == 0 {
            format!("{}%", tenths / 10)
        } else {
            format!("{},{}%", tenths / 10, tenths % 10)
        }
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Profile {
    pub id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub plan: Option<String>,
    #[serde(skip)]
    pub limits: Vec<Limit>,
    #[serde(skip)]
    pub checked: u64,
    #[serde(skip)]
    pub problem: Option<String>,
}

impl Profile {
    pub fn title(&self) -> &str {
        self.name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(self.email.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or("Аккаунт ChatGPT")
    }

    pub fn usable(&self, now: u64) -> Option<f64> {
        if self.problem.is_some()
            || self.checked == 0
            || now.saturating_sub(self.checked) > 180
            || self
                .base_limits()
                .any(|w| w.reset.is_some_and(|reset| reset <= now))
        {
            return None;
        }
        self.base_limits()
            .map(|w| w.remaining)
            .reduce(f64::min)
            .filter(|n| *n > 0.0)
    }

    pub fn base_limits(&self) -> impl Iterator<Item = &Limit> {
        self.limits.iter().filter(|w| w.bucket.is_none())
    }
}

pub fn best_other<'a>(profiles: &'a [Profile], active: &str, now: u64) -> Option<&'a Profile> {
    profiles
        .iter()
        .filter(|p| p.id != active)
        .filter_map(|p| p.usable(now).map(|score| (p, score)))
        .max_by(|(a, sa), (b, sb)| {
            sa.total_cmp(sb)
                .then_with(|| a.limits[0].remaining.total_cmp(&b.limits[0].remaining))
                .then_with(|| b.id.cmp(&a.id))
        })
        .map(|(p, _)| p)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Preferences {
    pub notify: bool,
    pub confirm: bool,
    pub threshold: u8,
    pub widget: bool,
    pub widget_dark: bool,
    pub widget_transparency: u8,
    pub widget_system: bool,
    pub widget_active_only: bool,
    pub widget_position: Option<(i32, i32)>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            notify: true,
            confirm: true,
            threshold: 10,
            widget: false,
            widget_dark: true,
            widget_transparency: 5,
            widget_system: true,
            widget_active_only: false,
            widget_position: None,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    profile_root: PathBuf,
    live: PathBuf,
    pub profiles: Vec<Profile>,
    pub active: String,
    pub demo: bool,
}

fn load_profiles(local: &Path) -> Result<(PathBuf, Vec<Profile>)> {
    // A process launched by the packaged Codex app can see a virtualized
    // LocalAppData. Keep the index and its DPAPI files in the same directory.
    let standard = local.join("CDX");
    for dir in [standard.clone(), local.join(CODEX_CACHE)] {
        match fs::read(dir.join("profiles.json")) {
            Ok(bytes) => {
                let profiles = serde_json::from_slice(strip_bom(&bytes))
                    .map_err(|_| "Не удалось прочитать профили CDX.")?;
                // An explicit empty list can mean the last profile was deleted.
                return Ok((dir, profiles));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("Не удалось открыть локальные профили CDX.".into()),
        }
    }
    Ok((standard, Vec::new()))
}

impl Store {
    pub fn open(demo: bool) -> Result<Self> {
        let local = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("Не найден LOCALAPPDATA.")?);
        let root = local.join("CDX");
        let live = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".codex")))
            .ok_or("Не найден каталог Codex.")?;
        let (profile_root, profiles) = if demo {
            let now = unix_now();
            let profiles = [
                ("work", "Максим · Рабочий", 8.0, 41.0, 102),
                ("personal", "Личный · Основной", 92.0, 75.0, 250),
                ("studio", "Резерв · Студия", 64.0, 81.0, 185),
            ]
            .into_iter()
            .map(|(id, name, short, week, mins)| Profile {
                id: id.into(),
                name: Some(name.into()),
                email: Some(format!("{id}@example.test")),
                limits: vec![
                    Limit {
                        minutes: 300,
                        remaining: short,
                        reset: Some(now + mins * 60),
                        bucket: None,
                    },
                    Limit {
                        minutes: 10080,
                        remaining: week,
                        reset: Some(now + 285000),
                        bucket: None,
                    },
                ],
                checked: now,
                ..Default::default()
            })
            .collect();
            (root.clone(), profiles)
        } else {
            load_profiles(&local)?
        };
        let mut store = Self {
            root,
            profile_root,
            live,
            profiles,
            active: String::new(),
            demo,
        };
        store.detect_active();
        if !demo {
            if let Ok(entries) = fs::read_dir(store.root.join("runtime")) {
                for entry in entries.flatten().filter(|e| {
                    e.file_type().is_ok_and(|t| t.is_dir())
                        && e.file_name().to_str().is_some_and(|n| {
                            n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                }) {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
        Ok(store)
    }

    pub fn reload_if_empty(&mut self) -> Result<()> {
        if !self.demo && self.profiles.is_empty() {
            let local = self.root.parent().ok_or("Не найден LOCALAPPDATA.")?;
            (self.profile_root, self.profiles) = load_profiles(local)?;
        }
        Ok(())
    }

    pub fn preferences(&self) -> Preferences {
        if self.demo {
            return Preferences::default();
        }
        fs::read(self.root.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Preferences>(strip_bom(&bytes)).ok())
            .filter(|p| matches!(p.threshold, 5 | 10 | 20))
            .unwrap_or_default()
    }

    pub fn save_preferences(&self, prefs: &Preferences) -> Result<()> {
        if self.demo {
            return Ok(());
        }
        atomic_write(
            &self.root.join("settings.json"),
            &serde_json::to_vec(prefs).map_err(|_| STORAGE_ERROR)?,
        )
    }

    pub fn detect_active(&mut self) {
        if self.demo {
            if self.active.is_empty() {
                self.active = "work".into();
            }
        } else {
            self.active = fs::read(self.live.join("auth.json"))
                .ok()
                .and_then(|a| identity(&a).ok())
                .unwrap_or_default();
        }
    }

    pub fn refresh(&mut self, stop: &AtomicBool) {
        self.detect_active();
        if self.demo {
            for p in &mut self.profiles {
                p.checked = unix_now();
            }
            return;
        }
        let cli = find_cli();
        let mut ids: Vec<_> = self.profiles.iter().map(|p| p.id.clone()).collect();
        ids.sort_by_key(|id| id != &self.active);
        for id in ids {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let result = match &cli {
                Ok(exe) if id == self.active => self.read_limits(exe, &self.live, &id, stop),
                Ok(exe) => self.load_auth(&id).and_then(|auth| {
                    let isolated = Isolated::new(&self.root, Some(&auth))?;
                    self.read_limits(exe, &isolated.0, &id, stop)
                }),
                Err(e) => Err(e.clone()),
            };
            if let Some(profile) = self.profiles.iter_mut().find(|p| p.id == id) {
                match result {
                    Ok(limits) => {
                        profile.problem = limits
                            .is_empty()
                            .then(|| "Codex пока не вернул лимиты.".into());
                        profile.limits = limits;
                        profile.checked = unix_now();
                    }
                    Err(e) => profile.problem = Some(e),
                }
            }
        }
    }

    pub fn signin(&mut self, expected: Option<&str>, stop: &AtomicBool) -> Result<()> {
        if self.demo {
            if expected.is_none() {
                let i = self.profiles.len() + 1;
                let mut profile = self.profiles.first().cloned().unwrap_or_default();
                profile.id = format!("demo-{}", SEQUENCE.fetch_add(1, Ordering::Relaxed));
                profile.name = Some(format!("Тестовый аккаунт {i}"));
                profile.email = Some(format!("demo{i}@example.test"));
                self.profiles.push(profile);
            }
            return Ok(());
        }
        let isolated = Isolated::new(&self.root, None)?;
        let mut rpc = Rpc::start(&find_cli()?, &isolated.0, stop)?;
        let login = rpc.call(
            "account/login/start",
            Some(json!({ "type":"chatgpt" })),
            stop,
        )?;
        let url = login["authUrl"].as_str().unwrap_or_default();
        let login_id = login["loginId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Codex не вернул идентификатор входа.")?;
        if ![
            "https://auth.openai.com/",
            "https://chatgpt.com/",
            "https://openai.com/",
        ]
        .iter()
        .any(|p| url.starts_with(p))
        {
            return Err("Codex вернул неожиданный адрес входа.".into());
        }
        shell_open(url, None)?;
        let completion = rpc.wait(Duration::from_secs(360), stop, |v| {
            v["method"] == "account/login/completed" && v["params"]["loginId"] == login_id
        })?;
        if completion["params"]["success"] != true {
            return Err(SIGN_IN.into());
        }
        let account = rpc.account(stop)?;
        let auth = fs::read(isolated.0.join("auth.json")).map_err(|_| SIGN_IN)?;
        if expected.is_some_and(|id| identity(&auth).as_deref() != Ok(id)) {
            return Err("В браузере выбран другой аккаунт.".into());
        }
        self.upsert(&auth, Some(&account), None)
    }

    pub fn import(&mut self, stop: &AtomicBool) -> Result<()> {
        if self.demo {
            return Ok(());
        }
        let mut rpc = Rpc::start(&find_cli()?, &self.live, stop)?;
        let account = rpc.account(stop)?;
        let auth =
            fs::read(self.live.join("auth.json")).map_err(|_| "Нет файлового входа Codex.")?;
        self.upsert(&auth, Some(&account), None)?;
        self.detect_active();
        Ok(())
    }

    pub fn rename(&mut self, id: &str, name: String) -> Result<()> {
        let index = self
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or(SIGN_IN)?;
        let old = self.profiles[index].name.replace(name.trim().into());
        if let Err(e) = self.save() {
            self.profiles[index].name = old;
            return Err(e);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        let vault = if self.demo {
            None
        } else {
            Some(self.vault(id)?)
        };
        let index = self
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or(SIGN_IN)?;
        let old = self.profiles.remove(index);
        if let Err(e) = self.save() {
            self.profiles.insert(index, old);
            return Err(e);
        }
        if let Some(vault) = vault {
            match fs::remove_file(vault) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    self.profiles.insert(index, old);
                    if self.save().is_err() {
                        self.profiles.remove(index);
                        return Err(
                            "Профиль убран из списка, но защищённая сессия осталась в хранилище."
                                .into(),
                        );
                    }
                    return Err("Не удалось удалить сессию. Профиль сохранён в списке.".into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn switch(
        &mut self,
        target: &str,
        minimum_required: bool,
        stop: &AtomicBool,
    ) -> Result<()> {
        self.detect_active();
        if target == self.active {
            return Ok(());
        }
        if self.demo {
            self.active = target.into();
            return Ok(());
        }
        let active_path = self.live.join("auth.json");
        if active_path.exists() && self.active.is_empty() {
            return Err("CDX не распознал текущий вход Codex.".into());
        }
        if fs::read_to_string(self.live.join("config.toml"))
            .unwrap_or_default()
            .lines()
            .any(|line| {
                line.split_once('=').is_some_and(|(key, value)| {
                    key.trim() == "cli_auth_credentials_store"
                        && matches!(
                            value
                                .split('#')
                                .next()
                                .unwrap_or("")
                                .trim()
                                .trim_matches(['"', '\'']),
                            "keyring" | "ephemeral"
                        )
                })
            })
        {
            return Err("Для переключения требуется файловое хранилище входа Codex.".into());
        }
        let cli = find_cli()?;
        let next = Isolated::new(&self.root, Some(&self.load_auth(target)?))?;
        let limits = self.read_limits(&cli, &next.0, target, stop)?;
        if minimum_required
            && (!limits.iter().any(|w| w.bucket.is_none())
                || limits
                    .iter()
                    .filter(|w| w.bucket.is_none())
                    .any(|w| w.remaining <= 0.0 || w.reset.is_some_and(|t| t <= unix_now())))
        {
            return Err("Лимит выбранного профиля изменился. Проверьте список аккаунтов.".into());
        }
        {
            let mut rpc = Rpc::start(&cli, &next.0, stop)?;
            rpc.account(stop)?;
        }
        let auth = fs::read(next.0.join("auth.json")).map_err(|_| SIGN_IN)?;
        if identity(&auth)? != target {
            return Err(SIGN_IN.into());
        }
        let desktop = Desktop::discover()?;
        let was_open = desktop.close()?;
        let mut previous = None;
        let mut changed = false;
        let result = (|| {
            match fs::read(&active_path) {
                Ok(bytes) => {
                    let known = identity(&bytes)?;
                    let name = (!self.profiles.iter().any(|p| p.id == known))
                        .then_some("Предыдущий аккаунт");
                    self.upsert(&bytes, None, name)?;
                    previous = Some(bytes);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("Не удалось сохранить текущий вход.".into()),
            }
            atomic_write(&active_path, &auth)?;
            changed = true;
            {
                let mut rpc = Rpc::start(&cli, &self.live, stop)?;
                rpc.account(stop)?;
                let current = fs::read(&active_path).map_err(|_| SIGN_IN)?;
                if identity(&current)? != target {
                    return Err("Codex не подтвердил нужный аккаунт.".into());
                }
            }
            desktop.open()
        })();
        if let Err(error) = result {
            let restored = !changed
                || match previous {
                    Some(bytes) => atomic_write(&active_path, &bytes).is_ok(),
                    None => fs::remove_file(&active_path).is_ok(),
                };
            self.detect_active();
            if !restored {
                return Err("Не удалось восстановить активный файл входа. Предыдущий профиль сохранён в CDX.".into());
            }
            if was_open && desktop.open().is_err() {
                return Err(
                    "Предыдущий вход сохранён, но Windows не смог открыть окно Codex Desktop."
                        .into(),
                );
            }
            return Err(error);
        }
        self.detect_active();
        if self.active != target {
            return Err(
                "После запуска Codex выбрал другой аккаунт. CDX показал активный профиль заново."
                    .into(),
            );
        }
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.id == target) {
            profile.limits = limits;
            profile.checked = unix_now();
            profile.problem = None;
        }
        Ok(())
    }

    fn read_limits(
        &self,
        cli: &Path,
        home: &Path,
        expected: &str,
        stop: &AtomicBool,
    ) -> Result<Vec<Limit>> {
        let path = home.join("auth.json");
        if identity(&fs::read(&path).map_err(|_| SIGN_IN)?)? != expected {
            return Err(SIGN_IN.into());
        }
        let mut rpc = Rpc::start(cli, home, stop)?;
        let result = rpc.call("account/rateLimits/read", None, stop);
        let auth = fs::read(&path).map_err(|_| SIGN_IN)?;
        if identity(&auth)? != expected {
            return Err(SIGN_IN.into());
        }
        if home != self.live || result.is_ok() {
            self.store_auth(expected, &auth)?;
        }
        Ok(parse_limits(&result?))
    }

    fn upsert(&mut self, auth: &[u8], account: Option<&Value>, name: Option<&str>) -> Result<()> {
        self.reload_if_empty()?;
        let id = identity(auth)?;
        self.store_auth(&id, auth)?;
        let mut next = self.profiles.clone();
        let p = match next.iter().position(|p| p.id == id) {
            Some(i) => &mut next[i],
            None => {
                next.push(Profile {
                    id,
                    ..Default::default()
                });
                next.last_mut().ok_or(STORAGE_ERROR)?
            }
        };
        if let Some(account) = account {
            p.email = account["email"].as_str().map(str::to_owned);
            p.plan = account["planType"].as_str().map(str::to_owned);
        }
        if let Some(name) = name {
            p.name = Some(name.into());
        }
        let bytes = serde_json::to_vec(&next).map_err(|_| STORAGE_ERROR)?;
        atomic_write(&self.profile_root.join("profiles.json"), &bytes)?;
        self.profiles = next;
        Ok(())
    }

    fn save(&self) -> Result<()> {
        if self.demo {
            return Ok(());
        }
        let data = serde_json::to_vec(&self.profiles).map_err(|_| STORAGE_ERROR)?;
        atomic_write(&self.profile_root.join("profiles.json"), &data)
    }

    fn vault(&self, id: &str) -> Result<PathBuf> {
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SIGN_IN.into());
        }
        Ok(self
            .profile_root
            .join("profiles")
            .join(format!("{id}.dpapi")))
    }

    fn load_auth(&self, id: &str) -> Result<Vec<u8>> {
        dpapi(&fs::read(self.vault(id)?).map_err(|_| SIGN_IN)?, false)
    }

    fn store_auth(&self, id: &str, auth: &[u8]) -> Result<()> {
        let path = self.vault(id)?;
        // Token refresh rarely changes the stored session. Avoid rewriting encrypted data on every poll.
        if self.load_auth(id).is_ok_and(|current| current == auth) {
            return Ok(());
        }
        atomic_write(&path, &dpapi(auth, true)?)
    }
}

fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data)
}

fn identity(bytes: &[u8]) -> Result<String> {
    let auth: Value = serde_json::from_slice(strip_bom(bytes)).map_err(|_| SIGN_IN)?;
    let tokens = &auth["tokens"];
    let account = tokens["account_id"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(SIGN_IN)?;
    tokens["refresh_token"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(SIGN_IN)?;
    let parsed_owner = || {
        let jwt = tokens["id_token"].as_str()?;
        let part = jwt.split('.').nth(1)?;
        let payload = URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?;
        let payload: Value = serde_json::from_slice(&payload).ok()?;
        payload["sub"].as_str().map(str::to_owned)
    };
    let owner = tokens["login_owner_id"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(parsed_owner)
        .unwrap_or_default();
    Ok(format!(
        "{:x}",
        Sha256::digest(format!("{account}\n{owner}").as_bytes())
    ))
}

fn parse_limits(value: &Value) -> Vec<Limit> {
    fn group(list: &Value, bucket: Option<&str>) -> Vec<Limit> {
        let mut windows: Vec<_> = ["primary", "secondary"]
            .iter()
            .filter_map(|key| {
                let item = &list[*key];
                let used = item["usedPercent"]
                    .as_f64()
                    .or_else(|| item["usedPercent"].as_str()?.parse().ok())?;
                if !used.is_finite() {
                    return None;
                }
                Some(Limit {
                    minutes: item["windowDurationMins"].as_u64().unwrap_or(0),
                    remaining: (100.0 - used).clamp(0.0, 100.0),
                    reset: item["resetsAt"].as_u64().filter(|t| *t > 0),
                    bucket: bucket.map(str::to_owned),
                })
            })
            .collect();
        windows.sort_by_key(|limit| {
            if limit.minutes == 0 {
                u64::MAX
            } else {
                limit.minutes
            }
        });
        windows
    }
    let all = &value["rateLimitsByLimitId"];
    let global = &all["codex"];
    let fallback = &value["rateLimits"];
    let fallback_id = fallback["limitId"].as_str().unwrap_or("codex");
    let mut windows = if !global.is_null() {
        group(global, None)
    } else if fallback_id == "codex" {
        group(fallback, None)
    } else {
        Vec::new()
    };
    if let Some(buckets) = all.as_object() {
        for (id, value) in buckets.iter().filter(|(id, _)| id.as_str() != "codex") {
            let name = value["limitName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            windows.extend(group(value, Some(name)));
        }
    } else if fallback_id != "codex" {
        windows.extend(group(
            fallback,
            Some(fallback["limitName"].as_str().unwrap_or(fallback_id)),
        ));
    }
    windows
}

fn dpapi(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    let blob = |value: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: value.len() as u32,
        pbData: value.as_ptr().cast_mut(),
    };
    let input = blob(data);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        use std::ptr::{null, null_mut};
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(if protect { STORAGE_ERROR } else { SIGN_IN }.into());
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}

fn unique() -> String {
    format!(
        "{:08x}{:016x}{:08x}",
        std::process::id(),
        unix_now(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed) as u32
    )
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or(STORAGE_ERROR)?;
    fs::create_dir_all(parent).map_err(|_| STORAGE_ERROR)?;
    let temp = parent.join(format!(".{}.tmp", unique()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .map_err(|_| STORAGE_ERROR)?;
        file.write_all(data)
            .and_then(|()| file.sync_all())
            .map_err(|_| STORAGE_ERROR)?;
        drop(file);
        if unsafe {
            MoveFileExW(
                wide(&temp).as_ptr(),
                wide(path).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(STORAGE_ERROR.into());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

struct Isolated(PathBuf);

impl Isolated {
    fn new(root: &Path, auth: Option<&[u8]>) -> Result<Self> {
        let home = Self(root.join("runtime").join(unique()));
        fs::create_dir_all(&home.0).map_err(|_| STORAGE_ERROR)?;
        fs::write(
            home.0.join("config.toml"),
            "cli_auth_credentials_store = \"file\"\n",
        )
        .map_err(|_| STORAGE_ERROR)?;
        if let Some(auth) = auth {
            fs::write(home.0.join("auth.json"), auth).map_err(|_| STORAGE_ERROR)?;
        }
        Ok(home)
    }
}

impl Drop for Isolated {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("auth.json"));
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn find_cli() -> Result<PathBuf> {
    let appdata = env::var_os("APPDATA").map(PathBuf::from);
    let path = env::var_os("PATH").unwrap_or_default();
    let candidates = env::split_paths(&path).chain(appdata.map(|p| p.join("npm")));
    for dir in candidates.filter(|d| d.is_absolute()) {
        let direct = dir.join("codex.exe");
        if direct.is_file() {
            return Ok(direct);
        }
        let base = dir.join("node_modules/@openai/codex/node_modules/@openai");
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("codex-win32-"))
            {
                if let Ok(vendors) = fs::read_dir(entry.path().join("vendor")) {
                    if let Some(path) = vendors
                        .flatten()
                        .map(|v| v.path().join("bin/codex.exe"))
                        .find(|p| p.is_file())
                    {
                        return Ok(path);
                    }
                }
            }
        }
    }
    let root = env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("OpenAI/Codex/bin"));
    if let Some(root) = root {
        if let Ok(entries) = fs::read_dir(root) {
            if let Some(path) = entries
                .flatten()
                .map(|e| e.path().join("codex.exe"))
                .filter(|p| p.is_file())
                .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
            {
                return Ok(path);
            }
        }
    }
    Err("Установите Codex CLI и перезапустите CDX.".into())
}

pub fn shell_open(uri: &str, args: Option<&str>) -> Result<()> {
    let executable = wide(uri);
    let arguments = args.map(wide);
    let verb = wide("open");
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            executable.as_ptr(),
            arguments.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            std::ptr::null(),
            1,
        )
    };
    if result as isize <= 32 {
        Err("Windows не смог открыть приложение.".into())
    } else {
        Ok(())
    }
}

struct Rpc {
    process: Child,
    input: ChildStdin,
    output: mpsc::Receiver<Value>,
    id: u64,
}

impl Rpc {
    fn start(cli: &Path, home: &Path, stop: &AtomicBool) -> Result<Self> {
        let mut process = Command::new(cli)
            .arg("app-server")
            .creation_flags(HIDE_CONSOLE)
            .current_dir(
                env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.to_owned()),
            )
            .env("CODEX_HOME", home)
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Не удалось запустить Codex App Server.")?;
        let pipes = process.stdin.take().zip(process.stdout.take());
        let Some((input, output)) = pipes else {
            let _ = process.kill();
            let _ = process.wait();
            return Err("Нет соединения с Codex App Server.".into());
        };
        let (tx, rx) = mpsc::sync_channel(32);
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let mut data = Vec::new();
            while reader.read_until(b'\n', &mut data).is_ok_and(|n| n > 0) {
                if let Ok(value) = serde_json::from_slice::<Value>(&data) {
                    if (value.get("id").is_some() || value["method"] == "account/login/completed")
                        && tx.send(value).is_err()
                    {
                        break;
                    }
                }
                data.clear();
            }
        });
        let mut rpc = Self {
            process,
            input,
            output: rx,
            id: 0,
        };
        rpc.call(
            "initialize",
            Some(json!({"clientInfo":{"name":"cdx","title":"CDX","version":env!("CARGO_PKG_VERSION")}})),
            stop,
        )?;
        rpc.send(&json!({"method":"initialized"}))?;
        Ok(rpc)
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        serde_json::to_writer(&mut self.input, value)
            .map_err(|_| "Нет соединения с Codex App Server.")?;
        self.input
            .write_all(b"\n")
            .and_then(|_| self.input.flush())
            .map_err(|_| "Нет соединения с Codex App Server.".into())
    }

    fn call(&mut self, method: &str, params: Option<Value>, stop: &AtomicBool) -> Result<Value> {
        self.id += 1;
        let id = self.id;
        let mut request = json!({"method":method,"id":id});
        if let Some(params) = params {
            request["params"] = params;
        }
        self.send(&request)?;
        let response = self.wait(Duration::from_secs(25), stop, |v| {
            v["id"] == id && (v.get("result").is_some() || v.get("error").is_some())
        })?;
        if let Some(error) = response.get("error") {
            let message = error["message"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if ["401", "unauthorized", "reauthentication"]
                .iter()
                .any(|text| message.contains(text))
            {
                return Err(SIGN_IN.into());
            }
            return Err(if method == "account/login/start" {
                "Codex не смог начать вход."
            } else {
                "Codex App Server отклонил запрос."
            }
            .into());
        }
        Ok(response["result"].clone())
    }

    fn wait(
        &mut self,
        timeout: Duration,
        stop: &AtomicBool,
        test: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let deadline = Instant::now() + timeout;
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err("Операция отменена.".into());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("Codex App Server не ответил вовремя.".into());
            }
            match self
                .output
                .recv_timeout(left.min(Duration::from_millis(150)))
            {
                Ok(value) if test(&value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Codex App Server завершился.".into())
                }
                _ => {}
            }
        }
    }

    fn account(&mut self, stop: &AtomicBool) -> Result<Value> {
        let response = self.call("account/read", Some(json!({"refreshToken":false})), stop)?;
        let account = &response["account"];
        if account["type"] != "chatgpt" {
            return Err(SIGN_IN.into());
        }
        Ok(account.clone())
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_packaged_profiles_after_an_empty_start_and_keeps_the_vault_together() {
        let scratch = Isolated::new(&env::temp_dir().join("cdx-store-tests"), None).unwrap();
        let local = &scratch.0;
        let root = local.join("CDX");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("settings.json"), b"{}").unwrap();
        let (profile_root, profiles) = load_profiles(local).unwrap();
        assert!(profiles.is_empty());
        let mut store = Store {
            root: root.clone(),
            profile_root,
            live: local.join("live"),
            profiles,
            active: String::new(),
            demo: false,
        };
        let cached = local.join(CODEX_CACHE);
        fs::create_dir_all(cached.join("profiles")).unwrap();
        let id = "a".repeat(64);
        let index = json!([{"Id": id, "Name": "Saved"}]);
        fs::write(cached.join("profiles.json"), index.to_string()).unwrap();
        let vault = cached.join("profiles").join(format!("{id}.dpapi"));
        fs::write(&vault, dpapi(b"test-only session", true).unwrap()).unwrap();

        store.reload_if_empty().unwrap();
        assert_eq!(store.profiles.len(), 1);
        assert_eq!(store.load_auth(&id).unwrap(), b"test-only session");
        store.rename(&id, "Updated".into()).unwrap();
        assert_eq!(load_profiles(local).unwrap().1[0].title(), "Updated");
        assert!(!root.join("profiles.json").exists());
        store.remove(&id).unwrap();
        assert!(!vault.exists());
        assert!(load_profiles(local).unwrap().1.is_empty());
    }

    #[test]
    fn existing_local_index_takes_priority_even_if_empty_or_damaged() {
        let scratch = Isolated::new(&env::temp_dir().join("cdx-store-tests"), None).unwrap();
        let local = &scratch.0;
        let root = local.join("CDX");
        let cached = local.join(CODEX_CACHE);
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&cached).unwrap();
        fs::write(cached.join("profiles.json"), br#"[{"Id":"other"}]"#).unwrap();
        let index = root.join("profiles.json");
        fs::write(&index, br#"[{"Id":"local"}]"#).unwrap();
        assert_eq!(load_profiles(local).unwrap().1[0].id, "local");
        fs::write(&index, b"[]").unwrap();
        assert!(load_profiles(local).unwrap().1.is_empty());
        fs::write(&index, b"invalid").unwrap();
        assert!(load_profiles(local).is_err());
    }

    fn profile(id: &str, remaining: &[f64], now: u64) -> Profile {
        Profile {
            id: id.into(),
            checked: now,
            limits: remaining
                .iter()
                .enumerate()
                .map(|(i, n)| Limit {
                    minutes: if i == 0 { 300 } else { 10080 },
                    remaining: *n,
                    reset: Some(now + 600),
                    bucket: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn ranks_the_bottleneck_and_excludes_active_and_stale_profiles() {
        let now = 1_000;
        let mut stale = profile("stale", &[99.0, 99.0], now);
        stale.checked = 100;
        let profiles = [
            profile("active", &[95.0, 95.0], now),
            profile("short-high", &[92.0, 12.0], now),
            profile("balanced", &[70.0, 65.0], now),
            stale,
        ];
        assert_eq!(best_other(&profiles, "active", now).unwrap().id, "balanced");
        assert!(best_other(&profiles, "active", now + 601).is_none());
    }

    #[test]
    fn parses_nullable_and_named_limit_windows() {
        let value = json!({"rateLimitsByLimitId":{"codex":{"primary":
            {"usedPercent":91.5,"windowDurationMins":300,"resetsAt":1700000000},"secondary":null}}});
        let limits = parse_limits(&value);
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].percent(), "8,5%");
        assert_eq!(limits[0].reset, Some(1700000000));
    }

    #[test]
    fn protects_and_reloads_current_user_credentials() {
        let input = b"test-only CDX session";
        let protected = dpapi(input, true).unwrap();
        assert_ne!(protected, input);
        assert_eq!(dpapi(&protected, false).unwrap(), input);
    }
}
