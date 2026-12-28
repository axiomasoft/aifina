//! Docker and Caddy adapters for one dedicated host.
use crate::{
    Config, Result,
    protocol::{Action, Order},
};
use aifina_store_pg::{PgPool, control_plane::dedicated::DedicatedPlacement};
use erp_sdk_core::canonicalize_jcs_bytes;
use reqwest::{Client, StatusCode};
use serde_json::json;
use std::time::Duration;
use tokio::process::Command;

pub(crate) struct Host {
    config: Config,
    cp: PgPool,
    admin: Client,
}

impl Order {
    pub(super) fn database(&self) -> String {
        self.instance_id.to_ascii_lowercase()
    }

    fn replica(&self, n: u8) -> String {
        format!(
            "{}-{}-{n}",
            self.release.product_code,
            self.database().replace('_', "-")
        )
    }
}

async fn docker(args: &[&str]) -> Result<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(90),
        Command::new("docker")
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

impl Host {
    pub(super) async fn new(config: Config, dsn: &str) -> Result<Self> {
        let admin = Client::builder()
            .unix_socket(config.caddy_socket.clone())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            config,
            cp: PgPool::connect(dsn).await?,
            admin,
        })
    }

    pub(super) async fn execute(&self, o: &Order, action: Action, replay: bool) -> Result<()> {
        let cfg = &self.config;
        let placement = DedicatedPlacement::new(
            &self.cp,
            &o.release.control_plane_schema,
            &o.tenant_id,
            &o.org_id,
            &o.instance_id,
        )?;
        let dsn = |template: &str| template.replace("{database}", &o.database());
        if matches!(action, Action::AdmitRuntime | Action::PublishRoute) {
            placement.check_delivery().await?;
        }
        match action {
            Action::ReserveInstance => Ok(()),
            Action::CreateDatabase => placement.create_database(&cfg.template_db, replay).await,
            Action::CommitPlacement => placement.commit(&dsn(&cfg.migration_dsn)).await,
            Action::ApplyEntitlement => {
                placement
                    .entitle(&dsn(&cfg.dp_dsn), &cfg.license_keys)
                    .await
            }
            Action::AdmitRuntime => self.admit(o).await,
            Action::PublishRoute => self.publish(o).await,
        }
    }

    async fn admit(&self, o: &Order) -> Result<()> {
        if docker(&["info", "--format", "{{.CgroupVersion}}"]).await? != "2" {
            return Err("cgroups v2 required".into());
        }
        let r = &o.release;
        for i in [1, 2] {
            let name = o.replica(i);
            let label = format!("axioma.instance={}", o.instance_id);
            let found = docker(&[
                "ps",
                "-aq",
                "--filter",
                &format!("name=^/{name}$"),
                "--filter",
                &format!("label={label}"),
            ])
            .await?;
            if found.is_empty() {
                let mut args = vec![
                    "run",
                    "-d",
                    "--name",
                    &name,
                    "--network",
                    &self.config.network,
                    "--user=65532:65532",
                    "--read-only",
                    "--cap-drop=ALL",
                    "--security-opt=no-new-privileges",
                    "--memory=2g",
                    "--memory-swap=2g",
                    "--cpus=2",
                    "--pids-limit=256",
                    "--restart=unless-stopped",
                    "--label",
                    &label,
                    "--label",
                ];
                let product = format!("axioma.product={}", r.product_code);
                let env = self
                    .config
                    .runtime_env
                    .to_str()
                    .ok_or("env file")?
                    .replace("{database}", &o.database());
                let dir = std::path::Path::new(&env).parent().ok_or("env directory")?;
                let mount = format!("type=bind,src={},dst=/run/axioma,readonly", dir.display());
                args.extend([product.as_str(), "--env-file", &env, "--mount", &mount]);
                let vars: Vec<_> = r
                    .env_template
                    .iter()
                    .map(|(key, value)| {
                        format!(
                            "{}{}={}",
                            r.env_prefix,
                            key,
                            value
                                .replace("{database}", &o.database())
                                .replace("{instance}", &o.instance_id)
                        )
                    })
                    .collect();
                for v in &vars {
                    args.extend(["--env", v]);
                }
                args.push(&r.image_ref);
                docker(&args).await?;
            }
            let image = docker(&[
                "inspect",
                "--format",
                "{{.Config.Image}} {{.State.Running}}",
                &name,
            ])
            .await?;
            if image != format!("{} true", r.image_ref) {
                return Err("replica unavailable".into());
            }
            docker(&["exec", &name, &r.health_program, &r.health_argument]).await?;
        }
        Ok(())
    }

    async fn publish(&self, o: &Order) -> Result<()> {
        let fqdn = format!("{}.{}", o.slug, o.release.base_domain);
        let upstreams =
            [1, 2].map(|i| json!({"dial":format!("{}:{}",o.replica(i),o.release.port)}));
        let id = o.database();
        let route = json!({"@id":id,"match":[{"host":[fqdn]}],"handle":[{"handler":"reverse_proxy","upstreams":upstreams}],"terminal":true});
        let url = format!("http://localhost/id/{id}");
        let get = self.admin.get(&url).send().await?;
        let write = match get.status() {
            StatusCode::NOT_FOUND => self
                .admin
                .put("http://localhost/config/apps/http/servers/srv0/routes/0"),
            StatusCode::OK => self.admin.patch(&url),
            _ => return Err("Caddy Admin unavailable".into()),
        };
        write
            .header("Content-Type", "application/json")
            .body(canonicalize_jcs_bytes(&route)?)
            .send()
            .await?
            .error_for_status()?;
        let applied = self
            .admin
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        if serde_json::from_slice::<serde_json::Value>(&applied)? != route {
            return Err("route mismatch".into());
        }
        Ok(())
    }
}
