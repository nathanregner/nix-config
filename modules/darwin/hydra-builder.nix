{
  self,
  inputs,
  config,
  lib,
  pkgs,
  ...
}:
let
  builderCfg = config.services.hydra-queue-builder-dev;
  tomlFormat = pkgs.formats.toml { };
  builderConfigFile = tomlFormat.generate "builder.toml" (
    lib.filterAttrsRecursive (_: v: v != null) builderCfg.settings
  );
  proxyPort = 50052;
in
{
  imports = [
    ../../pkgs/hydra-sentinel/nix/modules/darwin.nix
    inputs.hydra.darwinModules.builder
  ];

  options.local.services.hydra-builder = {
    enable = lib.mkEnableOption "Register this machine as a Hydra builder";
  };

  config = lib.mkMerge [
    {
      services.hydra-queue-builder-dev.queueRunnerAddr = lib.mkDefault "http://127.0.0.1:${toString proxyPort}";
    }
    (lib.mkIf config.local.services.hydra-builder.enable {
      services.hydra-sentinel = {
        enable = true;
        settings = {
          queueRunnerAddr = "http://sagittarius:${toString self.globals.services.hydra.grpcPort}";
          listenAddr = lib.mkDefault "127.0.0.1:${toString proxyPort}";
          builder = {
            command = "${builderCfg.package}/bin/hydra-builder";
            args = [
              "--gateway-endpoint"
              builderCfg.queueRunnerAddr
              "--config-path"
              "${builderConfigFile}"
            ];
            env = {
              HYDRA_PROGRAM_NIX = "${config.nix.package}/bin/nix";
              NIX_REMOTE = "daemon";
              RUST_BACKTRACE = "1";
              inherit (config.environment.variables) NIX_SSL_CERT_FILE;
            };
          };
        };
      };
    })
  ];
}
