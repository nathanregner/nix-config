let
  module =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    let
      inherit (lib) types mkOption;
      json = pkgs.formats.json { };
      cfg = config.services.hydra-sentinel;
    in
    {
      options.services.hydra-sentinel = {
        enable = lib.mkEnableOption "Hydra Sentinel gRPC proxy and tray daemon";

        headless = mkOption {
          type = types.bool;
          default = false;
        };

        package = mkOption {
          type = types.package;
          default = pkgs.local.hydra-sentinel.${if cfg.headless then "headless" else "default"};
        };

        settings = mkOption {
          type = types.submodule {
            freeformType = json.type;
            options = {
              queueRunnerAddr = mkOption {
                type = types.str;
                example = "http://sagittarius:50051";
                description = lib.mdDoc "Upstream hydra-queue-runner gRPC endpoint.";
              };
              listenAddr = mkOption {
                type = types.str;
                default = "127.0.0.1:50052";
                description = lib.mdDoc "Local gRPC listen address for local and VM hydra-builder connections.";
              };
              allowedIps = mkOption {
                type = types.listOf types.str;
                default = [
                  "127.0.0.0/8"
                  "::1/128"
                  "192.168.64.0/18"
                ];
                description = lib.mdDoc "CIDR allowlist for downstream gRPC connections.";
              };
              bootTimeout = mkOption {
                type = types.str;
                default = "90s";
                description = lib.mdDoc "Default maximum time to wait for a waking VM builder to connect.";
              };
              upstreamAuthorizationFile = mkOption {
                type = types.nullOr types.path;
                default = null;
                description = lib.mdDoc "Optional bearer token file sent to upstream hydra-queue-runner.";
              };
              downstreamAuthorizationFile = mkOption {
                type = types.nullOr types.path;
                default = null;
                description = lib.mdDoc "Optional bearer token file required from downstream builders.";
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
                    };
                  }
                );
                default = null;
                description = lib.mdDoc "Optional local hydra-builder process supervised while enabled.";
              };
              vms = mkOption {
                type = types.listOf (
                  types.submodule {
                    freeformType = json.type;
                    options = {
                      hostName = mkOption {
                        type = types.str;
                        example = "enceladus-linux-vm";
                        description = lib.mdDoc "Hostname reported to hydra-queue-runner (must match the VM builder's hostname).";
                      };
                      systems = mkOption {
                        type = types.listOf types.str;
                        example = [ "aarch64-linux" ];
                        description = lib.mdDoc "Nix system types supported by this VM.";
                      };
                      wakeAddr = mkOption {
                        type = types.str;
                        default = "127.0.0.1:31023";
                        description = lib.mdDoc "Host TCP address forwarded by vzvm to the guest's vsock keepalive listener.";
                      };
                      bootTimeout = mkOption {
                        type = types.nullOr types.str;
                        default = null;
                        description = lib.mdDoc "Optional per-VM boot timeout override.";
                      };
                      idleGrace = mkOption {
                        type = types.str;
                        default = "0s";
                        description = lib.mdDoc "Optional grace period before releasing the wake socket after builds finish.";
                      };
                      wakePingInterval = mkOption {
                        type = types.str;
                        default = "15s";
                        description = lib.mdDoc "Interval between 1-byte echo probes on the keepalive socket.";
                      };
                    };
                  }
                );
                default = [ ];
                description = lib.mdDoc ''
                  Hosted lazy VMs managed via standby gRPC slots and vsock keepalive.
                  Additional attributes are forwarded as `runner.v1.JoinMessage` fields (validated against Hydra's `.proto`).
                '';
              };
            };
          };
        };
      };
    };
in
{
  flake.modules.nixos.hydra-sentinel = module;
  flake.modules.darwin.hydra-sentinel = module;
}
