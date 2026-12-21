{
  coreutils,
  lib,
  tev,
  writers,
}:
writers.writeNuBin "git-tev-dirdiff" {
  makeWrapperArgs = [
    "--prefix"
    "PATH"
    ":"
    "${lib.makeBinPath [
      coreutils
      tev
    ]}"
  ];
} ./git-tev-dirdiff.nu
