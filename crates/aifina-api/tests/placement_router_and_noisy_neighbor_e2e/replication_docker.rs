use super::*;

fn free_tcp_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    Ok(port)
}

fn wait_docker_pg_ready(
    container: &str,
    port: u16,
    db: &str,
    super_pw: &str,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            let ok = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    &format!("PGPASSWORD={super_pw}"),
                    container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-p",
                    "5432",
                    "-U",
                    "postgres",
                    "-d",
                    db,
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let logs = Command::new("docker")
        .args(["logs", "--tail", "40", container])
        .output()
        .map(|o| {
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )
        })
        .unwrap_or_default();
    Err(format!(
        "timed out waiting for PG19 container {container} on port {port}; logs:\n{logs}"
    ))
}

fn wait_odyssey_ready(container: &str, port: u16, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let running = Command::new("docker")
            .args(["inspect", "-f", "{{.State.Running}}", container])
            .output()
            .ok()
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "true");
        if !running {
            let logs = Command::new("docker")
                .args(["logs", "--tail", "40", container])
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
                "Odyssey container {container} exited during startup; logs:\n{logs}"
            ));
        }
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(format!(
        "timed out waiting for Odyssey container {container} on port {port}"
    ))
}

pub(super) fn start_primary_and_standby() -> Result<Pg19PrimaryStandbyDocker, String> {
    let pid = std::process::id();
    let net = format!("aifina-p21-e2e-net-{pid}");
    let primary_c = format!("aifina-p21-e2e-pri-{pid}");
    let standby_c = format!("aifina-p21-e2e-ro-{pid}");
    let odyssey_c = format!("aifina-p21-e2e-ody-{pid}");
    let primary_port = free_tcp_port()?;
    let standby_port = free_tcp_port()?;
    let odyssey_port = free_tcp_port()?;
    // Exact database name routed by shipped `infra/odyssey/odyssey.conf`
    let db_name = "aifina_pod_0001".to_owned();
    let super_pw = "aifina_test_pw".to_owned();

    let _ = Command::new("docker")
        .args(["rm", "-f", &odyssey_c, &standby_c, &primary_c])
        .output();
    let _ = Command::new("docker")
        .args(["network", "rm", &net])
        .output();

    let net_out = Command::new("docker")
        .args(["network", "create", &net])
        .output()
        .map_err(|e| format!("docker network create failed: {e}"))?;
    if !net_out.status.success() {
        return Err(format!(
            "docker network create stderr: {}",
            String::from_utf8_lossy(&net_out.stderr)
        ));
    }

    let init_dir = repo_root().join("infra/pg19/init");
    let init_sql_mount = format!(
        "{}:/docker-entrypoint-initdb.d/00_cluster_roles_and_extensions.sql:ro",
        init_dir
            .join("00_cluster_roles_and_extensions.sql")
            .display()
    );
    let init_sh_mount = format!(
        "{}:/docker-entrypoint-initdb.d/01_configure_role_passwords_and_hba.sh:ro",
        init_dir
            .join("01_configure_role_passwords_and_hba.sh")
            .display()
    );

    // Boot primary using the EXACT shipped init scripts (00_cluster_roles_and_extensions.sql +
    // 01_configure_role_passwords_and_hba.sh) with network alias `pg19-pod-0001-primary` matching
    // shipped `infra/odyssey/odyssey.conf`!
    let pri_out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &primary_c,
            "--network",
            &net,
            "--network-alias",
            "pg19-pod-0001-primary",
            "--hostname",
            "pg19-pod-0001-primary",
            "-e",
            &format!("POSTGRES_PASSWORD={super_pw}"),
            "-e",
            &format!("POSTGRES_DB={db_name}"),
            "-e",
            "POSTGRES_INITDB_ARGS=--auth-host=scram-sha-256 --auth-local=scram-sha-256",
            "-e",
            "AIFINA_MIGRATOR_PASSWORD=aifina_mig_pw",
            "-e",
            "AIFINA_RUNTIME_PASSWORD=aifina_rt_pw",
            "-e",
            "AIFINA_WORKER_PASSWORD=aifina_wk_pw",
            "-e",
            "AIFINA_CP_RUNTIME_PASSWORD=aifina_cprt_pw",
            "-e",
            "AIFINA_REPLICATOR_PASSWORD=aifina_rep_pw",
            "-e",
            "AIFINA_ENABLE_REPLICATION_HBA=true",
            "-v",
            &init_sql_mount,
            "-v",
            &init_sh_mount,
            "-p",
            &format!("127.0.0.1:{primary_port}:5432"),
            "postgres:19.0-trixie",
            "postgres",
            "-c",
            "password_encryption=scram-sha-256",
            "-c",
            "wal_level=replica",
            "-c",
            "max_wal_senders=6",
            "-c",
            "max_replication_slots=6",
            "-c",
            "hot_standby=on",
            "-c",
            "jit=off",
            "-c",
            "wal_writer_delay=10ms",
            "-c",
            "wal_writer_flush_after=0",
            "-c",
            "timezone=UTC",
        ])
        .output()
        .map_err(|e| format!("docker run primary failed: {e}"))?;
    if !pri_out.status.success() {
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(format!(
            "docker run primary stderr: {}",
            String::from_utf8_lossy(&pri_out.stderr)
        ));
    }

    if let Err(e) = wait_docker_pg_ready(
        &primary_c,
        primary_port,
        &db_name,
        &super_pw,
        Duration::from_secs(30),
    ) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &primary_c])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(e);
    }

    // Standby connects directly to primary using ONLY the HBA rule and credentials installed
    // by the shipped `01_configure_role_passwords_and_hba.sh` (ZERO manual HBA patching!).
    let standby_script = "mkdir -p /var/lib/postgresql/standby && rm -rf /var/lib/postgresql/standby/* && \
        PGPASSWORD=aifina_rep_pw pg_basebackup -h pg19-pod-0001-primary -p 5432 -U aifina_replicator -D /var/lib/postgresql/standby -Fp -Xs -P -R && \
        chown -R postgres:postgres /var/lib/postgresql/standby && chmod 0700 /var/lib/postgresql/standby && \
        exec gosu postgres postgres -D /var/lib/postgresql/standby -c hot_standby=on -c jit=off -c timezone=UTC";

    let ro_out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &standby_c,
            "--network",
            &net,
            "--network-alias",
            "pg19-pod-0001-standby",
            "--hostname",
            "pg19-pod-0001-standby",
            "-p",
            &format!("127.0.0.1:{standby_port}:5432"),
            "--entrypoint",
            "bash",
            "postgres:19.0-trixie",
            "-c",
            standby_script,
        ])
        .output()
        .map_err(|e| format!("docker run standby failed: {e}"))?;
    if !ro_out.status.success() {
        let _ = Command::new("docker")
            .args(["rm", "-f", &primary_c])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(format!(
            "docker run standby stderr: {}",
            String::from_utf8_lossy(&ro_out.stderr)
        ));
    }

    if let Err(e) = wait_docker_pg_ready(
        &standby_c,
        standby_port,
        &db_name,
        &super_pw,
        Duration::from_secs(30),
    ) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &standby_c, &primary_c])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(e);
    }

    // Boot LIVE Yandex Odyssey 1.5+ pooler using the EXACT shipped `infra/odyssey/odyssey.conf`
    // and `infra/odyssey/start-odyssey.sh` so E2E verifies real SCRAM-SHA-256 authentication,
    // RW primary routing, RO `storage_db` standby routing, and top-level `WAIT FOR LSN`!
    let odyssey_dir = repo_root().join("infra/odyssey");
    let odyssey_conf_mount = format!(
        "{}:/etc/odyssey/odyssey.conf.in:ro",
        odyssey_dir.join("odyssey.conf").display()
    );
    let odyssey_start_mount = format!(
        "{}:/usr/local/bin/start-odyssey.sh:ro",
        odyssey_dir.join("start-odyssey.sh").display()
    );
    let odyssey_image = std::env::var("AIFINA_ODYSSEY_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/yandex/odyssey:latest".to_owned());

    let ody_out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &odyssey_c,
            "--network",
            &net,
            "-e",
            "AIFINA_RUNTIME_PASSWORD=aifina_rt_pw",
            "-e",
            "AIFINA_WORKER_PASSWORD=aifina_wk_pw",
            "-v",
            &odyssey_conf_mount,
            "-v",
            &odyssey_start_mount,
            "-p",
            &format!("127.0.0.1:{odyssey_port}:6432"),
            "--entrypoint",
            "/usr/bin/tini",
            &odyssey_image,
            "--",
            "/usr/local/bin/start-odyssey.sh",
        ])
        .output()
        .map_err(|e| format!("docker run odyssey failed: {e}"))?;
    if !ody_out.status.success() {
        let _ = Command::new("docker")
            .args(["rm", "-f", &standby_c, &primary_c])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(format!(
            "docker run odyssey stderr: {}",
            String::from_utf8_lossy(&ody_out.stderr)
        ));
    }

    let inst = Pg19PrimaryStandbyDocker {
        network_name: net,
        primary_container: primary_c,
        standby_container: standby_c,
        odyssey_container: odyssey_c,
        primary_port,
        standby_port,
        odyssey_port,
        db_name,
        super_pw,
    };
    wait_odyssey_ready(
        &inst.odyssey_container,
        inst.odyssey_port,
        Duration::from_secs(15),
    )?;
    Ok(inst)
}
