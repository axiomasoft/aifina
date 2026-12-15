use aifina_core::PrefixedUlid;
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

// The only writer of this container's stdin belongs to the test process. EOF also
// arrives when a static fixture's owner exits or is killed without running Drop.
const RUN_WHILE_ATTACHED: &str = r#"
exec 3<&0
docker-entrypoint.sh postgres "$@" </dev/null 3<&- &
server=$!
(
    IFS= read -r unused <&3 || :
    kill -INT "$server" 2>/dev/null || exit 0
    sleep 5
    kill -KILL "$server" 2>/dev/null || :
) &
wait "$server"
"#;

/// Isolated PostgreSQL 19 test server.
pub struct TestPg19 {
    container: String,
    docker: Child,
    port: u16,
    /// Initial database name.
    pub src_db: String,
}

impl TestPg19 {
    /// Start an isolated server for the selected database and bootstrap profile.
    pub fn start(tag: &str, database: &str, password: &str) -> Result<Self, String> {
        Self::start_with_settings(tag, database, password, &[])
    }

    /// Start a server with additional PostgreSQL configuration settings (`name=value`).
    pub fn start_with_settings(
        tag: &str,
        database: &str,
        password: &str,
        settings: &[&str],
    ) -> Result<Self, String> {
        Self::start_image(tag, database, password, "postgres:19.0-trixie", settings)
    }

    /// Start a PG19 extension fixture without changing other suites' server image.
    pub fn start_image(
        tag: &str,
        database: &str,
        password: &str,
        image: &str,
        settings: &[&str],
    ) -> Result<Self, String> {
        Self::launch(tag, database, password, image, settings, false)
    }

    /// Reserve a loopback-only second PostgreSQL port for a physical standby
    /// inside the same memory-limited fixture. Both clusters use the image's
    /// disk-backed /var/lib/postgresql volume.
    pub fn start_with_standby_port(
        tag: &str,
        database: &str,
        password: &str,
    ) -> Result<Self, String> {
        Self::launch(tag, database, password, "postgres:19.0-trixie", &[], true)
    }

    /// Reserve the restore port for a custom PG19 backup image with WAL archiving.
    pub fn start_recovery_image(
        tag: &str,
        database: &str,
        password: &str,
        image: &str,
        settings: &[&str],
    ) -> Result<Self, String> {
        Self::launch(tag, database, password, image, settings, true)
    }

    /// Docker target for managing the fixture's standby with pg_basebackup and pg_ctl.
    pub fn container_name(&self) -> &str {
        &self.container
    }

    fn launch(
        tag: &str,
        database: &str,
        password: &str,
        image: &str,
        settings: &[&str],
        standby: bool,
    ) -> Result<Self, String> {
        let id = PrefixedUlid::generate("tst").map_err(|e| e.to_string())?;
        let container = format!("aifina-{tag}-{id}");
        let docker = Command::new("docker")
            .args([
                "run",
                "--rm",
                "-i",
                "--attach",
                "stdin",
                "--attach",
                "stdout",
                "--name",
                &container,
                "-e",
                &format!("POSTGRES_PASSWORD={password}"),
                "-e",
                &format!("POSTGRES_DB={database}"),
                "-p",
                "127.0.0.1::5432",
            ])
            .args(
                standby
                    .then_some(["-p", "127.0.0.1::5433", "--memory=2g", "--memory-swap=2g"])
                    .into_iter()
                    .flatten(),
            )
            .args([
                image,
                "sh",
                "-c",
                RUN_WHILE_ATTACHED,
                "postgres-fixture",
                "-c",
                "password_encryption=scram-sha-256",
                "-c",
                "jit=off",
                "-c",
                "timezone=UTC",
            ])
            .args(settings.iter().flat_map(|setting| ["-c", *setting]))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("docker run failed: {e}"))?;
        let mut server = Self {
            container,
            docker,
            port: 0,
            src_db: database.to_owned(),
        };
        server.port = server.wait_until_ready(password)?;
        Ok(server)
    }

    fn wait_until_ready(&mut self, password: &str) -> Result<u16, String> {
        // docker run also pulls the pinned image on a clean developer machine.
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some(status) = self.docker.try_wait().map_err(|e| e.to_string())? {
                return Err(format!(
                    "docker run for {} exited with {status}",
                    self.container
                ));
            }
            let check = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    &format!("PGPASSWORD={password}"),
                    &self.container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    &self.src_db,
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .map_err(|e| format!("check pg19 readiness: {e}"))?;
            if check.status.success() {
                let port = Command::new("docker")
                    .args(["port", &self.container, "5432/tcp"])
                    .output()
                    .map_err(|e| format!("find pg19 port: {e}"))?;
                if !port.status.success() {
                    return Err(String::from_utf8_lossy(&port.stderr).into_owned());
                }
                let binding = String::from_utf8_lossy(&port.stdout);
                let address: SocketAddr = binding
                    .trim()
                    .parse()
                    .map_err(|e| format!("invalid pg19 port {binding}: {e}"))?;
                if TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok() {
                    return Ok(address.port());
                }
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timed out waiting for pg19 {}: {}",
                    self.container,
                    String::from_utf8_lossy(&check.stderr)
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Connection URL for a test login.
    pub fn dsn(&self, db: &str, user: &str, pw: &str) -> String {
        format!("postgres://{user}:{pw}@127.0.0.1:{}/{db}", self.port)
    }

    /// Direct host port assigned by Docker.
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for TestPg19 {
    fn drop(&mut self) {
        // Child::wait closes stdin before waiting for the attached docker run.
        let _ = self.docker.wait();
    }
}

#[cfg(test)]
mod tests;
