{ pkgs, ... }:
{
  imports = [
    ./codesign.nix
    ./hammerspoon.nix
    ./scroll-reverser.nix
  ];

  # prefer these over system utilities for consistency with linux
  home.packages = with pkgs.unstable; [
    coreutils-full
    diffutils
    findutils
    util-linux
  ];
}
