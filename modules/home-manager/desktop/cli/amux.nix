{ pkgs, lib, ... }:
{
  programs.claude-code.merged-hooks = lib.genAttrs [
    "Notification"
    "PermissionRequest"
    "PostToolUse"
    "PostToolUseFailure"
    "SessionStart"
    "Stop"
    "UserPromptSubmit"
  ] (_: [ { command = "amux hook"; } ]);

  home.packages = [
    pkgs.local.amux
  ];
}
