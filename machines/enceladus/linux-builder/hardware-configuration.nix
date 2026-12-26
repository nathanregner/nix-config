{ lib, vmBuilder, ... }:
{
  nixpkgs.hostPlatform = "aarch64-linux";
  virtualisation = {
    inherit (vmBuilder) cores; # TODO: Figure out why this can't be > 8
    diskSize = lib.mkForce (64 * 1024);
    memorySize = lib.mkForce vmBuilder.memorySizeMiB;
  };
}
