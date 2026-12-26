use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum ConnectionState {
    Connected { keep_awake: bool },
    Disconnected,
}

#[derive(Default)]
struct StateInner {
    connected: HashSet<String>,
    wanted_vms: BTreeSet<String>,
    passthrough_builds: HashMap<String, HashSet<String>>,
}

pub struct ProxyState {
    inner: Mutex<StateInner>,
    connection_state_tx: watch::Sender<ConnectionState>,
    wanted_vms_tx: watch::Sender<BTreeSet<String>>,
}

impl ProxyState {
    pub fn new(
        connection_state_tx: watch::Sender<ConnectionState>,
        wanted_vms_tx: watch::Sender<BTreeSet<String>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(StateInner::default()),
            connection_state_tx,
            wanted_vms_tx,
        })
    }

    fn update(&self, f: impl FnOnce(&mut StateInner)) {
        let mut inner = self.inner.lock();
        f(&mut inner);

        let keep_awake = !inner.wanted_vms.is_empty()
            || inner.passthrough_builds.values().any(|s| !s.is_empty());
        let conn_state = if inner.connected.is_empty() {
            ConnectionState::Disconnected
        } else {
            ConnectionState::Connected { keep_awake }
        };

        send_if_changed(&self.wanted_vms_tx, inner.wanted_vms.clone());
        send_if_changed(&self.connection_state_tx, conn_state);
    }

    pub(super) fn set_connected(&self, key: &str, connected: bool) {
        self.update(|s| {
            if connected {
                s.connected.insert(key.to_owned());
            } else {
                s.connected.remove(key);
            }
        });
    }

    pub(super) fn set_vm_wanted(&self, host: &str, wanted: bool) {
        self.update(|s| {
            if wanted {
                s.wanted_vms.insert(host.to_owned());
            } else {
                s.wanted_vms.remove(host);
            }
        });
    }

    pub(super) fn add_passthrough_build(&self, machine_id: &str, build_id: String) {
        self.update(|s| {
            s.passthrough_builds
                .entry(machine_id.to_owned())
                .or_default()
                .insert(build_id);
        });
    }

    pub(super) fn remove_passthrough_build(&self, machine_id: &str, build_id: &str) {
        self.update(|s| {
            if let Some(builds) = s.passthrough_builds.get_mut(machine_id) {
                builds.remove(build_id);
                if builds.is_empty() {
                    s.passthrough_builds.remove(machine_id);
                }
            }
        });
    }

    pub(super) fn remove_passthrough(&self, machine_id: &str) {
        self.update(|s| {
            s.connected.remove(machine_id);
            s.passthrough_builds.remove(machine_id);
        });
    }
}

fn send_if_changed<T: PartialEq>(tx: &watch::Sender<T>, value: T) {
    tx.send_if_modified(|cur| {
        if *cur == value {
            false
        } else {
            *cur = value;
            true
        }
    });
}
