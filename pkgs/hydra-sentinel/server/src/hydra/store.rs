use crate::{
    error::AppError,
    model::{BuildMachine, MacAddress},
};
use reqwest::StatusCode;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    convert::Infallible,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    net::UdpSocket,
    sync::watch::{Receiver, Sender, channel},
};

pub struct Store {
    builders: HashMap<String, BuildMachine>,
    /// Maps every host and VM hostname -> owning physical host's hostname
    owner_by_machine: HashMap<String, String>,
    last_seen: Mutex<HashMap<String, Instant>>,
    /// Hosts explicitly disabled by their client tray toggle
    disabled_hosts: Mutex<HashSet<String>>,
    /// Individual machine/VM hostnames currently having pending or active builds
    wanted_machines: Mutex<HashSet<String>>,
    stale_after: Duration,
    changed: Sender<()>,
}

impl Store {
    pub fn new(stale_after: Duration, builders: impl IntoIterator<Item = BuildMachine>) -> Self {
        let (changed, _) = channel(());
        let mut map = HashMap::new();
        let mut owners = HashMap::new();
        for b in builders {
            let host = b.host_name().to_string();
            for name in b.all_host_names() {
                owners.insert(name.to_string(), host.clone());
            }
            map.insert(host, b);
        }
        Store {
            builders: map,
            owner_by_machine: owners,
            last_seen: Mutex::new(HashMap::new()),
            disabled_hosts: Mutex::new(HashSet::new()),
            wanted_machines: Mutex::new(HashSet::new()),
            stale_after,
            changed,
        }
    }

    pub fn subscribe(&self) -> Receiver<()> {
        self.changed.subscribe()
    }

    pub fn connect(
        self: &Arc<Self>,
        host_name: &str,
        now: Instant,
    ) -> Result<BuilderHandle, AppError> {
        let Some(builder) = self.builders.get(host_name).cloned() else {
            return Err(AppError::from((
                StatusCode::BAD_REQUEST,
                format!("Unknown builder: {host_name}"),
            )));
        };

        let mut last_seen = self.last_seen.lock().unwrap();
        if let Some(at) = last_seen.get(host_name) {
            if at.elapsed() <= self.stale_after {
                return Err(AppError::from((
                    StatusCode::BAD_REQUEST,
                    format!("{host_name} already connected"),
                )));
            }
        }
        last_seen.insert(host_name.to_string(), now);
        drop(last_seen);

        let _ = self.changed.send(());

        Ok(BuilderHandle {
            store: self.clone(),
            builder,
        })
    }

    fn disconnect(&self, host_name: &str) {
        let mut last_seen = self.last_seen.lock().unwrap();
        let changed = last_seen.remove(host_name).is_some();
        drop(last_seen);

        if changed {
            tracing::debug!(%host_name, "client disconnected");
            let _ = self.changed.send(());
        }
    }

    pub fn is_host_connected(&self, host_name: &str) -> bool {
        let mut last_seen = self.last_seen.lock().unwrap();
        if let Some(at) = last_seen.get(host_name) {
            let elapsed = at.elapsed();
            if elapsed > self.stale_after {
                tracing::info!("removing stale builder: {host_name}, not seen for {elapsed:?}");
                last_seen.remove(host_name);
                false
            } else {
                true
            }
        } else {
            false
        }
    }

    pub fn set_host_enabled(&self, host_name: &str, enabled: bool) {
        let mut disabled = self.disabled_hosts.lock().unwrap();
        let changed = if enabled {
            disabled.remove(host_name)
        } else {
            disabled.insert(host_name.to_string())
        };
        drop(disabled);

        if changed {
            tracing::info!(%host_name, enabled, "Updated host enabled state");
            let _ = self.changed.send(());
        }
    }

    pub fn is_host_enabled(&self, host_name: &str) -> bool {
        !self.disabled_hosts.lock().unwrap().contains(host_name)
    }

    /// Marks a specific machine or VM hostname as wanted (having pending/active builds) or idle.
    pub fn set_machine_wanted(&self, machine_host_name: &str, wanted: bool) {
        let mut set = self.wanted_machines.lock().unwrap();
        let changed = if wanted {
            set.insert(machine_host_name.to_string())
        } else {
            set.remove(machine_host_name)
        };
        drop(set);

        if changed {
            tracing::info!(machine = %machine_host_name, wanted, "Updated machine wanted state");
            let _ = self.changed.send(());
        }
    }

    /// Returns whether `machine_host_name` (either a host or one of its VMs) should currently be
    /// advertised to `hydra-queue-runner` by the gRPC proxy.
    ///
    /// - Disabled hosts (and their VMs) are never advertised.
    /// - Wakeable hosts (`mac_address` set) and their VMs stay advertised even while asleep.
    /// - Non-wakeable hosts (and their VMs) are only advertised while their WS client is connected.
    pub fn is_machine_advertised(&self, machine_host_name: &str) -> bool {
        let Some(owner_name) = self.owner_by_machine.get(machine_host_name) else {
            return false;
        };
        if !self.is_host_enabled(owner_name) {
            return false;
        }
        let Some(owner) = self.builders.get(owner_name) else {
            return false;
        };
        owner.mac_address().is_some() || self.is_host_connected(owner_name)
    }

    /// Returns the set of host/VM names belonging to `host_name` that are currently wanted.
    pub fn wanted_for_host(&self, host_name: &str) -> BTreeSet<String> {
        if !self.is_host_enabled(host_name) {
            return BTreeSet::new();
        }
        let Some(builder) = self.builders.get(host_name) else {
            return BTreeSet::new();
        };
        let wanted = self.wanted_machines.lock().unwrap();
        builder
            .all_host_names()
            .filter(|name| wanted.contains(*name))
            .map(ToString::to_string)
            .collect()
    }

    pub fn machines_to_wake(&self) -> Vec<MacAddress> {
        self.builders
            .values()
            .filter_map(|builder| {
                let mac_address = builder.mac_address()?;
                let host = builder.host_name();
                if self.is_host_enabled(host)
                    && !self.is_host_connected(host)
                    && !self.wanted_for_host(host).is_empty()
                {
                    Some(mac_address)
                } else {
                    None
                }
            })
            .collect()
    }
}

pub struct BuilderHandle {
    store: Arc<Store>,
    builder: BuildMachine,
}

impl BuilderHandle {
    pub fn wanted(&self) -> BTreeSet<String> {
        self.store.wanted_for_host(self.builder.host_name())
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.store
            .set_host_enabled(self.builder.host_name(), enabled);
    }

    pub fn heartbeat(&self, now: Instant) -> Result<(), AppError> {
        let mut last_seen = self.store.last_seen.lock().unwrap();
        let Some(at) = last_seen.get_mut(self.builder.host_name()) else {
            return Err(AppError::from((
                StatusCode::BAD_REQUEST,
                format!("{} connection stale", self.builder.host_name()),
            )));
        };
        *at = now;
        Ok(())
    }
}

impl Drop for BuilderHandle {
    fn drop(&mut self) {
        self.store.disconnect(self.builder.host_name())
    }
}

#[tracing::instrument(skip_all)]
pub async fn wake_builders(store: Arc<Store>) -> anyhow::Result<Infallible> {
    let mut sub = store.subscribe();
    loop {
        let mac_addresses = store.machines_to_wake();
        if !mac_addresses.is_empty() {
            if let Err(err) = wake_all(&mac_addresses).await {
                tracing::error!(?err, "Failed to send Wake-on-LAN packet");
            }
        }

        let retry_interval = if mac_addresses.is_empty() {
            Duration::from_secs(30)
        } else {
            Duration::from_secs(5)
        };

        tokio::select! {
            r = sub.changed() => r?,
            _ = tokio::time::sleep(retry_interval) => {},
        }
    }
}

async fn wake_all(mac_addresses: &[MacAddress]) -> anyhow::Result<()> {
    let from_addr = (Ipv4Addr::new(0, 0, 0, 0), 0);
    let socket = UdpSocket::bind(from_addr).await?;
    socket.set_broadcast(true)?;

    for mac_address in mac_addresses {
        wake(&socket, *mac_address).await;
    }

    Ok(())
}

#[tracing::instrument(skip_all, fields(%mac_address))]
pub async fn wake(socket: &UdpSocket, mac_address: MacAddress) {
    let to_addr = (Ipv4Addr::new(255, 255, 255, 255), 9);
    let packet = wake_on_lan::MagicPacket::new(mac_address.as_ref());
    match socket.send_to(packet.magic_bytes(), to_addr).await {
        Ok(_) => tracing::info!("Sent WOL packet"),
        Err(err) => tracing::error!(?err, "Failed to send WOL packet"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BuildMachineSpec, System};

    fn spec(host_name: &str, systems: &[System]) -> BuildMachineSpec {
        serde_json::from_value(serde_json::json!({
            "hostName": host_name,
            "systems": systems,
        }))
        .unwrap()
    }

    #[test]
    fn wakes_host_for_vm_and_respects_disabled() {
        let mac_address: MacAddress = serde_json::from_str("\"00:11:22:33:44:55\"").unwrap();
        let store = Store::new(
            Duration::from_secs(60),
            vec![BuildMachine {
                spec: spec("host", &[System::Aarch64Darwin]),
                vms: vec![spec("host-vm", &[System::Aarch64Linux])],
                mac_address: Some(mac_address),
            }],
        );

        assert!(store.is_machine_advertised("host"));
        assert!(store.is_machine_advertised("host-vm"));
        assert_eq!(store.machines_to_wake(), vec![]);

        store.set_machine_wanted("host-vm", true);
        assert_eq!(store.machines_to_wake(), vec![mac_address]);
        assert_eq!(
            store.wanted_for_host("host"),
            BTreeSet::from(["host-vm".to_string()])
        );

        // Disabling stops advertising and WoL
        store.set_host_enabled("host", false);
        assert!(!store.is_machine_advertised("host"));
        assert!(!store.is_machine_advertised("host-vm"));
        assert_eq!(store.machines_to_wake(), vec![]);
        assert!(store.wanted_for_host("host").is_empty());
    }

    #[test]
    fn non_wakeable_host_only_advertised_while_connected_and_enabled() {
        let store = Arc::new(Store::new(
            Duration::from_secs(60),
            vec![BuildMachine {
                spec: spec("desktop", &[System::X86_64Linux]),
                vms: vec![],
                mac_address: None,
            }],
        ));

        assert!(!store.is_machine_advertised("desktop"));

        let handle = store.connect("desktop", Instant::now()).unwrap();
        assert!(store.is_machine_advertised("desktop"));

        handle.set_enabled(false);
        assert!(!store.is_machine_advertised("desktop"));

        handle.set_enabled(true);
        assert!(store.is_machine_advertised("desktop"));

        drop(handle);
        assert!(!store.is_machine_advertised("desktop"));
    }
}
