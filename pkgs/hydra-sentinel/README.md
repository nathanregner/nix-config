# Hydra Sentinel

`hydra-sentinel` is a lightweight transparent gRPC proxy, builder supervisor,
keep-awake manager, and system tray toggle for [Hydra](https://github.com/NixOS/hydra)'s
gRPC `RunnerService` builders (`hydra-queue-runner` / `hydra-builder`).

## Features

- **Local builder supervision & keep-awake:** Spawns the local `hydra-builder`
  while enabled, proxies all gRPC RPCs transparently to `hydra-queue-runner`,
  and holds OS keep-awake whenever a build is active.
- **On-demand lazy VM wake (`linux-builder-vz` / `vzvm`):** Registers standby
  gRPC slots for hosted lazy VMs, buffers incoming `BuildMessage`s while
  reporting `StepStatus::Connecting`, wakes and holds the VM over a forwarded
  vsock echo-keepalive socket until all builds drain, replays buffered builds
  once the guest `hydra-builder` connects over `vmnet` NAT, and proxies all RPCs.
- **Tray toggle:** Clicking **Disable** immediately closes all upstream gRPC
  tunnels (unregistering the host and VMs from Hydra), stops the local
  `hydra-builder`, drops VM keepalive sockets, and releases OS keep-awake.
