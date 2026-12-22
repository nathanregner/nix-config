{ lib, vmBuilder, ... }:
{
  nixpkgs.hostPlatform = "aarch64-linux";
  virtualisation = {
    cores = vmBuilder.cores; # TODO: Figure out why this can't be > 8
    diskSize = lib.mkForce (64 * 1024);
    memorySize = lib.mkForce vmBuilder.memorySizeMiB;
  };
}
