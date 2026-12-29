# TODO: remove once nix-du tests pass again (failing in rooted_simple with NotFound)
prev: pkg:
prev.lib.throwIf (pkg.version != "1.2.4")
  "nix-du was updated to ${pkg.version}; check if tests pass and remove overlays/shared/nix-du.nix"
  (
    pkg.overrideAttrs (_oldAttrs: {
      doCheck = false;
    })
  )
