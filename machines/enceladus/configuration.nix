{
  self,
  pkgs,
  ...
}:
{
  imports = [
    ../../modules/darwin
    ./linux-builder.nix
  ];

  nixpkgs.hostPlatform = "aarch64-darwin";

  networking = {
    hostName = "enceladus";
    knownNetworkServices = [ "AX88179A" ];
  };

  users.users.nregner = {
    openssh.authorizedKeys.keys = builtins.attrValues self.globals.ssh.userKeys.nregner;
  };

  security.pam.services.sudo_local = {
    touchIdAuth = true;
    reattach = true;
  };

  system.primaryUser = "nregner";

  local.services.hydra-builder.enable = true;
  services.hydra-queue-builder-dev.settings.maxJobs = 12;

  services.tailscale = {
    enable = true;
    package = pkgs.unstable.tailscale;
  };

  environment.systemPackages = [
    pkgs.local.hydra-auto-upgrade
  ];

  nix.distributedBuilds = true;
  nix.buildMachines = [
    {
      hostName = "sagittarius";
      protocol = "ssh-ng";
      sshUser = "nregner";
      system = "x86_64-linux";
      supportedFeatures = [
        "nixos-test"
        "benchmark"
        "big-parallel"
        "kvm"
      ];
      maxJobs = 10;
      speedFactor = 1;
    }
  ];

  ids.gids.nixbld = 350;
  users.knownGroups = [ "nixbld" ];

  # Used for backwards compatibility, please read the changelog before changing.
  # $ darwin-rebuild changelog
  system.stateVersion = 4;
}
