{ inputs, pkgs, ... }:
{
  imports = [
    inputs.catppuccin-nix.homeModules.catppuccin
  ];

  catppuccin = {
    # per-port modules are gated on the global toggle; ports are opted into individually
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
