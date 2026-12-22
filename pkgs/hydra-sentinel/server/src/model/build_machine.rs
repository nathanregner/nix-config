use super::{MacAddress, System};
use serde::Deserialize;
use std::collections::{BTreeSet, HashSet};

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BuildMachineSpec {
    pub host_name: String,

    /// [Nix system types](https://nixos.org/manual/nix/stable/contributing/hacking#system-type)
    pub systems: BTreeSet<System>,

    #[serde(default)]
    pub supported_features: Vec<String>,

    #[serde(default)]
    pub mandatory_features: Vec<String>,

    #[serde(default = "BuildMachineSpec::default_max_jobs")]
    pub max_jobs: u32,

    #[serde(default = "BuildMachineSpec::default_cpu_count")]
    pub cpu_count: u32,

    #[serde(default = "BuildMachineSpec::default_bogomips")]
    pub bogomips: f32,

    #[serde(default = "BuildMachineSpec::default_total_mem")]
    pub total_mem: u64,

    #[serde(default = "BuildMachineSpec::default_speed_factor")]
    pub speed_factor: f32,

    #[serde(default = "BuildMachineSpec::default_ping_interval")]
    pub ping_interval: u64,

    #[serde(default = "BuildMachineSpec::default_store_dir")]
    pub store_dir: String,

    #[serde(default = "BuildMachineSpec::default_avail_threshold")]
    pub build_dir_avail_threshold: f32,

    #[serde(default = "BuildMachineSpec::default_avail_threshold")]
    pub store_avail_threshold: f32,

    #[serde(default = "BuildMachineSpec::default_load1_threshold")]
    pub load1_threshold: f32,

    #[serde(default = "BuildMachineSpec::default_cpu_psi_threshold")]
    pub cpu_psi_threshold: f32,

    #[serde(default = "BuildMachineSpec::default_mem_psi_threshold")]
    pub mem_psi_threshold: f32,

    #[serde(default)]
    pub io_psi_threshold: Option<f32>,

    #[serde(default = "BuildMachineSpec::default_use_substitutes")]
    pub use_substitutes: bool,

    #[serde(default)]
    pub substituters: Vec<String>,

    #[serde(default = "BuildMachineSpec::default_cgroups")]
    pub cgroups: bool,

    #[serde(default = "BuildMachineSpec::default_nix_version")]
    pub nix_version: String,
}

impl BuildMachineSpec {
    fn default_max_jobs() -> u32 {
        4
    }

    fn default_cpu_count() -> u32 {
        4
    }

    fn default_bogomips() -> f32 {
        1000.0
    }

    fn default_total_mem() -> u64 {
        8 * 1024 * 1024 * 1024
    }

    fn default_speed_factor() -> f32 {
        1.0
    }

    fn default_ping_interval() -> u64 {
        10
    }

    fn default_store_dir() -> String {
        "/nix/store".to_string()
    }

    fn default_avail_threshold() -> f32 {
        10.0
    }

    fn default_load1_threshold() -> f32 {
        8.0
    }

    fn default_cpu_psi_threshold() -> f32 {
        75.0
    }

    fn default_mem_psi_threshold() -> f32 {
        80.0
    }

    fn default_use_substitutes() -> bool {
        true
    }

    fn default_cgroups() -> bool {
        true
    }

    fn default_nix_version() -> String {
        "nix (hydra-sentinel)".to_string()
    }

    pub fn system_strings(&self) -> Vec<String> {
        self.systems.iter().map(ToString::to_string).collect()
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
