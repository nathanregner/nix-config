use ipnet::IpNet;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub server_addr: String,
    pub host_name: String,
    #[serde(
        with = "humantime_serde",
        default = "Config::default_heartbeat_interval"
    )]
    pub heartbeat_interval: Duration,

    /// Optional local hydra-builder command managed by this client
    pub builder: Option<BuilderConfig>,

    /// Optional hosted VMs to wake on demand and/or TCP-forward to the server
    #[serde(default)]
    pub vms: Vec<VmConfig>,
}

impl Config {
    fn default_heartbeat_interval() -> Duration {
        Duration::from_secs(30)
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BuilderConfig {
    /// Executable path (e.g. "/nix/store/.../bin/hydra-builder")
    pub command: String,

    /// CLI arguments passed to the builder executable
    #[serde(default)]
    pub args: Vec<String>,

    /// Extra environment variables passed to the builder process
    #[serde(default)]
    pub env: HashMap<String, String>,

    /// Keep the spawned builder alive for this long after the last build finishes
    #[serde(
        with = "humantime_serde",
        default = "BuilderConfig::default_idle_timeout"
    )]
    pub idle_timeout: Duration,
}

impl BuilderConfig {
    fn default_idle_timeout() -> Duration {
        Duration::from_secs(60)
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct VmConfig {
    /// Hostname of the VM as configured in hydra-sentinel-server
    pub host_name: String,

    /// Host TCP address forwarded by vzvm to the guest's vsock keepalive listener
    pub wake_addr: SocketAddr,

    /// Optional local TCP listen address forwarded to `forward_target_addr` so the VM needs no VPN
    pub forward_listen_addr: Option<SocketAddr>,

    /// Upstream TCP host:port to forward VM gRPC connections to (e.g. "sagittarius:50051")
    pub forward_target_addr: Option<String>,

    /// CIDR allowlist for `forward_listen_addr` (defaults to loopback + Apple vmnet NAT)
    #[serde(default = "VmConfig::default_allowed_ips")]
    pub allowed_ips: Vec<IpNet>,

    #[serde(with = "humantime_serde", default = "VmConfig::default_boot_timeout")]
    pub boot_timeout: Duration,

    #[serde(with = "humantime_serde", default = "VmConfig::default_idle_grace")]
    pub idle_grace: Duration,

    #[serde(
        with = "humantime_serde",
        default = "VmConfig::default_wake_ping_interval"
    )]
    pub wake_ping_interval: Duration,
}

impl VmConfig {
    fn default_allowed_ips() -> Vec<IpNet> {
        vec![
            "127.0.0.0/8".parse().expect("valid CIDR"),
            "::1/128".parse().expect("valid CIDR"),
            "192.168.64.0/18".parse().expect("valid CIDR"),
        ]
    }

    fn default_boot_timeout() -> Duration {
        Duration::from_secs(90)
    }

    fn default_idle_grace() -> Duration {
        Duration::ZERO
    }

    fn default_wake_ping_interval() -> Duration {
        Duration::from_secs(15)
    }
}
