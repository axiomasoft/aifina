//! Isolated PostgreSQL 19.0 + Yandex Odyssey 1.3+ transaction-pooling stack for CI & E2E tests.

use std::net::TcpListener;
use std::process::Command;
use std::time::{Duration, Instant};

/// Isolated PostgreSQL 19.0 + Yandex Odyssey 1.3+ transaction-pooling stack for CI & E2E tests.
pub struct IsolatedPg19WithOdyssey {
    network_name: Option<String>,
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
                network_name: None,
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

        let l1 = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let pg_port = l1.local_addr().map_err(|e| e.to_string())?.port();
        drop(l1);

        let l2 = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let odyssey_port = l2.local_addr().map_err(|e| e.to_string())?.port();
        drop(l2);

        let pid = std::process::id();
        let net_name = format!("aifina-rls-net-{pid}-{pg_port}");
        let pg_cname = format!("aifina-rls-pg-{pid}-{pg_port}");
        let ody_cname = format!("aifina-rls-ody-{pid}-{odyssey_port}");

        let _ = Command::new("docker")
            .args(["rm", "-f", &ody_cname, &pg_cname])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net_name])
            .output();

        let net_out = Command::new("docker")
            .args(["network", "create", &net_name])
            .output()
            .map_err(|e| format!("docker network create failed: {e}"))?;
        if !net_out.status.success() {
            return Err(format!(
                "docker network create failed: {}",
                String::from_utf8_lossy(&net_out.stderr)
            ));
        }

        let pg_out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &pg_cname,
                "--network",
                &net_name,
                "--network-alias",
                "pg19-rls-primary",
                "-e",
                &format!("POSTGRES_PASSWORD={super_pw}"),
                "-e",
                &format!("POSTGRES_DB={db_name}"),
                "-p",
                &format!("127.0.0.1:{pg_port}:5432"),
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
            ])
            .output()
            .map_err(|e| format!("failed to launch postgres:19.0-trixie: {e}"))?;
        if !pg_out.status.success() {
            let _ = Command::new("docker")
                .args(["network", "rm", &net_name])
                .output();
            return Err(format!(
                "docker run postgres:19.0-trixie failed: {}",
                String::from_utf8_lossy(&pg_out.stderr)
            ));
        }

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let probe = Command::new("docker")
                .args([
                    "exec", &pg_cname, "psql", "-U", "postgres", "-d", db_name, "-c", "SELECT 1",
                ])
                .output();
            if matches!(probe, Ok(o) if o.status.success())
                && std::net::TcpStream::connect(("127.0.0.1", pg_port)).is_ok()
            {
                break;
            }
            if Instant::now() >= deadline {
                let _ = Command::new("docker")
                    .args(["rm", "-f", &pg_cname])
                    .output();
                let _ = Command::new("docker")
                    .args(["network", "rm", &net_name])
                    .output();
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
                 host \"pg19-rls-primary\"\n\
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
        let conf_path =
            std::env::temp_dir().join(format!("aifina-rls-ody-{pid}-{odyssey_port}.conf"));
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
                &net_name,
                "-p",
                &format!("127.0.0.1:{odyssey_port}:6432"),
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
            let _ = std::fs::remove_file(&conf_path);
            let _ = Command::new("docker")
                .args(["rm", "-f", &pg_cname])
                .output();
            let _ = Command::new("docker")
                .args(["network", "rm", &net_name])
                .output();
            return Err(format!(
                "docker run Odyssey `{ody_image}` failed: {}",
                String::from_utf8_lossy(&ody_out.stderr)
            ));
        }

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
                let _ = Command::new("docker")
                    .args(["rm", "-f", &ody_cname, &pg_cname])
                    .output();
                let _ = Command::new("docker")
                    .args(["network", "rm", &net_name])
                    .output();
                let _ = std::fs::remove_file(&conf_path);
                return Err(format!(
                    "timed out waiting for Yandex Odyssey on 127.0.0.1:{odyssey_port}; logs: {logs}"
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        Ok(Self {
            network_name: Some(net_name),
            pg_container: Some(pg_cname),
            odyssey_container: Some(ody_cname),
            odyssey_conf_path: Some(conf_path),
            host: "127.0.0.1".to_owned(),
            pg_port,
            odyssey_port,
            db_name: db_name.to_owned(),
            super_pw: super_pw.to_owned(),
            runtime_pw: runtime_pw.to_owned(),
        })
    }
}

impl Drop for IsolatedPg19WithOdyssey {
    fn drop(&mut self) {
        if let Some(name) = &self.odyssey_container {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
        if let Some(name) = &self.pg_container {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
        if let Some(net) = &self.network_name {
            let _ = Command::new("docker").args(["network", "rm", net]).output();
        }
        if let Some(path) = &self.odyssey_conf_path {
            let _ = std::fs::remove_file(path);
        }
    }
}
