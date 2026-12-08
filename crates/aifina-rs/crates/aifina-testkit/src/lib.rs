//! Shared integration-test fixtures.
#![forbid(unsafe_code)]
use std::net::TcpListener as StdTcpListener;
use std::process::Command;
use std::time::{Duration, Instant};

/// Isolated PostgreSQL 19 test server.
pub struct TestPg19 {
    container: String,
    port: u16,
    /// Initial database name.
    pub src_db: String,
}

impl TestPg19 {
    /// Start an isolated server for the selected database and bootstrap profile.
    pub fn start(tag: &str, database: &str, password: &str) -> Result<Self, String> {
        let l = StdTcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        drop(l);
        let container = format!("aifina-{tag}-{}-{port}", std::process::id());
        let _ = Command::new("docker")
            .args(["rm", "-f", &container])
            .output();
        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &container,
                "-e",
                &format!("POSTGRES_PASSWORD={password}"),
                "-e",
                &format!("POSTGRES_DB={database}"),
                "-p",
                &format!("127.0.0.1:{port}:5432"),
                "postgres:19.0-trixie",
                "postgres",
                "-c",
                "password_encryption=scram-sha-256",
                "-c",
                "jit=off",
                "-c",
                "timezone=UTC",
            ])
            .output()
            .map_err(|e| format!("docker run failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ok = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    &format!("PGPASSWORD={password}"),
                    &container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    database,
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            if ok && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = Command::new("docker")
                    .args(["rm", "-f", &container])
                    .output();
                return Err("timed out waiting for pg19 container".to_owned());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(Self {
            container,
            port,
            src_db: database.to_owned(),
        })
    }

    /// Connection URL for a test login.
    pub fn dsn(&self, db: &str, user: &str, pw: &str) -> String {
        format!("postgres://{user}:{pw}@127.0.0.1:{}/{db}", self.port)
    }
}

impl Drop for TestPg19 {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.container])
            .output();
    }
}

pub mod document_scenario;
pub mod license;

pub mod journal_scenario;
pub mod number_scenario;
mod register_scenario;

pub mod journal_history;
pub mod journal_probe;
pub mod month_close_fixtures;
pub mod month_close_scenario;
pub mod period_scenario;
pub mod settlement_scenario;
pub mod tax_bundle;
pub mod tax_history;
pub mod tax_reconcile;
pub mod tax_scenario;
pub mod vat_scenario;
