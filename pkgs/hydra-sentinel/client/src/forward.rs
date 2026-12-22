use ipnet::IpNet;
use std::net::SocketAddr;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};

/// Lightweight raw TCP forwarder allowing a local VM (over vmnet NAT) to reach
/// `hydra-sentinel-server`'s gRPC port without needing Tailscale inside the VM.
pub async fn run(
    vm_name: String,
    listen_addr: SocketAddr,
    target_addr: String,
    allowed_ips: Vec<IpNet>,
) -> anyhow::Result<()> {
    let listener = TcpListener::bind(listen_addr).await?;
    tracing::info!(
        vm = %vm_name,
        %listen_addr,
        %target_addr,
        "VM TCP forwarder listening"
    );

    loop {
        let (mut inbound, peer) = match listener.accept().await {
            Ok(conn) => conn,
            Err(err) => {
                tracing::warn!(?err, vm = %vm_name, "TCP forwarder accept failed");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };

        if !allowed_ips.is_empty() && !allowed_ips.iter().any(|cidr| cidr.contains(&peer.ip())) {
            tracing::warn!(vm = %vm_name, %peer, "Rejected VM TCP forwarder connection from disallowed IP");
            continue;
        }

        let target = target_addr.clone();
        let vm = vm_name.clone();
        tokio::spawn(async move {
            let _ = inbound.set_nodelay(true);
            let mut outbound = match TcpStream::connect(&target).await {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(?err, vm = %vm, %peer, %target, "Failed to connect to forward target");
                    return;
                }
            };
            let _ = outbound.set_nodelay(true);

            if let Err(err) = copy_bidirectional(&mut inbound, &mut outbound).await {
                tracing::debug!(?err, vm = %vm, %peer, "VM TCP forwarded connection closed");
            }
        });
    }
}
