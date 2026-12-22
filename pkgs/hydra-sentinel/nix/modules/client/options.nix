{
  config,
  pkgs,
  lib,
  cfg,
}:
let
  inherit (lib) types mkOption;
  json = pkgs.formats.json { };
in
{
  enable = lib.mkEnableOption "Hydra Sentinel client daemon";

  headless = lib.mkOption {
    type = types.bool;
    default = false;
  };

  package = lib.mkOption {
    type = types.package;
    default = pkgs.local.hydra-sentinel.${if cfg.headless then "client-headless" else "client"};
  };

  settings = lib.mkOption {
    type = types.submodule {
      freeformType = json.type;
      options = {
        serverAddr = mkOption {
          type = types.str;
          example = "example.com:3002";
          description = lib.mdDoc "The address of the Hydra Sentinel server.";
        };
        hostName = mkOption {
          type = types.str;
          example = "rpi4";
          default = config.networking.hostName;
          description = lib.mdDoc "The hostname of this build machine.";
        };
        heartbeatInterval = mkOption {
          type = types.str;
          default = "30s";
        };
        builder = mkOption {
          type = types.nullOr (
            types.submodule {
              freeformType = json.type;
              options = {
                command = mkOption {
                  type = types.str;
                  description = lib.mdDoc "Executable path for the local hydra-builder.";
                };
                args = mkOption {
                  type = types.listOf types.str;
                  default = [ ];
                  description = lib.mdDoc "Arguments passed to the local hydra-builder.";
                };
                env = mkOption {
                  type = types.attrsOf types.str;
                  default = { };
                  description = lib.mdDoc "Environment variables passed to the local hydra-builder.";
                };
                idleTimeout = mkOption {
                  type = types.str;
                  default = "60s";
                  description = lib.mdDoc "How long to keep hydra-builder alive after the queue goes idle.";
                };
              };
            }
          );
          default = null;
          description = lib.mdDoc "Optional local hydra-builder process spawned on demand when enabled.";
        };
        vms = mkOption {
          type = types.listOf (
            types.submodule {
              freeformType = json.type;
              options = {
                hostName = mkOption {
                  type = types.str;
                  example = "enceladus-linux-vm";
                  description = lib.mdDoc "Hostname of the VM as configured in hydra-sentinel-server.";
                };
                wakeAddr = mkOption {
                  type = types.str;
                  default = "127.0.0.1:31023";
                  description = lib.mdDoc "Host TCP address forwarded by vzvm to the guest's vsock keepalive listener.";
                };
                forwardListenAddr = mkOption {
                  type = types.nullOr types.str;
                  default = null;
                  example = "0.0.0.0:50052";
                  description = lib.mdDoc "Optional local TCP listen address forwarded to forwardTargetAddr.";
                };
                forwardTargetAddr = mkOption {
                  type = types.nullOr types.str;
                  default = null;
                  example = "sagittarius:50051";
                  description = lib.mdDoc "Upstream gRPC server address to forward VM connections to.";
                };
                allowedIps = mkOption {
                  type = types.listOf types.str;
                  default = [
                    "127.0.0.0/8"
                    "::1/128"
                    "192.168.64.0/18"
                  ];
                  description = lib.mdDoc "CIDR allowlist for forwardListenAddr.";
                };
                bootTimeout = mkOption {
                  type = types.str;
                  default = "90s";
                };
                idleGrace = mkOption {
                  type = types.str;
                  default = "0s";
                };
                wakePingInterval = mkOption {
                  type = types.str;
                  default = "15s";
                };
              };
            }
          );
          default = [ ];
          description = lib.mdDoc "Hosted VMs to wake on demand and optionally TCP-forward.";
        };
      };
    };
  };
}
