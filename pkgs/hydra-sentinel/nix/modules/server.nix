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
                };
              in
              mkOption {
                type = types.listOf (
                  types.submodule {
                    freeformType = json.type;
                    options = base // {
                      vms = mkOption {
                        type = types.listOf (
                          types.submodule {
                            freeformType = json.type;
                            options = base;
                          }
                        );
                        default = [ ];
                        description = lib.mdDoc ''
                          VMs hosted by this machine. The host is woken when jobs target their systems.
                          Additional attributes are forwarded as `runner.v1.JoinMessage` fields.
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
                description = lib.mdDoc ''
                  Managed build machines and hosted VMs. Additional attributes on each machine or VM
                  are forwarded as `runner.v1.JoinMessage` fields (validated against Hydra's `.proto`).
                '';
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
