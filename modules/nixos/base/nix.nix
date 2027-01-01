{
  inputs,
  outputs,
  config,
  pkgs,
  lib,
  ...
}:
let
  pinnedInputs = lib.unique config.local.nix.pinnedInputs;

  flakeLock = builtins.fromJSON (builtins.readFile ../../../flake.lock);
  resolveLockNode =
    nodeRef:
    let
      step =
        nodeName: inputName:
        let
          next = builtins.getAttr inputName (builtins.getAttr nodeName flakeLock.nodes).inputs;
        in
        if builtins.isList next then builtins.foldl' step flakeLock.root next else next;
      finalName =
        if builtins.isList nodeRef then builtins.foldl' step flakeLock.root nodeRef else nodeRef;
    in
    builtins.getAttr finalName flakeLock.nodes;

  lockedFlakeEntries = map (
    id:
    let
      rootInputs = (builtins.getAttr flakeLock.root flakeLock.nodes).inputs;
      node = resolveLockNode (builtins.getAttr id rootInputs);
    in
    {
      exact = true;
      from = {
        inherit id;
        type = "indirect";
      };
      to = node.locked;
    }
  ) pinnedInputs;

  # Merge locked pinned inputs ahead of the upstream global flake-registry so other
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
  options.local.nix.pinnedInputs = lib.mkOption {
    type = lib.types.listOf lib.types.str;
    default = [
      "nixpkgs"
      "nixpkgs-unstable"
    ];
    description = ''
      Flake input names to pin in both `/etc/nix/registry.json` (as GC-rooted
      store paths) and the merged global `flake-registry.json` (as portable
      locked remote refs). Throws at evaluation time if an input name is missing.
    '';
  };

  config = {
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

      # Pin selected flake inputs into /etc/nix/registry.json (type = "path" + narHash),
      # keeping their store paths alive as GC roots of the system closure.
      registry = lib.genAttrs pinnedInputs (name: {
        flake = builtins.getAttr name inputs;
      });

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
  };
}
