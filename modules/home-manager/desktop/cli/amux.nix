{ pkgs, lib, ... }:
let
  jsonFormat = pkgs.formats.json { };

  mkAgentPluginFiles =
    agent: dir:
    let
      pluginJson = jsonFormat.generate "amux-${agent}-plugin.json" {
        "$schema" = "https://agent-plugins.org/schemas/1.1.0/plugin.schema.json";
        name = "amux";
        inherit (pkgs.local.amux) version;
        description = "Report agent lifecycle status to amux in tmux";
      };
      hooksJson = jsonFormat.generate "amux-${agent}-hooks.json" {
        "$schema" = "https://agent-plugins.org/schemas/1.1.0/hooks.schema.json";
        hooks = lib.genAttrs [
          "SessionStart"
          "UserPromptSubmit"
          "PreToolUse"
          "PostToolUse"
          "Stop"
        ] (_: [
          {
            command = "amux";
            args = [
              "hook"
              "--agent"
              agent
            ];
          }
        ]);
      };
    in
    {
      "${dir}/plugin.json".source = pluginJson;
      "${dir}/hooks.json".source = hooksJson;
    };
in
{
  programs.claude-code.merged-hooks = lib.genAttrs [
    "Notification"
    "PermissionRequest"
    "PostToolUse"
    "PostToolUseFailure"
    "PreToolUse"
    "SessionStart"
    "Stop"
    "UserPromptSubmit"
  ] (_: [ { command = "amux hook --agent claude"; } ]);

  home.file = mkAgentPluginFiles "agy" ".gemini/config/plugins/amux";

  home.packages = [
    pkgs.local.amux
  ];
}
