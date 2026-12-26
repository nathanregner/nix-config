{
  flake.modules.nixos.hydra-sentinel =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      json = pkgs.formats.json { };
      cfg = config.services.hydra-sentinel;
      confFile = json.generate "config.json" (lib.filterAttrsRecursive (_: v: v != null) cfg.settings);
    in
    {
      config = lib.mkIf cfg.enable {
        users = lib.mkIf cfg.headless {
          users.hydra-sentinel = {
            description = "Hydra Sentinel";
            group = "hydra-sentinel";
            isSystemUser = true;
          };
          groups.hydra-sentinel = { };
        };

        systemd.services.hydra-sentinel-headless = lib.mkIf cfg.headless {
          wantedBy = [ "multi-user.target" ];
          bindsTo = [ "network-online.target" ];
          after = [ "network-online.target" ];
          serviceConfig = {
            ExecStart = "${cfg.package}/bin/hydra-sentinel ${confFile}";
            Restart = "always";
            RestartSec = 1;
            RestartSteps = 10;
            RestartMaxDelaySec = 60;
          };
        };

        systemd.user.services.hydra-sentinel = lib.mkIf (!cfg.headless) {
          wantedBy = [ "graphical-session.target" ];
          partOf = [ "graphical-session.target" ];
          serviceConfig = {
            ExecStart = "${cfg.package}/bin/hydra-sentinel ${confFile}";
            Restart = "always";
            RestartSec = 1;
            RestartSteps = 10;
            RestartMaxDelaySec = 60;
          };
        };
      };
    };
}
