{ inputs, pkgs, ... }:
{
  imports = [
    inputs.catppuccin-nix.homeModules.catppuccin
  ];

  catppuccin = {
    enable = true;
    autoEnable = false;
    flavor = "mocha";
    accent = "blue";
  };

  # fc-cache -rf to clear
  fonts.fontconfig.enable = true;
  home.packages = [
    pkgs.local.sf-mono-nerd-font
    pkgs.unstable.nerd-fonts.jetbrains-mono
  ];
}
