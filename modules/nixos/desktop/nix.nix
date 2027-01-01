{ inputs, lib, ... }:
{
  local.nix.pinnedInputs = builtins.attrNames (
    lib.filterAttrs (name: value: name != "self" && lib.isType "flake" value) inputs
  );

  nix.settings = {
    # keep build dependencies for direnv GC roots
    keep-derivations = true;
    keep-outputs = true;
  };
}
