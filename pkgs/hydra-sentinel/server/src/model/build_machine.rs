use super::{MacAddress, System};
use crate::proto::JoinMessage;
use anyhow::Context;
use serde::Deserialize;
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BuildMachineSpec {
    pub host_name: String,

    /// [Nix system types](https://nixos.org/manual/nix/stable/contributing/hacking#system-type)
    pub systems: BTreeSet<System>,

    /// Additional `runner.v1.JoinMessage` fields (camelCase, validated against Hydra's `.proto`)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl BuildMachineSpec {
    pub fn to_join_message(&self, machine_id: Uuid) -> anyhow::Result<JoinMessage> {
        let mut join: JoinMessage =
            serde_json::from_value(serde_json::Value::Object(self.extra.clone())).with_context(
                || {
                    format!(
                        "invalid JoinMessage field override for build machine '{}'",
                        self.host_name
                    )
                },
            )?;
        join.machine_id = machine_id.to_string();
        join.hostname = self.host_name.clone();
        join.systems = self.systems.iter().map(ToString::to_string).collect();
        // A machine with max_jobs == 0 can never receive a build from hydra-queue-runner
        if join.max_jobs == 0 {
            join.max_jobs = 1;
        }
        Ok(join)
    }
}

/// A machine managed by Hydra Sentinel. Hydra learns about it through the server's
/// transparent gRPC proxy, which wakes the host (and any VMs) on demand when builds arrive.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BuildMachine {
    #[serde(flatten)]
    pub spec: BuildMachineSpec,

    /// VMs hosted by this machine, which is woken when builds target their systems
    #[serde(default)]
    pub vms: Vec<BuildMachineSpec>,

    /// Optional MAC address to trigger wake-on-lan
    pub mac_address: Option<MacAddress>,
}

impl BuildMachine {
    pub fn host_name(&self) -> &str {
        self.spec.host_name.as_str()
    }

    pub fn mac_address(&self) -> Option<MacAddress> {
        self.mac_address
    }

    pub fn all_specs(&self) -> impl Iterator<Item = &BuildMachineSpec> {
        std::iter::once(&self.spec).chain(self.vms.iter())
    }

    pub fn all_host_names(&self) -> impl Iterator<Item = &str> {
        self.all_specs().map(|s| s.host_name.as_str())
    }

    pub fn systems(&self) -> HashSet<System> {
        self.all_specs()
            .flat_map(|s| s.systems.iter().copied())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_message_applies_extra_proto_fields() {
        let machine: BuildMachine = serde_json::from_value(serde_json::json!({
            "hostName": "enceladus",
            "systems": ["aarch64-darwin"],
            "macAddress": "60:3e:5f:4e:4e:bc",
            "maxJobs": 12,
            "speedFactor": 2.5,
            "supportedFeatures": ["apple-virt", "big-parallel"],
            "vms": [
                {
                    "hostName": "enceladus-linux-vm",
                    "systems": ["aarch64-linux"],
                    "maxJobs": 8,
                    "cpuCount": 8
                }
            ]
        }))
        .unwrap();

        let id = Uuid::new_v4();
        let join = machine.spec.to_join_message(id).unwrap();
        assert_eq!(join.machine_id, id.to_string());
        assert_eq!(join.hostname, "enceladus");
        assert_eq!(join.systems, vec!["aarch64-darwin"]);
        assert_eq!(join.max_jobs, 12);
        assert_eq!(join.speed_factor, 2.5);
        assert_eq!(join.supported_features, vec!["apple-virt", "big-parallel"]);
        // Unspecified fields use prost's proto3 JoinMessage::default()
        assert_eq!(join.cpu_count, 0);
        assert!(!join.use_substitutes);

        let vm_join = machine.vms[0].to_join_message(id).unwrap();
        assert_eq!(vm_join.hostname, "enceladus-linux-vm");
        assert_eq!(vm_join.max_jobs, 8);
        assert_eq!(vm_join.cpu_count, 8);
    }

    #[test]
    fn join_message_rejects_unknown_extra_fields() {
        let spec: BuildMachineSpec = serde_json::from_value(serde_json::json!({
            "hostName": "enceladus",
            "systems": ["aarch64-darwin"],
            "notARealProtoField": 42
        }))
        .unwrap();

        assert!(spec.to_join_message(Uuid::new_v4()).is_err());
    }
}
