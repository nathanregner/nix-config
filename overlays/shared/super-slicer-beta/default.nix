# backport of https://github.com/prusa3d/PrusaSlicer/commit/eb049a6fac133d827a2316de2b7bfe31bc42dc6e
_prev: pkg:
pkg.overrideAttrs (oldAttrs: {
  patches = (oldAttrs.patches or [ ]) ++ [
    ./fix-clang-warnings.patch
  ];
})
