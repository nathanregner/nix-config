{
  inputs,
  outputs,
  config,
  pkgs,
  lib,
  ...
}:
let
  flakeInputs = lib.filterAttrs (name: value: name != "self" && lib.isType "flake" value) inputs;

  flakeLock = builtins.fromJSON (builtins.readFile ../../../flake.lock);
  resolveLockNode =
    nodeRef:
    let
      step =
        nodeName: inputName:
        let
          next = flakeLock.nodes.${nodeName}.inputs.${inputName};
        in
        if builtins.isList next then builtins.foldl' step flakeLock.root next else next;
      finalName =
        if builtins.isList nodeRef then builtins.foldl' step flakeLock.root nodeRef else nodeRef;
    in
    flakeLock.nodes.${finalName};

  lockedFlakeEntries = lib.pipe flakeLock.nodes.${flakeLock.root}.inputs [
    (lib.mapAttrs (_: resolveLockNode))
    (lib.filterAttrs (_: node: (node.flake or true) && node ? locked))
    (lib.mapAttrsToList (
      id: node: {
        exact = true;
        from = {
          inherit id;
          type = "indirect";
        };
        to = node.locked;
      }
    ))
  ];

  # Merge locked root inputs ahead of the upstream global flake-registry so other
  # projects locking indirect inputs get portable remote entries (type = "github",
  # rev, narHash) while reusing the store paths pinned below via nix.registry.
  flakeRegistry =
    pkgs.runCommand "flake-registry.json"
      {
        nativeBuildInputs = [ pkgs.jq ];
        entries = builtins.toJSON lockedFlakeEntries;
        passAsFile = [ "entries" ];
      }
      ''
        jq --slurpfile extra "$entriesPath" '.flakes = $extra[0] + .flakes' \
          ${pkgs.local.flake-registry} > "$out"
      '';
in
{
  # relativeWorktree support https://github.com/NixOS/nix/issues/14987
  assertions = [
    {
      assertion = lib.versionAtLeast config.nix.package.version "2.33.0";
      message = "${config.nix.package.version} < 2.33.0";
    }
  ];

  nixpkgs = import ../../../nixpkgs.nix { inherit inputs outputs; };

  nix = {
    package = pkgs.unstable.nixVersions.latest;
    distributedBuilds = true;
    optimise.automatic = true;

    # Pin all flake inputs into /etc/nix/registry.json (type = "path" + narHash),
    # keeping their store paths alive as GC roots of the system closure.
    registry = lib.mapAttrs (_: flake: { inherit flake; }) flakeInputs;

    settings = {
      auto-optimise-store = lib.mkDefault false;
      builders-use-substitutes = true;
      experimental-features = [
        "nix-command"
        "flakes"
        "pipe-operators"
      ];
      # https://github.com/NixOS/nix/issues/9087
      flake-registry = flakeRegistry;
      trusted-users = [
        "@wheel"
        "nregner"
      ];

      substituters = [ "https://cache.nregner.net?trusted=1" ];
      connect-timeout = 5;

      trusted-public-keys = [ "default:h0V4pJnSGtvqgGKLO3KF0VJ0iOaiVBfa4OjmnnR2ob8=" ];
    };
  };
}
