//! Ordered SQLite migrations, executed through Toasty's connection.
use super::Result;
use toasty::{Executor, sql};

// Append migrations; never edit a migration after releasing it.
const MIGRATIONS: &[&[&str]] = &[&[
    "CREATE TABLE profiles (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, color TEXT NOT NULL, payable INTEGER NOT NULL, rate INTEGER NOT NULL, currency TEXT NOT NULL, rules TEXT NOT NULL, archived INTEGER NOT NULL)",
    "CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, profile_id INTEGER NOT NULL, started_at INTEGER NOT NULL, finished_at INTEGER NOT NULL, seconds INTEGER NOT NULL, note TEXT NOT NULL, rate INTEGER NOT NULL, currency TEXT NOT NULL)",
    "CREATE TABLE settings (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL)",
]];
const LEDGER: &str = "pomoterra_schema_migrations";

pub(super) async fn migrate(connection: &mut toasty::Connection) -> Result<()> {
    let mut transaction = connection.transaction().await.map_err(|e| e.to_string())?;
    let result = apply(&mut transaction).await;
    match result {
        Ok(()) => transaction.commit().await.map_err(|e| e.to_string()),
        Err(error) => {
            // Dropping an uncommitted Toasty transaction rolls back its changes.
            drop(transaction);
            Err(format!("Database migration failed: {error}"))
        }
    }
}

async fn apply(db: &mut dyn Executor) -> Result<()> {
    // PRAGMA user_version is shared by SQLite clients and host tooling, so
    // Pomoterra keeps its own migration history in a dedicated table.
    let ledger_exists = !sql::query(format!(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = '{LEDGER}'"
    ))
    .exec(db)
    .await
    .map_err(|e| e.to_string())?
    .is_empty();
    let version: usize = if ledger_exists {
        let rows = sql::query(format!("SELECT COALESCE(MAX(version), 0) FROM {LEDGER}"))
            .exec(db)
            .await
            .map_err(|e| e.to_string())?;
        rows.first()
            .and_then(|row| row.as_record())
            .and_then(|row| row.first())
            .and_then(|value| match value {
                toasty::stmt::Value::I64(value) => usize::try_from(*value).ok(),
                toasty::stmt::Value::I32(value) => usize::try_from(*value).ok(),
                _ => None,
            })
            .ok_or_else(|| "Could not read the Pomoterra migration version".to_owned())?
    } else {
        0
    };
    if version > MIGRATIONS.len() {
        return Err(format!(
            "Database schema version {version} is newer than supported version {}. Upgrade Pomoterra to open it.",
            MIGRATIONS.len()
        ));
    }
    let tables = sql::query(format!(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name != '{LEDGER}' AND name NOT LIKE '__toasty_%'"
    ))
    .exec(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut current = version;
    if current == 0 && !tables.is_empty() {
        // Releases before migrations used this same layout. Adopt it only after
        // validation; never infer that an arbitrary old database is compatible.
        validate(db).await?;
        sql::statement(format!(
            "CREATE TABLE IF NOT EXISTS {LEDGER} (version INTEGER PRIMARY KEY NOT NULL, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)"
        ))
        .exec(db)
        .await
        .map_err(|e| e.to_string())?;
        sql::statement(format!("INSERT INTO {LEDGER} (version) VALUES (1)"))
            .exec(db)
            .await
            .map_err(|e| e.to_string())?;
        current = 1;
    }
    for (index, statements) in MIGRATIONS.iter().enumerate().skip(current) {
        for statement in *statements {
            sql::statement(*statement)
                .exec(db)
                .await
                .map_err(|e| e.to_string())?;
        }
        if index == 0 {
            sql::statement(format!(
                "CREATE TABLE IF NOT EXISTS {LEDGER} (version INTEGER PRIMARY KEY NOT NULL, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)"
            ))
            .exec(db)
            .await
            .map_err(|e| e.to_string())?;
        }
        sql::statement(format!(
            "INSERT INTO {LEDGER} (version) VALUES ({})",
            index + 1
        ))
        .exec(db)
        .await
        .map_err(|e| e.to_string())?;
    }
    validate(db).await
}

async fn validate(db: &mut dyn Executor) -> Result<()> {
    for (table, expected) in [
        (
            "profiles",
            &[
                ("id", "INTEGER"),
                ("name", "TEXT"),
                ("color", "TEXT"),
                ("payable", "INTEGER"),
                ("rate", "INTEGER"),
                ("currency", "TEXT"),
                ("rules", "TEXT"),
                ("archived", "INTEGER"),
            ][..],
        ),
        (
            "sessions",
            &[
                ("id", "INTEGER"),
                ("profile_id", "INTEGER"),
                ("started_at", "INTEGER"),
                ("finished_at", "INTEGER"),
                ("seconds", "INTEGER"),
                ("note", "TEXT"),
                ("rate", "INTEGER"),
                ("currency", "TEXT"),
            ][..],
        ),
        ("settings", &[("key", "TEXT"), ("value", "TEXT")][..]),
    ] {
        let rows = sql::query(format!(
            "SELECT name, upper(type), CAST(pk AS TEXT) FROM pragma_table_info('{table}')"
        ))
        .exec(db)
        .await
        .map_err(|e| e.to_string())?;
        for (name, kind) in expected {
            let found = rows.iter().any(|row| {
                row.as_record().is_some_and(|fields| {
                    let actual_type = fields.get(1).and_then(|v| v.as_str()).unwrap_or("");
                    let compatible_type = actual_type == *kind
                        || (*kind == "INTEGER" && matches!(actual_type, "BIGINT" | "BOOLEAN"));
                    let is_key = *name == "id" || (table == "settings" && *name == "key");
                    fields.first().and_then(|v| v.as_str()) == Some(*name)
                        && compatible_type
                        && (!is_key || fields.get(2).and_then(|v| v.as_str()) == Some("1"))
                })
            });
            if !found {
                return Err(format!(
                    "Unsupported schema: {table}.{name} must have type {kind}. The database has not been reset."
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::Database;
    use std::path::Path;

    fn execute(db: &Database, statement: &str) {
        db.run(async |connection| {
            sql::statement(statement).exec(connection).await?;
            Ok(())
        })
        .unwrap();
    }

    fn migrate_again(db: &Database) -> Result<()> {
        db.runtime
            .block_on(migrate(&mut db.connection.borrow_mut()))
    }

    fn version(db: &Database) -> i64 {
        db.run(async |connection| {
            sql::query(format!("SELECT CAST(MAX(version) AS TEXT) FROM {LEDGER}"))
                .exec(connection)
                .await
        })
        .unwrap()[0]
            .as_record_unwrap()[0]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn fresh_schema_and_repeated_migrations_preserve_data() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let profile = db.profiles().unwrap().remove(0);
        assert_eq!(version(&db), 1);
        migrate_again(&db).unwrap();
        assert_eq!(db.profiles().unwrap(), [profile]);
    }

    #[test]
    fn adopts_schema_created_by_previous_toasty_releases() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        execute(&db, "DROP TABLE sessions");
        execute(&db, "DROP TABLE profiles");
        execute(&db, "DROP TABLE settings");
        db.runtime
            .block_on(db.connection.borrow_mut().push_schema())
            .unwrap();
        execute(&db, "DROP TABLE pomoterra_schema_migrations");
        let profile = db.create_profile("Existing release").unwrap();
        migrate_again(&db).unwrap();
        assert_eq!(version(&db), 1);
        assert_eq!(db.profiles().unwrap(), [profile]);
    }

    #[test]
    fn failed_migration_rolls_back_ddl_and_version_changes() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let mut connection = db.connection.borrow_mut();
        let error = db.runtime.block_on(async {
            let mut transaction = connection.transaction().await.unwrap();
            sql::statement("CREATE TABLE migration_probe (id INTEGER)")
                .exec(&mut transaction)
                .await
                .unwrap();
            sql::statement("INSERT INTO pomoterra_schema_migrations (version) VALUES (42)")
                .exec(&mut transaction)
                .await
                .unwrap();
            let error = sql::statement("INVALID MIGRATION SQL")
                .exec(&mut transaction)
                .await
                .unwrap_err();
            drop(transaction);
            error
        });
        drop(connection);
        assert!(!error.to_string().is_empty());
        assert_eq!(version(&db), 1);
        let rows = db
            .run(async |connection| {
                sql::query("SELECT name FROM sqlite_master WHERE name = 'migration_probe'")
                    .exec(connection)
                    .await
            })
            .unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn adopts_unversioned_schema_without_losing_profiles_history_or_settings() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let profile = db.create_profile("Keep me").unwrap();
        db.select(profile.id).unwrap();
        db.record(
            &profile,
            &crate::store::CompletedFocus {
                started_at: 10,
                finished_at: 1510,
                seconds: 1500,
                note: "Preserve history".into(),
            },
        )
        .unwrap();
        let timer = crate::store::TimerState::default();
        db.save_timer(profile.id, &timer).unwrap();
        let profiles = db.profiles().unwrap();
        let sessions = db.sessions().unwrap();
        execute(&db, "DROP TABLE pomoterra_schema_migrations");
        migrate_again(&db).unwrap();
        assert_eq!(version(&db), 1);
        assert_eq!(db.profiles().unwrap(), profiles);
        assert_eq!(db.sessions().unwrap(), sessions);
        assert_eq!(db.selected(), Some(profile.id));
        let (timers, warnings) = db.timers().unwrap();
        assert!(warnings.is_empty());
        assert_eq!(timers[&profile.id], timer);
    }

    #[test]
    fn legacy_sqlite_version_two_is_adopted_without_changing_user_version() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let profiles = db.profiles().unwrap();
        execute(&db, "DROP TABLE pomoterra_schema_migrations");
        execute(&db, "PRAGMA user_version = 2");
        migrate_again(&db).unwrap();
        assert_eq!(version(&db), 1);
        assert_eq!(db.profiles().unwrap(), profiles);
        let rows = db
            .run(async |connection| {
                sql::query("SELECT CAST(user_version AS TEXT) FROM pragma_user_version")
                    .exec(connection)
                    .await
            })
            .unwrap();
        assert_eq!(rows[0].as_record_unwrap()[0].as_str(), Some("2"));
        let created = db.create_profile("Works after migration").unwrap();
        assert!(db.profiles().unwrap().contains(&created));
    }

    #[test]
    fn newer_schema_is_rejected_without_changes() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        let profiles = db.profiles().unwrap();
        execute(
            &db,
            "INSERT INTO pomoterra_schema_migrations (version) VALUES (999)",
        );
        assert!(migrate_again(&db).unwrap_err().contains("newer"));
        assert_eq!(version(&db), 999);
        assert_eq!(db.profiles().unwrap(), profiles);
    }

    #[test]
    fn incompatible_schema_is_not_adopted_or_reset() {
        let db = Database::open_path(Path::new(":memory:")).unwrap();
        execute(
            &db,
            "ALTER TABLE sessions RENAME COLUMN note TO legacy_note",
        );
        execute(&db, "DROP TABLE pomoterra_schema_migrations");
        assert!(migrate_again(&db).unwrap_err().contains("sessions.note"));
        assert!(
            db.run(async |connection| {
                sql::query(
                    "SELECT name FROM sqlite_master WHERE name = 'pomoterra_schema_migrations'",
                )
                .exec(connection)
                .await
            })
            .unwrap()
            .is_empty()
        );
        assert!(!db.profiles().unwrap().is_empty());
        execute(
            &db,
            "ALTER TABLE sessions RENAME COLUMN legacy_note TO note",
        );
        migrate_again(&db).unwrap();
        assert_eq!(version(&db), 1);
    }
}
