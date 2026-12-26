{
  hydra-src,
  hydra-sentinel-headless,
  nixosModule,
}:
{ pkgs, lib, ... }:
let
  system = pkgs.stdenv.hostPlatform.system;
  hydraBuilder = hydra-src.packages.${system}.hydra-builder;
  toml = pkgs.formats.toml { };

  mkJobset =
    name: feature:
    pkgs.writeText "jobset-${name}.nix" ''
      {
        ${name} = derivation {
          name = "${name}-out";
          system = "${system}";
          builder = "''${builtins.storePath "${pkgs.bash}"}/bin/sh";
          args = [ "-c" "echo built-${name} > $out" ];
          requiredSystemFeatures = [ "${feature}" ];
        };
      }
    '';

  localJobset = mkJobset "local-job" "local-only";
  vmJobset = mkJobset "vm-job" "lazy-vm";

  localBuilderConfig = toml.generate "local-builder.toml" {
    maxJobs = 2;
    supportedFeatures = [ "local-only" ];
    mandatoryFeatures = [ "local-only" ];
    useSubstitutes = false;
  };

  initHydra = pkgs.writeShellScript "init-hydra.sh" ''
    set -eux
    su -l hydra -c "hydra-create-user root --email-address 'alice@example.org' \
      --password foobar --role admin"

    URL=http://localhost:3000
    mycurl() {
      curl --fail --silent --referer $URL -H "Accept: application/json" \
        -H "Content-Type: application/json" "$@"
    }

    mycurl -X POST -d '{"username":"root","password":"foobar"}' \
      $URL/login -c /run/hydra-cookie.txt

    mycurl -X PUT $URL/project/sentinel -b /run/hydra-cookie.txt -d '{
      "displayname": "sentinel",
      "enabled": "1",
      "visible": "1"
    }'
  '';

  addJobset =
    name: file:
    pkgs.writeShellScript "add-jobset-${name}.sh" ''
      set -eux
      mkdir -p /run/jobset-${name}
      cp ${file} /run/jobset-${name}/default.nix
      chmod 644 /run/jobset-${name}/default.nix
      chown -R hydra /run/jobset-${name}

      URL=http://localhost:3000
      curl --fail --silent --referer $URL \
        -H "Accept: application/json" \
        -H "Content-Type: application/json" \
        -X PUT $URL/jobset/sentinel/${name} \
        -b /run/hydra-cookie.txt \
        -d '{
          "description": "${name}",
          "checkinterval": "5",
          "enabled": "1",
          "visible": "1",
          "keepnr": "1",
          "type": 0,
          "nixexprinput": "src",
          "nixexprpath": "default.nix",
          "inputs": {
            "src": { "type": "path", "value": "/run/jobset-${name}" }
          }
        }'
    '';

  mockWakeServer = pkgs.writeScript "mock-vzvm-wake.py" ''
    #!${pkgs.python3}/bin/python3
    import asyncio, os, pathlib

    active = 0
    active_file = pathlib.Path("/run/wake-active")
    seen_file = pathlib.Path("/run/wake-seen")

    async def handle(reader, writer):
        global active
        active += 1
        active_file.write_text(str(active))
        try:
            while data := await reader.read(64):
                seen_file.touch()
                writer.write(data)
                await writer.drain()
        finally:
            writer.close()
            try:
                await writer.wait_closed()
            except Exception:
                pass
            active -= 1
            if active == 0 and active_file.exists():
                os.unlink(active_file)

    async def main():
        srv = await asyncio.start_server(handle, "127.0.0.1", 31023)
        async with srv:
            await srv.serve_forever()

    asyncio.run(main())
  '';
in
{
  name = "hydra-sentinel-vm-proxy";

  nodes.server = {
    imports = [
      hydra-src.nixosModules.web-app
      hydra-src.nixosModules.evaluator
      hydra-src.nixosModules.queue-runner
    ];

    services.hydra-dev = {
      enable = true;
      settings = {
        base_uri = "http://hydra.example.org";
        notification_sender = "admin@hydra.example.org";
      };
    };

    services.hydra-queue-runner-dev = {
      enable = true;
      grpc.address = "[::]";
      settings = {
        useSubstitutes = false;
        dispatchTriggerTimerInS = 5;
        maxUnsupportedTimeInS = 300;
      };
    };

    systemd.services.hydra-send-stats.enable = false;
    services.postgresql.enable = true;
    time.timeZone = "UTC";

    nix.settings.substituters = [ ];
    networking.firewall.allowedTCPPorts = [ 50051 ];

    virtualisation.memorySize = 2048;
    virtualisation.writableStore = true;

    environment.systemPackages = [
      pkgs.bash
      pkgs.jq
    ];
  };

  nodes.host =
    { config, ... }:
    {
      imports = [ nixosModule ];

      nix.settings = {
        substituters = [ ];
        system-features = [ "local-only" ];
      };

      systemd.services.mock-vzvm-wake = {
        description = "Mock vzvm vsock echo-keepalive listener";
        wantedBy = [ "multi-user.target" ];
        after = [ "network.target" ];
        serviceConfig.ExecStart = "${mockWakeServer}";
      };

      services.hydra-sentinel = {
        enable = true;
        headless = true;
        package = hydra-sentinel-headless;
        settings = {
          queueRunnerAddr = "http://server:50051";
          listenAddr = "0.0.0.0:50052";
          allowedIps = [
            "127.0.0.0/8"
            "::1/128"
            "192.168.0.0/16"
          ];
          bootTimeout = "180s";
          builder = {
            command = "${hydraBuilder}/bin/hydra-builder";
            args = [
              "--gateway-endpoint"
              "http://127.0.0.1:50052"
              "--config-path"
              "${localBuilderConfig}"
            ];
            env = {
              HYDRA_PROGRAM_NIX = "${config.nix.package}/bin/nix";
              NIX_REMOTE = "daemon";
              HOME = "/tmp";
              RUST_BACKTRACE = "1";
            };
          };
          vms = [
            {
              hostName = "guest";
              systems = [ system ];
              wakeAddr = "127.0.0.1:31023";
              maxJobs = 2;
              cpuCount = 2;
              speedFactor = 1.0;
              supportedFeatures = [ "lazy-vm" ];
              mandatoryFeatures = [ "lazy-vm" ];
              useSubstitutes = false;
            }
          ];
        };
      };

      systemd.services.hydra-sentinel-headless.after = [
        "nix-daemon.socket"
        "mock-vzvm-wake.service"
      ];

      networking.firewall.allowedTCPPorts = [ 50052 ];
      virtualisation.memorySize = 1024;
      virtualisation.writableStore = true;
    };

  nodes.guest = {
    imports = [ hydra-src.nixosModules.builder ];

    nix.settings = {
      substituters = [ ];
      system-features = [ "lazy-vm" ];
    };

    services.hydra-queue-builder-dev = {
      enable = true;
      queueRunnerAddr = "http://host:50052";
      settings = {
        maxJobs = 2;
        supportedFeatures = [ "lazy-vm" ];
        mandatoryFeatures = [ "lazy-vm" ];
        useSubstitutes = false;
      };
    };

    virtualisation.memorySize = 1024;
    virtualisation.writableStore = true;
  };

  testScript = /* python */ ''
    from datetime import timedelta

    server.start()
    host.start()

    server.wait_for_unit("hydra-init.service")
    server.wait_for_unit("hydra-server.service")
    server.wait_for_unit("hydra-evaluator.service")
    server.wait_for_unit("hydra-queue-runner-dev.service")
    server.wait_for_open_port(3000)
    server.wait_for_open_port(50051)

    host.wait_for_unit("mock-vzvm-wake.service")
    host.wait_for_open_port(31023)
    host.wait_for_unit("hydra-sentinel-headless.service")
    host.wait_for_open_port(50052)

    # 1. Both the local supervised builder ("host") and the standby VM slot ("guest")
    #    must register with hydra-queue-runner while guest VM is still powered off.
    server.wait_until_succeeds(
        "curl -g -sf http://[::1]:8080/status/machines "
        "| jq -e '.machines | has(\"host\") and has(\"guest\")'",
        timeout=timedelta(seconds=60),
    )
    host.succeed("test ! -e /run/wake-seen")

    server.succeed("${initHydra}")

    # 2. Local pass-through build runs on "host" without waking "guest".
    server.succeed("${addJobset "local" localJobset}")
    server.wait_until_succeeds(
        "curl -sf 'http://localhost:3000/api/latestbuilds?nr=1&project=sentinel&jobset=local&job=local-job' "
        "| jq -e '.[0].buildstatus == 0'",
        timeout=timedelta(seconds=180),
    )
    host.succeed("test ! -e /run/wake-seen")

    # 3. Lazy VM build wakes the keepalive socket, buffers until "guest" boots,
    #    replays the build, completes with rewritten machine_id, and releases wake.
    server.succeed("${addJobset "vm" vmJobset}")
    host.wait_until_succeeds("test -e /run/wake-active", timeout=timedelta(seconds=120))

    guest.start()
    guest.wait_for_unit("hydra-queue-builder-dev.service")

    server.wait_until_succeeds(
        "curl -sf 'http://localhost:3000/api/latestbuilds?nr=1&project=sentinel&jobset=vm&job=vm-job' "
        "| jq -e '.[0].buildstatus == 0'",
        timeout=timedelta(seconds=180),
    )
    host.wait_until_succeeds("test ! -e /run/wake-active", timeout=timedelta(seconds=60))

    # 4. Stopping hydra-sentinel immediately unregisters both builders and stops the child.
    host.succeed("systemctl stop hydra-sentinel-headless.service")
    server.wait_until_succeeds(
        "curl -g -sf http://[::1]:8080/status/machines | jq -e '.machinesCount == 0'",
        timeout=timedelta(seconds=30),
    )
    host.succeed("! pgrep -x hydra-builder")
  '';
}
