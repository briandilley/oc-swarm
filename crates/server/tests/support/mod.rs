//! Runs the real server program against a real PostgreSQL. `./check` provides both.
#![allow(dead_code, reason = "each test file uses a different part")]

pub mod accounts;
pub mod backend;
pub mod bot_github;
pub mod browser;
pub mod builder;
pub mod building;
pub mod commands;
pub mod discord;
pub mod executable;
pub mod git;
pub mod github;
pub mod home;
pub mod installation;
pub mod keeper;
#[path = "../../../worker/tests/support/left.rs"]
pub mod left;
pub mod link;
pub mod models;
pub mod notify;
pub mod passkey;
pub mod phone;
pub mod programs;
pub mod provider;
pub mod registry;
pub mod second;
pub mod slack;
pub mod terminals;
pub mod without_agents;
pub mod worker;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use sqlx::{Connection, Executor, PgConnection};
use tempfile::{NamedTempFile, TempDir};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::{Child, Command},
    task::AbortHandle,
    time::{sleep, timeout},
};

pub const PATIENCE: Duration = Duration::from_secs(20);
/// How long a server may take until its database is ready. In a new one it makes everything first, which takes
/// many times as long while other tests do the same.
const LONGEST_START: Duration = Duration::from_secs(60);

pub fn postgres() -> String {
    std::env::var("TEST_POSTGRES").expect("run the tests with ./check, which starts PostgreSQL")
}

/// When the backup was made that [`TestDatabase::restore`] restores.
pub const MADE: &str = "2026-01-02T03:04:05Z";

fn admin() -> TestDatabase {
    TestDatabase {
        name: "postgres".into(),
    }
}

/// An empty database of the test's own.
pub struct TestDatabase {
    pub name: String,
}

/// As if the server had been older until now, when each plan had only one login, with the same ID.
/// Something else has to replace the views, or run the same migration again.
pub const BEFORE_LOGINS: &str = "
    DROP TRIGGER leave_plan ON plan_logins;
    DROP FUNCTION leave_plan;
    DROP FUNCTION settle_plan;
    DROP TABLE former_logins;
    DROP VIEW usable_plans;
    CREATE OR REPLACE VIEW active_agents AS SELECT id FROM agents;
    CREATE OR REPLACE VIEW agent_ties AS SELECT id, false AS works, false AS waits FROM agents;
    ALTER TABLE ai_connections DROP CONSTRAINT ai_connections_key_check,
        ADD COLUMN agent_id uuid REFERENCES agents ON DELETE CASCADE,
        ADD COLUMN own_folder boolean NOT NULL DEFAULT false;
    UPDATE ai_connections c SET agent_id = l.agent_id,
        own_folder = l.own_folder AND provider = 'claude-plan'
    FROM plan_logins l WHERE plan_id = c.id;
    ALTER TABLE ai_connections
        ADD CONSTRAINT ai_connections_own_folder_check
            CHECK (provider = 'claude-plan' OR NOT own_folder),
        ADD CONSTRAINT ai_connections_plan_check CHECK (
            (provider IN ('claude-plan', 'chatgpt-plan')) = (agent_id IS NOT NULL)
            AND CASE WHEN provider IN ('claude-plan', 'chatgpt-plan', 'shared') THEN api_key IS NULL
                ELSE api_key IS NOT NULL OR provider = 'compatible' END);
    CREATE INDEX ai_connections_agent ON ai_connections (agent_id);
    CREATE UNIQUE INDEX ai_connections_claude ON ai_connections (agent_id)
        WHERE provider = 'claude-plan' AND NOT own_folder;
    UPDATE plan_logins SET id = plan_id;
    ALTER TABLE plan_logins DROP COLUMN plan_id, DROP COLUMN agent_id, DROP COLUMN own_folder,
        DROP COLUMN unsure, DROP COLUMN new_sign_in, DROP COLUMN awake_until;
    ALTER TABLE plan_logins RENAME TO plans;
    ALTER INDEX plan_logins_pkey RENAME TO plans_pkey;
    ALTER TABLE plans ADD CONSTRAINT claude_plans_id_fkey
        FOREIGN KEY (id) REFERENCES ai_connections ON DELETE CASCADE;
    CREATE VIEW usable_plans AS SELECT id FROM plans;
    DELETE FROM _sqlx_migrations WHERE version = 96";

impl TestDatabase {
    pub async fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "test_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        admin().run(&format!("CREATE DATABASE {name}")).await;
        Self { name }
    }

    pub fn url(&self) -> String {
        self.url_through(&postgres())
    }

    pub fn url_through(&self, address: &str) -> String {
        format!("postgres://postgres:test@{address}/{}", self.name)
    }

    /// Arranges a state that would take too long to reach, such as an expiry.
    pub async fn run(&self, sql: &str) {
        let mut connection = PgConnection::connect(&self.url()).await.unwrap();
        connection
            .execute(sqlx::AssertSqlSafe(sql.to_owned()))
            .await
            .unwrap();
    }

    /// What an agent daemon calls the only login of a plan. The two have different IDs.
    pub async fn login(&self, plan: &str) -> String {
        let login = format!("SELECT id::text FROM plan_logins WHERE plan_id = '{plan}'");
        self.text(&login).await
    }

    /// A copy of what is there now, for [`Self::restore`]. The server has to be stopped.
    pub async fn back_up(&self) -> Self {
        let name = format!("{}_backup", self.name);
        let copy = format!("CREATE DATABASE {name} TEMPLATE {}", self.name);
        admin().run(&copy).await;
        Self { name }
    }

    /// Where its server keeps the contents of files that wait.
    pub fn waiting_files(&self) -> PathBuf {
        waiting_files(&self.url())
    }

    /// As servers from before left it, which kept these files in the database.
    pub async fn keep_files_inside(&self) {
        for sql in files_inside(&self.waiting_files()) {
            self.run(&sql).await;
        }
    }

    /// Does what `deploy/restore` does with the database.
    pub async fn restore(&self, backup: Self) {
        let drop = format!("DROP DATABASE {} WITH (FORCE)", self.name);
        admin().run(&drop).await;
        let rename = format!("ALTER DATABASE {} RENAME TO {}", backup.name, self.name);
        admin().run(&rename).await;
        self.finish_restore().await;
    }

    /// As if everything here came from a backup.
    pub async fn finish_restore(&self) {
        let made = MADE.replace(['-', ':', 'Z'], "").replace('T', "-");
        let mut finish = command(&self.url());
        finish.args(["finish-restore", "--made", &made]);
        let ended = finish.output().await.unwrap();
        assert!(ended.status.success(), "{ended:?}");
    }

    /// Runs this in a change that only ends once the connection is closed.
    pub async fn hold(&self, sql: &str) -> PgConnection {
        let mut connection = PgConnection::connect(&self.url()).await.unwrap();
        let sql = sqlx::AssertSqlSafe(format!("BEGIN; {sql}"));
        connection.execute(sql).await.unwrap();
        connection
    }

    pub async fn count(&self, table: &str) -> String {
        self.text(&format!("SELECT count(*)::text FROM {table}"))
            .await
    }

    pub async fn text(&self, sql: &str) -> String {
        let mut connection = PgConnection::connect(&self.url()).await.unwrap();
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&mut connection)
            .await
            .unwrap()
    }
}

/// The same for all tests, because each has its own database.
fn encryption_key() -> &'static Path {
    static KEY: LazyLock<NamedTempFile> = LazyLock::new(|| {
        let file = NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "5e".repeat(32)).unwrap();
        file
    });
    KEY.path()
}

/// The same folder for each server with this database.
fn waiting_files(database_url: &str) -> PathBuf {
    static FOLDER: LazyLock<TempDir> = LazyLock::new(|| tempfile::tempdir().unwrap());
    let name = database_url.rsplit('/').next().unwrap();
    FOLDER.path().join(name.split('?').next().unwrap())
}

/// What brings a database back to when it had the files that wait, and takes them from this folder.
pub fn files_inside(folder: &Path) -> Vec<String> {
    let before = "ALTER TABLE prompt_files DROP COLUMN waits_until,
             ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
         DELETE FROM _sqlx_migrations WHERE version = 87";
    let mut all = vec![before.to_owned()];
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let attempt = path.file_name().unwrap().to_str().unwrap();
        // 1 MB each, and what makes them longer when they are encrypted.
        for (number, part) in fs::read(&path).unwrap().chunks((1 << 20) + 29).enumerate() {
            let part: String = part.iter().map(|byte| format!("{byte:02x}")).collect();
            all.push(format!(
                "INSERT INTO prompt_file_parts SELECT id, {number}, '\\x{part}' FROM prompt_files
                 WHERE attempt = '{attempt}'"
            ));
        }
        fs::remove_file(&path).unwrap();
    }
    all
}

pub fn command(database_url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_swarm-server"));
    command
        .env_clear()
        .env("SWARM_LISTEN", "127.0.0.1:0")
        .env("DATABASE_URL", database_url)
        .env("SWARM_ENCRYPTION_KEY_FILE", encryption_key())
        .env("SWARM_WAITING_FILES", waiting_files(database_url))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

/// What a running program has printed so far.
#[derive(Clone, Default)]
pub struct Output(Arc<Mutex<String>>);

impl Output {
    pub fn follow(stream: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let output = Self::default();
        let seen = output.0.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut seen = seen.lock().unwrap();
                seen.push_str(&line);
                seen.push('\n');
            }
        });
        output
    }

    pub fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }

    pub async fn wait_for_line(&self, containing: &str) -> String {
        timeout(PATIENCE, async {
            loop {
                let found = self
                    .text()
                    .lines()
                    .find(|line| line.contains(containing))
                    .map(str::to_owned);
                if let Some(line) = found {
                    return line;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("never printed {containing:?}:\n{}", self.text()))
    }

    /// Forgets what was printed, to wait for something to be printed again.
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

/// The most memory that a program had since this began, in bytes.
pub struct Peak(Arc<AtomicU64>, AbortHandle);

impl Peak {
    pub fn of(process: &Child) -> Self {
        let id = process.id().unwrap().to_string();
        let most = Arc::new(AtomicU64::new(0));
        let seen = most.clone();
        let looks = tokio::spawn(async move {
            loop {
                let asked = Command::new("ps").args(["-o", "rss=", "-p", &id]).output();
                let said = String::from_utf8(asked.await.unwrap().stdout).unwrap();
                let now = said.trim().parse::<u64>().unwrap_or(0) * 1024;
                seen.fetch_max(now, Ordering::Relaxed);
                sleep(Duration::from_millis(50)).await;
            }
        });
        Self(most, looks.abort_handle())
    }

    pub fn so_far(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Drop for Peak {
    fn drop(&mut self) {
        self.1.abort();
    }
}

pub struct Server {
    pub process: Child,
    output: Output,
    pub url: String,
}

impl Server {
    pub async fn start(database_url: &str) -> Self {
        Self::run(command(database_url)).await
    }

    pub async fn run(mut command: Command) -> Self {
        // With previews, browsers only use the server by this name.
        let mut settings = command.as_std().get_envs();
        let previews = settings.any(|(name, _)| name == "SWARM_PREVIEW_PORTS");
        let host = if previews { "localhost" } else { "127.0.0.1" };
        let mut process = command.stderr(Stdio::inherit()).spawn().unwrap();
        let output = Output::follow(process.stdout.take().unwrap());
        let mut server = Self {
            process,
            output,
            url: String::new(),
        };
        let line = server.wait_for_line("server started").await;
        let (_, port) = line.trim().rsplit_once(':').unwrap();
        server.url = format!("http://{host}:{port}");
        server
    }

    /// At the same address, so that everyone finds it again.
    pub async fn start_again(&mut self, database: &TestDatabase, settings: &[(String, String)]) {
        let address = self.url.replace("http://", "");
        let address = address.replace("localhost", "127.0.0.1");
        let mut command = command(&database.url());
        command
            .env("SWARM_LISTEN", address)
            .envs(settings.iter().cloned());
        *self = Self::run(command).await;
        self.wait_for_ready(200).await;
    }

    /// Everything the server has printed so far.
    pub fn output(&self) -> String {
        self.output.text()
    }

    pub async fn wait_for_line(&self, containing: &str) -> String {
        self.output.wait_for_line(containing).await
    }

    pub fn log(&self) -> String {
        self.output.text()
    }

    pub async fn status(&self, path: &str) -> u16 {
        let response = reqwest::get(format!("{}{path}", self.url)).await.unwrap();
        response.status().as_u16()
    }

    pub async fn wait_for_ready(&self, expected: u16) {
        timeout(LONGEST_START, async {
            while self.status("/ready").await != expected {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("/ready never returned {expected}"));
    }

    pub async fn stop(mut self) {
        let pid = self.process.id().unwrap().to_string();
        Command::new("kill").arg(pid).status().await.unwrap();
        let exit = timeout(PATIENCE, self.process.wait()).await.unwrap();
        assert!(exit.unwrap().success(), "server should stop cleanly");
    }
}
