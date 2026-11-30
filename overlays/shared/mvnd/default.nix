_prev: pkg:
let
  readPatches = root: map (path: root + "/${path}") (builtins.attrNames (builtins.readDir root));
in
pkg.overrideAttrs (oldAttrs: {
  patches = (oldAttrs.patches or [ ]) ++ (readPatches ./patches);
  # native-image links with -lz, which the darwin SDK in the sandbox doesn't provide
  buildInputs = (oldAttrs.buildInputs or [ ]) ++ [ _prev.zlib ];
})
