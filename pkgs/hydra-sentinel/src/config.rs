use crate::proto::JoinMessage;
use anyhow::{Context, bail};
use ipnet::IpNet;
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;
use uuid::Uuid;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// Upstream `hydra-queue-runner` gRPC endpoint (e.g. "http://sagittarius:50051")
    pub queue_runner_addr: String,

    /// Downstream gRPC listen address for local and VM `hydra-builder` instances
    #[serde(default = "Config::default_listen_addr")]
    pub listen_addr: SocketAddr,

    /// CIDR allowlist for downstream gRPC connections
    #[serde(default = "Config::default_allowed_ips")]
    pub allowed_ips: Vec<IpNet>,

    /// Default maximum time to wait for a waking VM builder to connect
    #[serde(with = "humantime_serde", default = "Config::default_boot_timeout")]
    pub boot_timeout: Duration,

    /// Optional bearer token file sent to upstream `hydra-queue-runner`
    pub upstream_authorization_file: Option<PathBuf>,

    /// Optional bearer token file required from downstream builders
    pub downstream_authorization_file: Option<PathBuf>,

    /// Optional local `hydra-builder` process supervised while enabled
    pub builder: Option<BuilderConfig>,

    /// Optional hosted lazy VMs managed via standby gRPC slots + vsock keepalive
    #[serde(default)]
    pub vms: Vec<VmConfig>,
}

impl Config {
    fn default_listen_addr() -> SocketAddr {
        "127.0.0.1:50052".parse().expect("valid SocketAddr")
    }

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WakeTarget {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl fmt::Display for WakeTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(addr) => write!(f, "{addr}"),
            Self::Unix(path) => write!(f, "unix://{}", path.display()),
        }
    }
}

impl<'de> Deserialize<'de> for WakeTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        if let Some(path) = raw.strip_prefix("unix://") {
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        raw.parse::<SocketAddr>()
            .map(Self::Tcp)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct VmConfig {
    /// Hostname reported to `hydra-queue-runner` (must match the guest builder's hostname)
    pub host_name: String,

    /// Nix system types supported by this VM (e.g. ["aarch64-linux"])
    pub systems: BTreeSet<String>,

    /// Host TCP address forwarded by vzvm to the guest's vsock keepalive listener
    pub wake_addr: WakeTarget,

    /// Optional per-VM boot timeout override
    #[serde(with = "humantime_serde", default)]
    pub boot_timeout: Option<Duration>,

    /// Optional grace period before releasing the wake socket after active builds drain
    #[serde(with = "humantime_serde", default = "VmConfig::default_idle_grace")]
    pub idle_grace: Duration,

    /// Interval between 1-byte echo probes on the keepalive socket
    #[serde(
        with = "humantime_serde",
        default = "VmConfig::default_wake_ping_interval"
    )]
    pub wake_ping_interval: Duration,

    /// Additional `runner.v1.JoinMessage` fields (camelCase, validated against Hydra's `.proto`)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl VmConfig {
    fn default_idle_grace() -> Duration {
        Duration::ZERO
    }

    fn default_wake_ping_interval() -> Duration {
        Duration::from_secs(15)
    }

    pub fn effective_boot_timeout(&self, default: Duration) -> Duration {
        self.boot_timeout.unwrap_or(default)
    }

    pub fn to_join_message(&self, machine_id: Uuid) -> anyhow::Result<JoinMessage> {
        if self.systems.is_empty() {
            bail!("VM '{}' must configure at least one system", self.host_name);
        }

        let mut join: JoinMessage =
            serde_json::from_value(serde_json::Value::Object(self.extra.clone())).with_context(
                || {
                    format!(
                        "invalid JoinMessage field override for VM '{}'",
                        self.host_name
                    )
                },
            )?;
        join.machine_id = machine_id.to_string();
        join.hostname = self.host_name.clone();
        join.systems = self.systems.iter().cloned().collect();
        // A machine with max_jobs == 0 can never receive a build from hydra-queue-runner
        if join.max_jobs == 0 {
            join.max_jobs = 1;
        }
        Ok(join)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_join_message_applies_extra_proto_fields() {
        let vm: VmConfig = serde_json::from_value(serde_json::json!({
            "hostName": "enceladus-linux-vm",
            "systems": ["aarch64-linux"],
            "wakeAddr": "127.0.0.1:31023",
            "maxJobs": 8,
            "cpuCount": 8,
            "speedFactor": 2.5,
            "supportedFeatures": ["kvm", "big-parallel"]
        }))
        .unwrap();

        let id = Uuid::new_v4();
        let join = vm.to_join_message(id).unwrap();
        assert_eq!(join.machine_id, id.to_string());
        assert_eq!(join.hostname, "enceladus-linux-vm");
        assert_eq!(join.systems, vec!["aarch64-linux"]);
        assert_eq!(join.max_jobs, 8);
        assert_eq!(join.cpu_count, 8);
        assert_eq!(join.speed_factor, 2.5);
        assert_eq!(join.supported_features, vec!["kvm", "big-parallel"]);
        // Unspecified fields use prost's proto3 JoinMessage::default()
        assert!(!join.use_substitutes);
    }

    #[test]
    fn vm_join_message_bumps_zero_max_jobs_to_one() {
        let vm: VmConfig = serde_json::from_value(serde_json::json!({
            "hostName": "enceladus-linux-vm",
            "systems": ["aarch64-linux"],
            "wakeAddr": "127.0.0.1:31023"
        }))
        .unwrap();

        let join = vm.to_join_message(Uuid::new_v4()).unwrap();
        assert_eq!(join.max_jobs, 1);
    }

    #[test]
    fn vm_join_message_rejects_unknown_extra_fields() {
        let vm: VmConfig = serde_json::from_value(serde_json::json!({
            "hostName": "enceladus-linux-vm",
            "systems": ["aarch64-linux"],
            "wakeAddr": "127.0.0.1:31023",
            "notARealProtoField": 42
        }))
        .unwrap();

        assert!(vm.to_join_message(Uuid::new_v4()).is_err());
    }
}
