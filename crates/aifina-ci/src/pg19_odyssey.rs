//! Isolated PostgreSQL 19.0 + Yandex Odyssey 1.3+ transaction-pooling stack for CI & E2E tests.

use std::process::Command;
use std::time::{Duration, Instant};

/// Isolated PostgreSQL 19.0 + Yandex Odyssey 1.3+ transaction-pooling stack for CI & E2E tests.
pub struct IsolatedPg19WithOdyssey {
    pg_container: Option<String>,
    odyssey_container: Option<String>,
    odyssey_conf_path: Option<std::path::PathBuf>,
    host: String,
    pg_port: u16,
    odyssey_port: u16,
    db_name: String,
    /// Superuser password (`postgres`).
    pub super_pw: String,
    runtime_pw: String,
}

impl IsolatedPg19WithOdyssey {
    /// Direct PostgreSQL `:5432` DSN (superuser / migrator / control-plane).
    #[must_use]
    pub fn direct_dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@{}:{}/{}",
            self.host, self.pg_port, self.db_name
        )
    }

    /// Yandex Odyssey `:6432` transaction-pooled runtime DSN (`aifina_runtime`).
    #[must_use]
    pub fn odyssey_runtime_dsn(&self) -> String {
        format!(
            "postgres://aifina_runtime:{}@{}:{}/{}",
            self.runtime_pw, self.host, self.odyssey_port, self.db_name
        )
    }

    /// Starts an isolated PostgreSQL 19.0 container + Yandex Odyssey 1.3+ transaction pooler
    /// (`pool "transaction"`, `pool_size 1`).
    pub fn start(db_name: &str, super_pw: &str, runtime_pw: &str) -> Result<Self, String> {
        Self::start_inner(db_name, super_pw, runtime_pw, false)
    }

    /// Starts a test cluster with PostgreSQL's per-statement counters available to the control plane.
    /// An externally provided PostgreSQL must preload `pg_stat_statements` itself.
    pub fn start_with_statement_stats(
        db_name: &str,
        super_pw: &str,
        runtime_pw: &str,
    ) -> Result<Self, String> {
        Self::start_inner(db_name, super_pw, runtime_pw, true)
    }

    fn start_inner(
        db_name: &str,
        super_pw: &str,
        runtime_pw: &str,
        statement_stats: bool,
    ) -> Result<Self, String> {
        if let (Ok(host), Ok(port_s), Ok(ody_port_s), Ok(db), Ok(pw), Ok(rt_pw)) = (
            std::env::var("AIFINA_RLS_PG19_HOST"),
            std::env::var("AIFINA_RLS_PG19_PORT"),
            std::env::var("AIFINA_RLS_ODYSSEY_PORT"),
            std::env::var("AIFINA_RLS_PG19_DB"),
            std::env::var("AIFINA_RLS_PG19_SUPER_PW"),
            std::env::var("AIFINA_RLS_RUNTIME_PW"),
        ) {
            let pg_port: u16 = port_s.parse().map_err(|e| format!("bad pg port: {e}"))?;
            let odyssey_port: u16 = ody_port_s
                .parse()
                .map_err(|e| format!("bad odyssey port: {e}"))?;
            return Ok(Self {
                pg_container: None,
                odyssey_container: None,
                odyssey_conf_path: None,
                host,
                pg_port,
                odyssey_port,
                db_name: db,
                super_pw: pw,
                runtime_pw: rt_pw,
            });
        }

        let id = aifina_core::CommandReceiptId::generate();
        let pg_cname = format!("aifina-rls-pg-{id}");
        let ody_cname = format!("aifina-rls-ody-{id}");
        let mut launch = Command::new("docker");
        launch.args([
            "run",
            "-d",
            "--rm",
            "--name",
            &pg_cname,
            "-e",
            &format!("POSTGRES_PASSWORD={super_pw}"),
            "-e",
            &format!("POSTGRES_DB={db_name}"),
            "-p",
            "127.0.0.1::5432",
            "-p",
            "127.0.0.1::6432",
            "postgres:19.0-trixie",
            "postgres",
            "-c",
            "password_encryption=scram-sha-256",
            "-c",
            "jit=off",
            "-c",
            "default_toast_compression=lz4",
            "-c",
            "timezone=UTC",
        ]);
        if statement_stats {
            launch.args(["-c", "shared_preload_libraries=pg_stat_statements"]);
        }
        let pg_out = launch
            .output()
            .map_err(|e| format!("failed to launch postgres:19.0-trixie: {e}"))?;
        if !pg_out.status.success() {
            return Err(format!(
                "docker run postgres:19.0-trixie failed: {}",
                String::from_utf8_lossy(&pg_out.stderr)
            ));
        }

        let mut stack = Self {
            pg_container: Some(pg_cname.clone()),
            odyssey_container: None,
            odyssey_conf_path: None,
            host: "127.0.0.1".to_owned(),
            pg_port: 0,
            odyssey_port: 0,
            db_name: db_name.to_owned(),
            super_pw: super_pw.to_owned(),
            runtime_pw: runtime_pw.to_owned(),
        };
        let pg_port = published_port(&pg_cname, "5432/tcp")?;
        let odyssey_port = published_port(&pg_cname, "6432/tcp")?;
        stack.pg_port = pg_port;
        stack.odyssey_port = odyssey_port;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let probe = Command::new("docker")
                .args([
                    "exec",
                    &pg_cname,
                    "pg_isready",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    db_name,
                ])
                .output();
            if matches!(probe, Ok(o) if o.status.success())
                && std::net::TcpStream::connect(("127.0.0.1", pg_port)).is_ok()
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err("timed out waiting for isolated PG 19 container".to_owned());
            }
            std::thread::sleep(Duration::from_millis(200));
        }

        // Render Yandex Odyssey transaction-pooling config (`pool_size 1` guarantees deterministic
        // backend reuse across independent client connections).
        let ody_conf = format!(
            "daemonize no\n\
             pid_file \"/tmp/odyssey.pid\"\n\
             log_format \"%p %t %l [%i %s] (%c) %m\\n\"\n\
             log_to_stdout yes\n\
             log_syslog no\n\
             log_debug no\n\
             workers 2\n\
             resolvers 1\n\
             readahead 8192\n\
             cache_coroutine 10000\n\
             coroutine_stack_size 24\n\
             listen {{\n\
                 host \"*\"\n\
                 port 6432\n\
                 backlog 128\n\
             }}\n\
             storage \"pg19_rls_primary\" {{\n\
                 type \"remote\"\n\
                 host \"127.0.0.1\"\n\
                 port 5432\n\
             }}\n\
             database \"{db_name}\" {{\n\
                 user \"aifina_runtime\" {{\n\
                     authentication \"scram-sha-256\"\n\
                     password \"{runtime_pw}\"\n\
                     storage \"pg19_rls_primary\"\n\
                     storage_password \"{runtime_pw}\"\n\
                     pool \"transaction\"\n\
                     pool_size 1\n\
                     pool_timeout 5000\n\
                     pool_ttl 300\n\
                     maintain_params no\n\
                     pool_discard no\n\
                     pool_smart_discard no\n\
                     pool_cancel yes\n\
                     pool_rollback yes\n\
                     pool_reserve_prepared_statement yes\n\
                     client_fwd_error yes\n\
                 }}\n\
             }}\n"
        );
        let conf_path = std::env::temp_dir().join(format!("{ody_cname}.conf"));
        stack.odyssey_conf_path = Some(conf_path.clone());
        std::fs::write(&conf_path, ody_conf)
            .map_err(|e| format!("failed to write Odyssey config: {e}"))?;

        let ody_image = std::env::var("AIFINA_ODYSSEY_IMAGE")
            .unwrap_or_else(|_| "ghcr.io/yandex/odyssey:latest".to_owned());
        let mount_arg = format!("{}:/etc/odyssey/odyssey.conf:ro", conf_path.display());
        let ody_out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &ody_cname,
                "--network",
                &format!("container:{pg_cname}"),
                "-v",
                &mount_arg,
                "--entrypoint",
                "/app/odyssey",
                &ody_image,
                "/etc/odyssey/odyssey.conf",
            ])
            .output()
            .map_err(|e| format!("failed to launch Yandex Odyssey `{ody_image}`: {e}"))?;
        if !ody_out.status.success() {
            return Err(format!(
                "docker run Odyssey `{ody_image}` failed: {}",
                String::from_utf8_lossy(&ody_out.stderr)
            ));
        }

        stack.odyssey_container = Some(ody_cname.clone());
        let ody_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if std::net::TcpStream::connect(("127.0.0.1", odyssey_port)).is_ok() {
                break;
            }
            if Instant::now() >= ody_deadline {
                let logs = Command::new("docker")
                    .args(["logs", &ody_cname])
                    .output()
                    .map(|o| {
                        format!(
                            "{}{}",
                            String::from_utf8_lossy(&o.stdout),
                            String::from_utf8_lossy(&o.stderr)
                        )
                    })
                    .unwrap_or_default();
                return Err(format!(
                    "timed out waiting for Yandex Odyssey on 127.0.0.1:{odyssey_port}; logs: {logs}"
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        Ok(stack)
    }
}

/// Docker atomically allocates a host port for each loopback-only publication.
fn published_port(container: &str, port: &str) -> Result<u16, String> {
    let output = Command::new("docker")
        .args(["port", container, port])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "docker port {port}: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let raw = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    raw.trim()
        .strip_prefix("127.0.0.1:")
        .ok_or_else(|| format!("unexpected loopback port binding {raw:?}"))?
        .parse()
        .map_err(|e| format!("invalid {port} binding: {e}"))
}

impl Drop for IsolatedPg19WithOdyssey {
    fn drop(&mut self) {
        if let Some(name) = &self.odyssey_container {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
        if let Some(name) = &self.pg_container {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
        if let Some(path) = &self.odyssey_conf_path {
            let _ = std::fs::remove_file(path);
        }
    }
}
