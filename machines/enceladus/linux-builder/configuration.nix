{
  self,
  lib,
  ...
}:
{
  imports = [
    ../../../modules/nixos/base/nix.nix
    ../../../modules/nixos/base/users.nix
    ../../../modules/nixos/server/services/tailscaled-autoconnect.nix
    ./hardware-configuration.nix
    ./tailscale.nix
  ];

  networking.hostName = "enceladus-linux-vm";

  services.hydra-queue-builder-dev = {
    enable = true;
    queueRunnerAddr = "http://sagittarius:${toString self.globals.services.hydra.grpcPort}";
    settings = {
      maxJobs = 8;
      supportedFeatures = [
        "benchmark"
        "big-parallel"
        "gccarch-armv8-a"
        "kvm"
        "nixos-test"
      ];
    };
  };

  # don't rebuild vm image on every commit
  system.nixos.tags = lib.mkForce [ ];
}
