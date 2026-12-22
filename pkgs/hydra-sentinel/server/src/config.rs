use crate::model::BuildMachine;
use ipnet::IpNet;
use serde::Deserialize;
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use url::Url;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// Optional base URL of the Hydra web server (only required for GitHub webhook forwarding)
    pub hydra_base_url: Option<Url>,

    /// Address + port for HTTP/WebSocket control plane
    pub listen_addr: SocketAddr,

    /// Optional address + port for the transparent gRPC builder proxy
    pub grpc_listen_addr: Option<SocketAddr>,

    /// Upstream hydra-queue-runner gRPC endpoint (required when grpc_listen_addr is set)
    pub queue_runner_addr: Option<String>,

    /// Optional GitHub webhook secret for authenticating push events
    pub github_webhook_secret_file: Option<PathBuf>,

    /// Whitelisted client/builder IPs (empty disables IP filtering)
    #[serde(default)]
    pub allowed_ips: Vec<IpNet>,

    /// Time after not hearing from a client over WebSocket before considering it offline
    #[serde(
        with = "humantime_serde",
        default = "Config::default_heartbeat_timeout"
    )]
    pub heartbeat_timeout: Duration,

    /// Maximum time to wait for a sleeping machine/VM builder to connect after a build arrives
    #[serde(with = "humantime_serde", default = "Config::default_boot_timeout")]
    pub boot_timeout: Duration,

    /// Optional bearer token file for upstream queue-runner auth
    pub upstream_authorization_file: Option<PathBuf>,

    /// Optional bearer token file required from downstream builders
    pub downstream_authorization_file: Option<PathBuf>,

    /// List of known build machines (and any VMs they host)
    #[serde(default)]
    pub build_machines: Vec<BuildMachine>,
}

impl Config {
    fn default_heartbeat_timeout() -> Duration {
        Duration::from_secs(60)
    }

    fn default_boot_timeout() -> Duration {
        Duration::from_secs(120)
    }
}
