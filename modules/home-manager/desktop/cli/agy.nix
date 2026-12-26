{
  config,
  pkgs,
  lib,
  ...
}:
{
  programs.antigravity-cli = {
    enable = true;
    package = pkgs.unstable.antigravity-cli;
    mutableSettings = true;

    settings = {
      statusLine = {
        type = "command";
        command = "${config.home.homeDirectory}/.gemini/antigravity-cli/statusline";
      };
    };

    mcpServers = {
      github = {
        command = lib.getExe pkgs.github-mcp-server;
        args = [ "stdio" ];
      };
    };
  };

  home.file.".gemini/antigravity-cli/statusline".source =
    config.lib.file.mkFlakeSymlink ./agy-statusline.nu;

  programs.git.ignores = [
    ".agents"
  ];
}
