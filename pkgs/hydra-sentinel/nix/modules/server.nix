{
  config,
  lib,
  pkgs,
  ...
}:
let
  json = pkgs.formats.json { };
  cfg = config.services.hydra-sentinel-server;
in
{
  options.services.hydra-sentinel-server =
    let
      inherit (lib) types mkOption mdDoc;
    in
    {
      enable = lib.mkEnableOption "Hydra Sentinel server daemon";

      package = mkOption {
        type = types.package;
        default = pkgs.local.hydra-sentinel.server;
      };

      listenHost = mkOption {
        type = types.str;
        default = "127.0.0.1";
        description = mdDoc "Host for HTTP/WebSocket control plane to listen on.";
      };

      listenPort = mkOption {
        type = types.int;
        default = 3001;
        description = mdDoc "Port for HTTP/WebSocket control plane to listen on.";
      };

      settings = lib.mkOption {
        type = types.submodule {
          freeformType = json.type;
          options = {
            grpcListenAddr = mkOption {
              type = types.nullOr types.str;
              default = null;
              example = "[::]:50051";
              description = mdDoc "Optional gRPC listen address for the transparent builder proxy.";
            };

            queueRunnerAddr = mkOption {
              type = types.nullOr types.str;
              default = null;
              example = "http://[::1]:50050";
              description = mdDoc "Upstream hydra-queue-runner gRPC endpoint (required when grpcListenAddr is set).";
            };

            bootTimeout = mkOption {
              type = types.str;
              default = "120s";
              description = mdDoc "Maximum time to wait for a waking machine/VM builder to connect.";
            };

            githubWebhookSecretFile = mkOption {
              type = types.nullOr types.path;
              default = null;
              description = mdDoc "Optional GitHub webhook secret for forwarding push events to Hydra.";
            };

            hydraBaseUrl = mkOption {
              type = types.nullOr types.str;
              default = null;
              description = mdDoc "Optional Hydra web base URL (only needed when githubWebhookSecretFile is set).";
            };

            allowedIps = mkOption {
              type = types.listOf types.str;
              default = [ ];
              example = [ "192.168.0.0/16" ];
              description = mdDoc "CIDR allowlist for client WebSocket and builder gRPC connections.";
            };

            heartbeatTimeout = mkOption {
              type = types.str;
              default = "60s";
              description = mdDoc "Time after which a silent client WebSocket is considered disconnected.";
            };

            upstreamAuthorizationFile = mkOption {
              type = types.nullOr types.path;
              default = null;
              description = mdDoc "Optional bearer token file for upstream queue-runner authentication.";
            };

            downstreamAuthorizationFile = mkOption {
              type = types.nullOr types.path;
              default = null;
              description = mdDoc "Optional bearer token file required from downstream builders.";
            };

            buildMachines =
              let
                base = {
                  hostName = mkOption {
                    type = types.str;
                    example = "nixbuilder.example.org";
                    description = lib.mdDoc "The hostname of the build machine.";
                  };
                  systems = mkOption {
                    type = types.listOf types.str;
                    example = [
                      "x86_64-linux"
                      "aarch64-linux"
                    ];
                    description = lib.mdDoc "The system types the build machine can execute derivations on.";
                  };
                  supportedFeatures = mkOption {
                    type = types.listOf types.str;
                    default = [ ];
                    description = lib.mdDoc "Nix system features supported by the build machine.";
                  };
                  mandatoryFeatures = mkOption {
                    type = types.listOf types.str;
                    default = [ ];
                    description = lib.mdDoc "Mandatory Nix system features for the build machine.";
                  };
                  maxJobs = mkOption {
                    type = types.ints.positive;
                    default = 4;
                    description = lib.mdDoc "Maximum concurrent jobs advertised for this machine.";
                  };
                  cpuCount = mkOption {
                    type = types.ints.positive;
                    default = 4;
                    description = lib.mdDoc "CPU count advertised for this machine.";
                  };
                  totalMem = mkOption {
                    type = types.ints.positive;
                    default = 8 * 1024 * 1024 * 1024;
                    description = lib.mdDoc "Total memory in bytes advertised for this machine.";
                  };
                  speedFactor = mkOption {
                    type = types.oneOf [
                      types.ints.positive
                      types.float
                    ];
                    default = 1.0;
                    description = lib.mdDoc "Speed factor advertised for this machine.";
                  };
                  pingInterval = mkOption {
                    type = types.ints.positive;
                    default = 10;
                    description = lib.mdDoc "Ping interval in seconds to hydra-queue-runner.";
                  };
                  useSubstitutes = mkOption {
                    type = types.bool;
                    default = true;
                    description = lib.mdDoc "Whether this machine uses substitutes.";
                  };
                  substituters = mkOption {
                    type = types.listOf types.str;
                    default = [ ];
                    description = lib.mdDoc "Substituters advertised for this machine.";
                  };
                };
              in
              mkOption {
                type = types.listOf (
                  types.submodule {
                    options = base // {
                      vms = mkOption {
                        type = types.listOf (types.submodule { options = base; });
                        default = [ ];
                        description = lib.mdDoc ''
                          VMs hosted by this machine. The host is woken when jobs target their systems.
                        '';
                      };
                      macAddress = mkOption {
                        type = types.nullOr types.str;
                        default = null;
                        example = "00:11:22:33:44:55";
                        description = lib.mdDoc ''
                          If present, wake-on-lan will be attempted for this machine when builds arrive.
                        '';
                      };
                    };
                  }
                );
                default = [ ];
                description = lib.mdDoc "Managed build machines and hosted VMs.";
              };
          };
        };
        default = { };
      };

      extraSettings = lib.mkOption {
        type = types.submodule { freeformType = json.type; };
        default = { };
      };
    };

  config = lib.mkIf cfg.enable {
    users.users.hydra-sentinel-server = {
      description = "Hydra Sentinel Server";
      group = "hydra";
      isSystemUser = true;
    };

    systemd.services.hydra-sentinel-server = {
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      serviceConfig =
        let
          confFile = json.generate "config.json" (
            (lib.filterAttrsRecursive (_: v: v != null) (cfg.extraSettings // cfg.settings))
            // {
              listenAddr = "${cfg.listenHost}:${toString cfg.listenPort}";
            }
          );
        in
        {
          ExecStart = "${cfg.package}/bin/hydra-sentinel-server ${confFile}";
          User = "hydra-sentinel-server";
          Group = "hydra";
          Restart = "always";
          RestartSec = "5s";
        };
    };
  };
}
