{
  flake.modules.darwin.hydra-sentinel =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      json = pkgs.formats.json { };
      cfg = config.services.hydra-sentinel;
    in
    {
      options.services.hydra-sentinel.logFile = lib.mkOption {
        type = lib.types.nullOr lib.types.path;
        # TODO: write somewhere sane
        # https://github.com/LnL7/nix-darwin/issues/460
        default = "/tmp/hydra-sentinel.log";
      };

      config = lib.mkIf cfg.enable (
        let
          user = config.users.users._hydra-sentinel;
          configFile = json.generate "config.json" (
            lib.filterAttrsRecursive (_: v: v != null) cfg.settings
          );
        in
        {
          users = lib.mkIf cfg.headless {
            users._hydra-sentinel = {
              description = "Hydra Sentinel service user";
              uid = 3002;
            };
            knownUsers = [ user.name ];
          };

          system.activationScripts.preActivation.text = ''
            touch '${cfg.logFile}'
            ${lib.optionalString (pkgs.stdenv.hostPlatform.isDarwin && cfg.headless) ''
              chown ${toString user.uid} '${cfg.logFile}'
            ''}
            chmod 0644 '${cfg.logFile}'
          '';

          launchd.daemons.hydra-sentinel = lib.mkIf cfg.headless {
            script = ''
              "${cfg.package}/bin/hydra-sentinel" ${toString configFile}
            '';
            serviceConfig = {
              UserName = user.name;
              KeepAlive = true;
              RunAtLoad = true;
              StandardOutPath = cfg.logFile;
              StandardErrorPath = cfg.logFile;
            };
          };

          launchd.user.agents.hydra-sentinel = lib.mkIf (!cfg.headless) {
            script = ''
              "${cfg.package}/bin/hydra-sentinel" ${toString configFile}
            '';
            serviceConfig = {
              KeepAlive = true;
              RunAtLoad = true;
              StandardOutPath = cfg.logFile;
              StandardErrorPath = cfg.logFile;
            };
          };
        }
      );
    };
}
