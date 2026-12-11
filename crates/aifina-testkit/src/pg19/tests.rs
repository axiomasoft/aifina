use super::TestPg19;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const OWNER: &str = "AIFINA_PG19_LIFECYCLE_OWNER";
const MARKER: &str = "AIFINA_PG19_CONTAINER_ID=";

fn fixture_owner() -> Result<(), Box<dyn Error>> {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let server = SERVER
        .get_or_init(|| TestPg19::start("lifecycle", "postgres", "fixture"))
        .as_ref()
        .map_err(Clone::clone)?;
    let inspected = Command::new("docker")
        .args(["inspect", "--format", "{{.Id}}", &server.container])
        .output()?;
    assert!(inspected.status.success());
    println!("{MARKER}{}", String::from_utf8(inspected.stdout)?.trim());
    std::io::stdout().flush()?;
    std::io::stdin().read_to_end(&mut Vec::new())?;
    Ok(())
}

fn listed_container(id: &str) -> Result<String, Box<dyn Error>> {
    let found = Command::new("docker")
        .args(["ps", "-aq", "--no-trunc", "--filter", &format!("id={id}")])
        .output()?;
    if !found.status.success() {
        return Err(String::from_utf8_lossy(&found.stderr).into_owned().into());
    }
    Ok(String::from_utf8(found.stdout)?.trim().to_owned())
}

#[test]
fn shared_server_is_removed_after_owner_exit_or_kill() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(OWNER).is_some() {
        return fixture_owner();
    }
    for kill_owner in [false, true] {
        let mut owner = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "pg19::tests::shared_server_is_removed_after_owner_exit_or_kill",
                "--nocapture",
            ])
            .env(OWNER, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut output = BufReader::new(owner.stdout.take().ok_or("missing fixture owner stdout")?);
        let mut line = String::new();
        let id = loop {
            line.clear();
            if output.read_line(&mut line)? == 0 {
                return Err(
                    format!("fixture owner exited before readiness: {}", owner.wait()?).into(),
                );
            }
            if let Some((_, id)) = line.split_once(MARKER) {
                break id.trim().to_owned();
            }
        };
        assert!(id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(listed_container(&id)?, id);
        if kill_owner {
            owner.kill()?;
        }
        assert_eq!(owner.wait()?.success(), !kill_owner);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !listed_container(&id)?.is_empty() {
            assert!(
                Instant::now() < deadline,
                "container {id} survived owner exit (kill={kill_owner})"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("removed pg19 container {id} after owner exit (kill={kill_owner})");
    }
    Ok(())
}
