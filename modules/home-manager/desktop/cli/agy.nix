{
  pkgs,
  lib,
  ...
}:
{
  programs.antigravity-cli = {
    enable = true;
    package = pkgs.local.antigravity-cli;
    mutableSettings = true;

    mcpServers = {
      github = {
        command = lib.getExe pkgs.github-mcp-server;
        args = [ "stdio" ];
      };
    };
  };

  programs.git.ignores = [
    ".agents"
  ];
}
