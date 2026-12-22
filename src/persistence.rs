//! Toasty-backed SQLite storage for profiles and completed-focus records.
//! Versioned SQLite migrations preserve compatible existing databases.
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

mod migrations;
mod models;
use models::{Setting, StoredProfile, StoredSession};

use crate::store::{CompletedFocus, TimerRules, TimerState};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub language: String,
    pub show_after_focus: bool,
    pub show_after_break: bool,
    pub rich_presence: bool,
    pub close_to_tray: bool,
    pub system_notifications: bool,
    pub continue_after_focus: bool,
    pub continue_after_break: bool,
    pub quick_profiles: Vec<i64>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: "English".into(),
            show_after_focus: false,
            show_after_break: false,
            rich_presence: false,
            close_to_tray: true,
            system_notifications: true,
            continue_after_focus: false,
            continue_after_break: false,
            quick_profiles: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub payable: bool,
    /// Integer minor currency units per hour; avoids floating point money storage.
    pub rate: i64,
    pub currency: String,
    pub rules: TimerRules,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: i64,
    pub profile_id: i64,
    /// Current profile metadata joined at read time, not stored in the session.
    pub profile_name: String,
    pub color: String,
    pub started_at: i64,
    pub finished_at: i64,
    pub seconds: u64,
    pub note: String,
    /// Billing snapshots preserve earnings when profile pricing changes.
    pub rate: i64,
    pub currency: String,
}

impl Session {
    pub fn earnings(&self) -> i64 {
        ((self.seconds as i128 * self.rate as i128 + 1800) / 3600) as i64
    }
}

pub struct Database {
    connection: RefCell<toasty::Connection>,
    _db: toasty::Db,
    runtime: tokio::runtime::Runtime,
}

type Result<T> = std::result::Result<T, String>;

impl Database {
    pub fn open() -> Result<Self> {
        let path = database_path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        Self::open_path(&path)
    }

    fn open_path(path: &Path) -> Result<Self> {
        let driver = if path == Path::new(":memory:") {
            toasty_driver_sqlite::Sqlite::in_memory()
        } else {
            toasty_driver_sqlite::Sqlite::open(path)
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (db, toasty_connection) = runtime
            .block_on(async {
                let db = toasty::Db::builder()
                    .models(toasty::models!(StoredProfile, StoredSession, Setting))
                    .max_pool_size(1)
                    .build(driver)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut connection = db.connection().await.map_err(|e| e.to_string())?;
                for pragma in [
                    "PRAGMA foreign_keys = ON",
                    "PRAGMA busy_timeout = 3000",
                    "PRAGMA journal_mode = WAL",
                ] {
                    toasty::sql::query(pragma)
                        .exec(&mut connection)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                migrations::migrate(&mut connection).await?;
                Ok::<_, String>((db, connection))
            })
            .map_err(|e| e.to_string())?;
        let database = Self {
            connection: RefCell::new(toasty_connection),
            _db: db,
            runtime,
        };
        if database.profiles()?.is_empty() {
            database.create_profile("Default")?;
        }
        Ok(database)
    }

    fn run<T>(
        &self,
        operation: impl AsyncFnOnce(&mut toasty::Connection) -> toasty::Result<T>,
    ) -> Result<T> {
        self.runtime
            .block_on(operation(&mut self.connection.borrow_mut()))
            .map_err(|e| e.to_string())
    }

    pub fn profiles(&self) -> Result<Vec<Profile>> {
        let mut rows = self.run(async |db| {
            StoredProfile::all()
                .filter(StoredProfile::fields().archived().eq(false))
                .exec(db)
                .await
        })?;
        rows.sort_by_key(|row| row.id);
        rows.into_iter()
            .map(|row| {
                Ok(Profile {
                    id: row.id,
                    name: row.name,
                    color: row.color,
                    payable: row.payable,
                    rate: row.rate,
                    currency: row.currency,
                    rules: serde_json::from_str(&row.rules).map_err(|e| e.to_string())?,
                })
            })
            .collect()
    }

    pub fn create_profile(&self, name: &str) -> Result<Profile> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Profile name cannot be empty.".into());
        }
        let rules = TimerRules::default();
        let json = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
        let row = self.run(async |db| {
            StoredProfile::create()
                .name(name)
                .color("#0083c9")
                .payable(false)
                .rate(0_i64)
                .currency("USD")
                .rules(json)
                .archived(false)
                .exec(db)
                .await
        })?;
        Ok(Profile {
            id: row.id,
            name: row.name,
            color: row.color,
            payable: row.payable,
            rate: row.rate,
            currency: row.currency,
            rules,
        })
    }

    pub fn save_profile(&self, profile: &Profile) -> Result<()> {
        if profile.name.trim().is_empty() {
            return Err("Profile name cannot be empty.".into());
        }
        if profile.rate < 0 {
            return Err("Hourly rate cannot be negative.".into());
        }
        let rules = serde_json::to_string(&profile.rules).map_err(|e| e.to_string())?;
        self.run(async |db| {
            StoredProfile::filter_by_id(profile.id)
                .update()
                .name(profile.name.trim())
                .color(profile.color.as_str())
                .payable(profile.payable)
                .rate(profile.rate)
                .currency(profile.currency.as_str())
                .rules(rules)
                .exec(db)
                .await?;
            Ok(())
        })
    }

    pub fn archive(&self, id: i64) -> Result<()> {
        self.run(async |db| {
            StoredProfile::filter_by_id(id)
                .update()
                .archived(true)
                .exec(db)
                .await?;
            Ok(())
        })
    }

    pub fn select(&self, id: i64) -> Result<()> {
        self.run(async |db| {
            let mut transaction = db.transaction().await?;
            if Setting::filter_by_key("active_profile")
                .first()
                .exec(&mut transaction)
                .await?
                .is_some()
            {
                Setting::filter_by_key("active_profile")
                    .update()
                    .value(id.to_string())
                    .exec(&mut transaction)
                    .await?;
            } else {
                Setting::create()
                    .key("active_profile")
                    .value(id.to_string())
                    .exec(&mut transaction)
                    .await?;
            }
            transaction.commit().await
        })
    }

    pub fn selected(&self) -> Option<i64> {
        self.run(async |db| {
            Setting::filter_by_key("active_profile")
                .first()
                .exec(db)
                .await
        })
        .ok()??
        .value
        .parse()
        .ok()
    }

    pub fn settings(&self) -> Result<AppSettings> {
        let value = self.run(async |db| {
            Setting::filter_by_key("app_settings")
                .first()
                .exec(db)
                .await
        })?;
        value
            .map(|setting| serde_json::from_str(&setting.value).map_err(|error| error.to_string()))
            .unwrap_or_else(|| Ok(AppSettings::default()))
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let value = serde_json::to_string(settings).map_err(|error| error.to_string())?;
        self.run(async |db| {
            if Setting::filter_by_key("app_settings")
                .first()
                .exec(db)
                .await?
                .is_some()
            {
                Setting::filter_by_key("app_settings")
                    .update()
                    .value(value)
                    .exec(db)
                    .await?;
            } else {
                Setting::create()
                    .key("app_settings")
                    .value(value)
                    .exec(db)
                    .await?;
            }
            Ok(())
        })
    }

    /// Store progress in the existing key/value table without changing the schema.
    pub fn save_timer(&self, id: i64, timer: &TimerState) -> Result<()> {
        let value = serde_json::to_string(timer).map_err(|error| error.to_string())?;
        self.run(async |db| Self::write_timer(db, id, value).await)
    }

    async fn write_timer(
        db: &mut dyn toasty::Executor,
        id: i64,
        value: String,
    ) -> toasty::Result<()> {
        let key = format!("timer_progress_{id}");
        if Setting::filter_by_key(key.as_str())
            .first()
            .exec(db)
            .await?
            .is_some()
        {
            Setting::filter_by_key(key.as_str())
                .update()
                .value(value)
                .exec(db)
                .await?;
        } else {
            Setting::create().key(key).value(value).exec(db).await?;
        }
        Ok(())
    }

    fn timers(&self) -> Result<(HashMap<i64, TimerState>, Vec<String>)> {
        let settings = self.run(async |db| Setting::all().exec(db).await)?;
        let mut timers = HashMap::new();
        let mut warnings = Vec::new();
        for setting in settings {
            let Some(id) = setting
                .key
                .strip_prefix("timer_progress_")
                .and_then(|id| id.parse::<i64>().ok())
            else {
                continue;
            };
            match serde_json::from_str::<TimerState>(&setting.value) {
                Ok(timer) if timer.valid_checkpoint() => {
                    timers.insert(id, timer);
                }
                Ok(_) => warnings.push(format!(
                    "Could not restore timer for profile {id}: invalid progress."
                )),
                Err(error) => {
                    warnings.push(format!("Could not restore timer for profile {id}: {error}"))
                }
            }
        }
        Ok((timers, warnings))
    }

    pub fn record_and_checkpoint(&self, profile: &Profile, timer: &TimerState) -> Result<()> {
        self.record_checkpoint(profile, timer, false)
    }

    /// Persist changed rules, history and fresh progress as one operation.
    pub fn apply_timer_rules(&self, profile: &Profile, timer: &TimerState) -> Result<()> {
        self.record_checkpoint(profile, timer, true)
    }

    fn record_checkpoint(
        &self,
        profile: &Profile,
        timer: &TimerState,
        change_rules: bool,
    ) -> Result<()> {
        let value = serde_json::to_string(timer).map_err(|error| error.to_string())?;
        let rules = change_rules
            .then(|| serde_json::to_string(&timer.rules))
            .transpose()
            .map_err(|error| error.to_string())?;
        let sessions = timer
            .completed
            .iter()
            .map(|focus| Ok((focus, Self::session_seconds(focus)?)))
            .collect::<Result<Vec<_>>>()?;
        self.run(async |db| {
            let mut transaction = db.transaction().await?;
            for (focus, seconds) in sessions {
                Self::insert_session(&mut transaction, profile, focus, seconds).await?;
            }
            if let Some(rules) = rules {
                StoredProfile::filter_by_id(profile.id)
                    .update()
                    .rules(rules)
                    .exec(&mut transaction)
                    .await?;
            }
            Self::write_timer(&mut transaction, profile.id, value).await?;
            transaction.commit().await
        })
    }

    fn session_seconds(focus: &CompletedFocus) -> Result<i64> {
        let seconds = i64::try_from(focus.seconds).map_err(|e| e.to_string())?;
        if seconds == 0 {
            return Err("A completed session must have a positive duration.".into());
        }
        Ok(seconds)
    }

    async fn insert_session(
        db: &mut dyn toasty::Executor,
        profile: &Profile,
        focus: &CompletedFocus,
        seconds: i64,
    ) -> toasty::Result<()> {
        StoredProfile::filter_by_id(profile.id)
            .one()
            .exec(db)
            .await?;
        StoredSession::create()
            .profile_id(profile.id)
            .started_at(focus.started_at)
            .finished_at(focus.finished_at)
            .seconds(seconds)
            .note(focus.note.as_str())
            .rate(if profile.payable { profile.rate } else { 0 })
            .currency(profile.currency.as_str())
            .exec(db)
            .await?;
        Ok(())
    }

    #[cfg(test)]
    fn record(&self, profile: &Profile, focus: &CompletedFocus) -> Result<()> {
        let seconds = Self::session_seconds(focus)?;
        self.run(async |db| Self::insert_session(db, profile, focus, seconds).await)
    }

    pub fn sessions(&self) -> Result<Vec<Session>> {
        // Fetch both tables in one read transaction. Include archived profiles;
        // metadata is current while billing fields remain session snapshots.
        let (profiles, mut sessions) = self.run(async |db| {
            let mut transaction = db.transaction().await?;
            let profiles = StoredProfile::all().exec(&mut transaction).await?;
            let sessions = StoredSession::all().exec(&mut transaction).await?;
            transaction.commit().await?;
            Ok((profiles, sessions))
        })?;
        let profiles: HashMap<_, _> = profiles.into_iter().map(|p| (p.id, p)).collect();
        sessions.sort_by_key(|s| std::cmp::Reverse((s.finished_at, s.id)));
        sessions
            .into_iter()
            .map(|row| {
                let profile = profiles.get(&row.profile_id).ok_or_else(|| {
                    format!("Missing profile {} for session {}", row.profile_id, row.id)
                })?;
                Ok(Session {
                    id: row.id,
                    profile_id: row.profile_id,
                    profile_name: profile.name.clone(),
                    color: profile.color.clone(),
                    started_at: row.started_at,
                    finished_at: row.finished_at,
                    seconds: u64::try_from(row.seconds).map_err(|e| e.to_string())?,
                    note: row.note,
                    rate: row.rate,
                    currency: row.currency,
                })
            })
            .collect()
    }
}

pub fn database_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("POMOTERRA_DB_PATH") {
        return Ok(path.into());
    }
    dirs::data_local_dir()
        .map(|path| path.join("pomoterra").join("pomoterra.sqlite3"))
        .ok_or_else(|| {
            "Could not locate your application data directory. Set POMOTERRA_DB_PATH.".into()
        })
}

#[derive(Clone)]
pub struct Library {
    pub database: Option<Rc<Database>>,
    pub profiles: Vec<Profile>,
    pub sessions: Vec<Session>,
    /// Persisted paused profile progress; never written as completed history.
    pub paused_timers: HashMap<i64, TimerState>,
    pub settings: AppSettings,
    pub error: String,
}

impl PartialEq for Library {
    fn eq(&self, other: &Self) -> bool {
        self.profiles == other.profiles
            && self.sessions == other.sessions
            && self.paused_timers == other.paused_timers
            && self.settings == other.settings
            && self.error == other.error
    }
}

impl Library {
    pub fn load() -> Self {
        Self::load_database(Database::open())
    }

    fn load_database(database: Result<Database>) -> Self {
        match database.and_then(|database| {
            Ok((
                database.profiles()?,
                database.sessions()?,
                database.settings()?,
                database.timers()?,
                Rc::new(database),
            ))
        }) {
            Ok((profiles, sessions, settings, (database_timers, warnings), database)) => Self {
                database: Some(database),
                profiles,
                sessions,
                paused_timers: database_timers,
                settings,
                error: warnings.join(" "),
            },
            Err(error) => Self {
                database: None,
                profiles: vec![],
                sessions: vec![],
                paused_timers: HashMap::new(),
                settings: AppSettings::default(),
                error: format!("Storage unavailable: {error}"),
            },
        }
    }

    pub fn update_settings(&mut self, edit: impl FnOnce(&mut AppSettings)) {
        let mut settings = self.settings.clone();
        edit(&mut settings);
        settings
            .quick_profiles
            .retain(|id| self.profiles.iter().any(|p| p.id == *id));
        settings.quick_profiles.sort_unstable();
        settings.quick_profiles.dedup();
        let result = self
            .database
            .as_ref()
            .ok_or_else(|| "Storage unavailable".to_owned())
            .and_then(|db| db.save_settings(&settings));
        match result {
            Ok(()) => {
                self.settings = settings;
                self.error.clear();
            }
            Err(error) => self.error = error,
        }
    }

    pub fn edit(&mut self, id: i64, edit: impl FnOnce(&mut Profile)) {
        let Some(index) = self.profiles.iter().position(|p| p.id == id) else {
            return;
        };
        let mut profile = self.profiles[index].clone();
        edit(&mut profile);
        profile.name = profile.name.trim().to_owned();
        let result = self
            .database
            .as_ref()
            .ok_or_else(|| "Storage unavailable".to_owned())
            .and_then(|db| db.save_profile(&profile));
        match result {
            Ok(()) => {
                // Keep the loaded history in sync without waiting for a restart.
                for session in self.sessions.iter_mut().filter(|s| s.profile_id == id) {
                    session.profile_name = profile.name.clone();
                    session.color = profile.color.clone();
                }
                self.profiles[index] = profile;
                self.error.clear();
            }
            Err(error) => self.error = error,
        }
    }
}

pub fn color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_switches_preserve_paused_progress_notes_rules_and_history() {
        use crate::store::{Phase, TimerState};
        use nsh_core::prelude::*;
        use std::time::{Duration, Instant};

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let db = Rc::new(Database::open_path(Path::new(":memory:")).unwrap());
            let first = db.profiles().unwrap().remove(0);
            let mut second = db.create_profile("Other").unwrap();
            second.rules.focus_minutes = 45;
            db.save_profile(&second).unwrap();
            let library = signal(Library {
                profiles: db.profiles().unwrap(),
                sessions: vec![],
                paused_timers: HashMap::new(),
                settings: AppSettings::default(),
                database: Some(db.clone()),
                error: String::new(),
            });
            let active = signal(first.id);
            let timer = signal(TimerState::default());
            timer.update(|state| {
                state.configure(|rules| rules.focus_minutes = 30);
                state.note = "First task".into();
                state.toggle(Instant::now() - Duration::from_secs(61));
            });
            crate::components::choose_profile(timer, library, active, first.id);
            assert!(
                timer.get().running,
                "Selecting the active profile is a no-op"
            );
            crate::components::choose_profile(timer, library, active, second.id);
            assert_eq!(active.get(), second.id);
            assert_eq!(timer.get().remaining, 45 * 60);
            assert!(!timer.get().running);
            assert!(timer.get().note.is_empty());
            let first_saved = library.get().paused_timers[&first.id].clone();
            assert!(!first_saved.running);
            assert_eq!(first_saved.remaining, 30 * 60 - 61);
            assert_eq!(db.profiles().unwrap()[0].rules.focus_minutes, 30);

            timer.update(|state| {
                state.skip();
                state.note = "Second task".into();
                state.toggle(Instant::now() - Duration::from_secs(20));
            });
            crate::components::choose_profile(timer, library, active, first.id);
            assert_eq!(timer.get(), first_saved);
            let second_saved = library.get().paused_timers[&second.id].clone();
            assert_eq!(second_saved.phase, Phase::Break);
            assert_eq!(second_saved.remaining, 5 * 60 - 20);
            assert_eq!(second_saved.note, "Second task");
            timer.update(|state| {
                let now = Instant::now();
                assert!(!state.tick(now + Duration::from_secs(3600)));
                assert_eq!(state.remaining, first_saved.remaining);
                state.toggle(now);
                state.tick(now + Duration::from_secs(10));
                assert_eq!(state.remaining, first_saved.remaining - 10);
                state.toggle(now + Duration::from_secs(10));
            });
            crate::components::choose_profile(timer, library, active, second.id);
            assert_eq!(timer.get(), second_saved);
            crate::components::choose_profile(timer, library, active, first.id);
            assert_eq!(timer.get().remaining, first_saved.remaining - 10);
            assert_eq!(timer.get().note, "First task");
            // A focus that expires just before switching belongs to the old profile.
            timer.update(|state| {
                let elapsed = state.remaining;
                state.toggle(Instant::now() - Duration::from_secs(elapsed));
            });
            crate::components::choose_profile(timer, library, active, second.id);
            let sessions = db.sessions().unwrap();
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].profile_id, first.id);
            assert_eq!(sessions[0].note, "First task");
            assert_eq!(sessions[0].seconds, 30 * 60);
            crate::components::choose_profile(timer, library, active, first.id);
            assert_eq!(timer.get().phase, Phase::Break);
            assert!(!timer.get().running);
            assert!(timer.get().completed.is_empty());
        });
        owner.dispose();
    }

    #[test]
    fn timer_progress_survives_database_reopen_and_restores_paused() {
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let path = std::env::temp_dir().join(format!(
            "pomoterra-progress-{}-{}.sqlite3",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let first_id;
        let second_id;
        let mut first = TimerState::default();
        let mut second = TimerState::default();
        let now = Instant::now();
        first.configure(|rules| {
            rules.focus_minutes = 45;
            rules.special_breaks[0] = crate::store::SpecialBreak {
                time: "09:30".into(),
                minutes: "10".into(),
            };
        });
        first.note = "Continue after reopening".into();
        first.toggle(now);
        first.check_special_break(1, 570, now + Duration::from_secs(62));
        first.tick(now + Duration::from_secs(82));
        second.skip();
        second.skip();
        second.note = "Another profile".into();
        second.toggle(now);
        second.toggle(now + Duration::from_secs(33));
        {
            let db = Database::open_path(&path).unwrap();
            assert!(db.timers().unwrap().0.is_empty());
            first_id = db.profiles().unwrap()[0].id;
            second_id = db.create_profile("Second").unwrap().id;
            db.save_timer(first_id, &first).unwrap();
            db.save_timer(second_id, &second).unwrap();
            second.note = "Updated note".into();
            db.save_timer(second_id, &second).unwrap();
            db.select(first_id).unwrap();
        }
        {
            let db = Database::open_path(&path).unwrap();
            assert_eq!(db.selected(), Some(first_id));
            let (mut timers, warnings) = db.timers().unwrap();
            assert!(warnings.is_empty());
            assert_eq!(timers.len(), 2);
            let mut restored = timers.remove(&first_id).unwrap();
            assert!(!restored.running);
            assert_eq!(restored.phase, crate::store::Phase::Break);
            assert_eq!(restored.remaining, 580);
            assert_eq!(restored.duration(), 600);
            assert_eq!(restored.note, first.note);
            assert_eq!(restored.rules, first.rules);
            assert!(!restored.tick(now + Duration::from_secs(10000)));
            assert_eq!(restored.remaining, 580);
            restored.skip();
            assert_eq!(restored.phase, crate::store::Phase::Focus);
            assert_eq!(restored.remaining, 45 * 60 - 62);
            restored.toggle(now);
            restored.tick(now + Duration::from_secs(45 * 60 - 62));
            assert_eq!(restored.completed.len(), 1);
            assert_eq!(restored.completed[0].note, first.note);
            assert_eq!(timers[&second_id], second);
            assert!(db.sessions().unwrap().is_empty());
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rule_changes_atomically_save_partial_focus_with_old_profile_billing() {
        use std::time::{Duration, Instant};

        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let mut profile = db.profiles().unwrap().remove(0);
        profile.payable = true;
        profile.rate = 4200;
        profile.currency = "EUR".into();
        db.save_profile(&profile).unwrap();
        let mut timer = TimerState::default();
        timer.note = "Working on the report".into();
        let now = Instant::now();
        timer.toggle(now);
        timer.toggle(now + Duration::from_secs(94));
        db.save_timer(profile.id, &timer).unwrap();

        let mut next = timer.clone();
        next.commit_partial_focus();
        next.configure(|rules| rules.focus_minutes = 1);
        db.run(async |db| {
            toasty::sql::statement(
                "CREATE TRIGGER reject_checkpoint BEFORE UPDATE ON settings
                 BEGIN SELECT RAISE(ABORT, 'test checkpoint failure'); END",
            )
            .exec(db)
            .await
        })
        .unwrap();
        assert!(db.apply_timer_rules(&profile, &next).is_err());
        assert!(db.sessions().unwrap().is_empty());
        assert_eq!(db.profiles().unwrap(), [profile.clone()]);
        assert_eq!(db.timers().unwrap().0[&profile.id], timer);

        db.run(async |db| {
            toasty::sql::statement("DROP TRIGGER reject_checkpoint")
                .exec(db)
                .await
        })
        .unwrap();
        db.apply_timer_rules(&profile, &next).unwrap();
        let sessions = db.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].profile_id, profile.id);
        assert_eq!(sessions[0].seconds, 94);
        assert_eq!(sessions[0].note, timer.note);
        assert_eq!(sessions[0].rate, 4200);
        assert_eq!(sessions[0].currency, "EUR");
        assert_eq!(db.profiles().unwrap()[0].rules, next.rules);
        next.completed.clear();
        assert_eq!(db.timers().unwrap().0[&profile.id], next);
    }

    #[test]
    fn failed_completion_checkpoint_rolls_back_history_and_can_be_retried() {
        use crate::store::Phase;
        use std::time::{Duration, Instant};

        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let profile = db.profiles().unwrap().remove(0);
        let mut timer = TimerState::default();
        let now = Instant::now();
        timer.toggle(now);
        timer.tick(now + Duration::from_secs(60));
        db.save_timer(profile.id, &timer).unwrap();
        let before = db.timers().unwrap().0.remove(&profile.id).unwrap();
        assert_eq!(before.phase, Phase::Focus);
        timer.tick(now + Duration::from_secs(timer.duration()));
        assert_eq!(timer.completed.len(), 1);

        db.run(async |db| {
            toasty::sql::statement(
                "CREATE TRIGGER reject_checkpoint BEFORE UPDATE ON settings
                 BEGIN SELECT RAISE(ABORT, 'test checkpoint failure'); END",
            )
            .exec(db)
            .await
        })
        .unwrap();
        let error = db.record_and_checkpoint(&profile, &timer).unwrap_err();
        assert!(error.contains("test checkpoint failure"), "{error}");
        assert!(db.sessions().unwrap().is_empty());
        assert_eq!(db.timers().unwrap().0[&profile.id], before);

        db.run(async |db| {
            toasty::sql::statement("DROP TRIGGER reject_checkpoint")
                .exec(db)
                .await
        })
        .unwrap();
        db.record_and_checkpoint(&profile, &timer).unwrap();
        assert_eq!(db.sessions().unwrap().len(), 1);
        let restored = db.timers().unwrap().0.remove(&profile.id).unwrap();
        assert_eq!(restored.phase, Phase::Break);
        assert!(!restored.running);
        assert!(restored.completed.is_empty());
    }

    #[test]
    fn paused_checkpoint_can_be_retried_after_write_failure() {
        use nsh_core::prelude::*;

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let data = Library::load_database(Database::open_path(Path::new(":memory:")));
            let id = data.profiles[0].id;
            let db = data.database.as_ref().unwrap().clone();
            let library = signal(data);
            let saved = signal(None);
            let failed = signal(None);
            let mut timer = TimerState::default();
            crate::checkpoint(&timer, id, library, saved, failed);
            db.run(async |db| {
                toasty::sql::statement(
                    "CREATE TRIGGER reject_checkpoint BEFORE UPDATE ON settings
                     BEGIN SELECT RAISE(ABORT, 'test checkpoint failure'); END",
                )
                .exec(db)
                .await
            })
            .unwrap();
            timer.note = "New draft".into();
            crate::checkpoint(&timer, id, library, saved, failed);
            assert!(library.get().error.contains("test checkpoint failure"));
            assert!(db.timers().unwrap().0[&id].note.is_empty());
            db.run(async |db| {
                toasty::sql::statement("DROP TRIGGER reject_checkpoint")
                    .exec(db)
                    .await
            })
            .unwrap();
            crate::checkpoint(&timer, id, library, saved, failed);
            assert_eq!(db.timers().unwrap().0[&id], timer);
            assert!(library.get().error.is_empty());
            assert!(failed.get().is_none());
        });
        owner.dispose();
    }

    #[test]
    fn bad_checkpoints_do_not_hide_profiles_history_settings_or_other_timers() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let good = db.profiles().unwrap().remove(0);
        let malformed = db.create_profile("Malformed checkpoint").unwrap();
        let invalid = db.create_profile("Invalid timer rules").unwrap();
        let mut timer = TimerState::default();
        timer.note = "Still here".into();
        db.save_timer(good.id, &timer).unwrap();
        db.run(async |db| Database::write_timer(db, malformed.id, "{".into()).await)
            .unwrap();
        let mut invalid_timer = TimerState::default();
        invalid_timer.rules.rounds = 0;
        db.save_timer(invalid.id, &invalid_timer).unwrap();
        db.record(
            &good,
            &CompletedFocus {
                started_at: 1,
                finished_at: 61,
                seconds: 60,
                note: String::new(),
            },
        )
        .unwrap();
        let mut settings = db.settings().unwrap();
        settings.quick_profiles = vec![good.id];
        db.save_settings(&settings).unwrap();

        let library = Library::load_database(Ok(db));
        assert!(library.database.is_some());
        assert_eq!(library.profiles.len(), 3);
        assert_eq!(library.sessions.len(), 1);
        assert_eq!(library.settings, settings);
        assert_eq!(library.paused_timers, HashMap::from([(good.id, timer)]));
        for profile in [malformed, invalid] {
            assert!(library.error.contains(&format!(
                "Could not restore timer for profile {}:",
                profile.id
            )));
        }
    }

    #[test]
    fn missing_settings_fields_use_defaults() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"continue_after_focus":true}"#).unwrap();
        assert!(settings.continue_after_focus);
        assert!(settings.close_to_tray);
        assert!(settings.system_notifications);
        assert!(!settings.continue_after_break);
        assert_eq!(settings.language, "English");
        assert!(settings.quick_profiles.is_empty());
    }

    #[test]
    fn settings_updates_persist_normalize_shortcuts_and_restore_defaults() {
        let db = Rc::new(Database::open_path(Path::new(":memory:")).unwrap());
        assert_eq!(db.settings().unwrap(), AppSettings::default());
        let profile = db.profiles().unwrap().remove(0);
        let mut library = Library {
            profiles: vec![profile.clone()],
            sessions: vec![],
            paused_timers: HashMap::new(),
            settings: AppSettings::default(),
            database: Some(db.clone()),
            error: String::new(),
        };
        library.update_settings(|settings| {
            settings.show_after_focus = true;
            settings.show_after_break = true;
            settings.close_to_tray = false;
            settings.system_notifications = false;
            settings.continue_after_focus = true;
            settings.continue_after_break = true;
            settings.quick_profiles = vec![profile.id, i64::MAX, profile.id];
        });
        assert!(library.error.is_empty());
        assert_eq!(library.settings.quick_profiles, [profile.id]);
        assert_eq!(db.settings().unwrap(), library.settings);
        library.update_settings(|settings| *settings = AppSettings::default());
        assert_eq!(db.settings().unwrap(), AppSettings::default());
        library.database = None;
        library.update_settings(|settings| settings.close_to_tray = false);
        assert!(!library.error.is_empty());
        assert_eq!(library.settings, AppSettings::default());
    }

    #[test]
    fn memory_databases_are_isolated_and_selection_can_be_replaced() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let other = Database::open_path(Path::new(":memory:")).unwrap();
        assert_eq!(db.selected(), None);
        let profile = db.create_profile("Second").unwrap();
        db.select(1).unwrap();
        db.select(profile.id).unwrap();
        assert_eq!(db.selected(), Some(profile.id));
        assert_eq!(other.selected(), None);
        assert_eq!(other.profiles().unwrap().len(), 1);
        assert!(db.create_profile("  ").is_err());
    }

    #[test]
    fn database_constraints_reject_invalid_writes() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let mut profile = db.profiles().unwrap().remove(0);
        profile.rate = -1;
        assert!(db.save_profile(&profile).is_err());
        assert_eq!(db.profiles().unwrap()[0].rate, 0);
        for seconds in [0, u64::MAX] {
            assert!(
                db.record(
                    &profile,
                    &CompletedFocus {
                        started_at: 100,
                        finished_at: 100,
                        seconds,
                        note: String::new(),
                    }
                )
                .is_err()
            );
        }
        assert!(db.sessions().unwrap().is_empty());
    }

    #[test]
    fn profiles_sessions_and_archiving_round_trip() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let mut profile = db.profiles().unwrap().remove(0);
        profile.name = "Client work".into();
        profile.payable = true;
        profile.rate = 12550;
        profile.rules.focus_minutes = 50;
        profile.rules.special_breaks[0].time = "12:30".into();
        db.save_profile(&profile).unwrap();
        assert_eq!(db.profiles().unwrap()[0], profile);
        db.select(profile.id).unwrap();
        assert_eq!(db.selected(), Some(profile.id));
        let focus = CompletedFocus {
            started_at: 100,
            finished_at: 1600,
            seconds: 1500,
            note: "Implement history".into(),
        };
        db.record(&profile, &focus).unwrap();
        profile.rate = 999;
        profile.name = "Renamed".into();
        profile.color = "#a855f7".into();
        profile.currency = "EUR".into();
        db.save_profile(&profile).unwrap();
        db.archive(profile.id).unwrap();
        assert!(db.profiles().unwrap().is_empty());
        let sessions = db.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].profile_id, profile.id);
        assert_eq!(sessions[0].profile_name, "Renamed");
        assert_eq!(sessions[0].color, "#a855f7");
        assert_eq!(sessions[0].currency, "USD");
        assert_eq!(sessions[0].earnings(), 5229);
        assert_eq!(sessions[0].note, focus.note);
        assert_eq!(sessions[0].rate, 12550);
    }

    #[test]
    fn profile_edits_update_loaded_history_only_for_that_profile() {
        let db = Rc::new(Database::open_path(Path::new(":memory:")).unwrap());
        let first = db.profiles().unwrap().remove(0);
        let second = db.create_profile("Other").unwrap();
        let focus = CompletedFocus {
            started_at: 100,
            finished_at: 3700,
            seconds: 3600,
            note: "Keep this note".into(),
        };
        db.record(&first, &focus).unwrap();
        db.record(&second, &focus).unwrap();
        let mut library = Library {
            profiles: db.profiles().unwrap(),
            sessions: db.sessions().unwrap(),
            paused_timers: HashMap::new(),
            settings: AppSettings::default(),
            database: Some(db.clone()),
            error: String::new(),
        };
        let original = library.sessions.clone();
        library.edit(first.id, |p| {
            p.name = "  Renamed  ".into();
            p.color = "#008c69".into();
            p.payable = true;
            p.rate = 999;
            p.currency = "EUR".into();
        });
        assert!(library.error.is_empty());
        assert_eq!(library.profiles[0].name, "Renamed");
        assert_eq!(library.sessions, db.sessions().unwrap());
        assert_eq!(library.sessions[0], original[0]);
        assert_eq!(library.sessions[1].profile_name, "Renamed");
        assert_eq!(library.sessions[1].color, "#008c69");
        assert_eq!(library.sessions[1].note, focus.note);
        assert_eq!(library.sessions[1].rate, 0);
        assert_eq!(library.sessions[1].currency, "USD");
        let saved = library.sessions.clone();
        library.edit(first.id, |p| p.name = "  ".into());
        assert!(!library.error.is_empty());
        assert_eq!(library.sessions, saved);
        assert_eq!(library.profiles[0].name, "Renamed");
    }

    #[test]
    fn sessions_require_an_existing_profile() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let mut profile = db.profiles().unwrap().remove(0);
        let focus = CompletedFocus {
            started_at: 100,
            finished_at: 1600,
            seconds: 1500,
            note: String::new(),
        };
        db.record(&profile, &focus).unwrap();
        profile.id += 100;
        assert!(db.record(&profile, &focus).is_err());
        assert_eq!(db.sessions().unwrap().len(), 1);
    }

    #[test]
    fn database_survives_reopening() {
        let path = std::env::temp_dir().join(format!(
            "pomoterra-test-{}-{}.sqlite3",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        {
            let db = Database::open_path(&path).unwrap();
            let profile = db.create_profile("Persistent").unwrap();
            db.select(profile.id).unwrap();
            let settings = AppSettings {
                language: "Español".into(),
                quick_profiles: vec![profile.id],
                ..Default::default()
            };
            db.save_settings(&settings).unwrap();
            db.record(
                &profile,
                &CompletedFocus {
                    started_at: 100,
                    finished_at: 1600,
                    seconds: 1500,
                    note: "Persistent history".into(),
                },
            )
            .unwrap();
        }
        let db = Database::open_path(&path).unwrap();
        let profile = &db.profiles().unwrap()[1];
        assert_eq!(profile.name, "Persistent");
        assert_eq!(db.selected(), Some(profile.id));
        let settings = db.settings().unwrap();
        assert_eq!(settings.language, "Español");
        assert_eq!(settings.quick_profiles, [profile.id]);
        let sessions = db.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].profile_id, profile.id);
        assert_eq!(sessions[0].note, "Persistent history");
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
