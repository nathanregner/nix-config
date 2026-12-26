{
  lib,
  pkgs,
  vmBuilder,
  ...
}:
{
  imports = [
    ../../../modules/nixos/base/nix.nix
    ../../../modules/nixos/base/users.nix
    ./hardware-configuration.nix
  ];

  networking.hostName = vmBuilder.hostName;

  # Dedicated vsock port used by hydra-sentinel-proxy on the host to wake the VM
  # and keep vzvm's idleTimeout from firing while builds are active.
  virtualisation.vz.forwardPorts = [
    {
      host.address = "127.0.0.1";
      host.port = vmBuilder.wakePort;
      guest.port = vmBuilder.wakePort;
    }
  ];

  systemd.sockets.hydra-vm-keepalive = {
    description = "Keepalive vsock listener for vzvm on-demand wake";
    wantedBy = [ "sockets.target" ];
    socketConfig = {
      ListenStream = "vsock::${toString vmBuilder.wakePort}";
      Accept = true;
      TriggerLimitIntervalSec = 0;
    };
  };

  systemd.services."hydra-vm-keepalive@" = {
    description = "Echo-based keepalive connection for hydra-sentinel-proxy";
    serviceConfig = {
      StandardInput = "socket";
      StandardOutput = "socket";
      ExecStart = "${pkgs.coreutils}/bin/cat";
    };
  };

  # Forward local gRPC endpoint to the host's hydra-sentinel-proxy over the vzvm NAT gateway.
  systemd.services.hydra-proxy-forward = {
    description = "Forward localhost:${toString vmBuilder.proxyPort} to vzvm host proxy over NAT gateway";
    after = [ "network-online.target" ];
    wants = [ "network-online.target" ];
    wantedBy = [ "multi-user.target" ];
    before = [ "hydra-queue-builder-dev.service" ];
    script = ''
      gw=$(${pkgs.iproute2}/bin/ip -4 route show default | ${pkgs.gawk}/bin/awk '{print $3; exit}')
      exec ${pkgs.socat}/bin/socat \
        "TCP-LISTEN:${toString vmBuilder.proxyPort},bind=127.0.0.1,reuseaddr,fork" \
        "TCP:$gw:${toString vmBuilder.proxyPort}"
    '';
    serviceConfig = {
      Restart = "always";
      RestartSec = "2s";
    };
  };

  services.hydra-queue-builder-dev = {
    enable = true;
    queueRunnerAddr = "http://127.0.0.1:${toString vmBuilder.proxyPort}";
    settings = {
      inherit (vmBuilder) maxJobs;
      inherit (vmBuilder) supportedFeatures;
    };
  };

  systemd.services.hydra-queue-builder-dev = {
    after = [ "hydra-proxy-forward.service" ];
    wants = [ "hydra-proxy-forward.service" ];
  };

  # don't rebuild vm image on every commit
  system.nixos.tags = lib.mkForce [ ];
}
