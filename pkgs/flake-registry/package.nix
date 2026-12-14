{
  lib,
  fetchFromGitHub,
  nix-update-script,
  stdenvNoCC,
}:
stdenvNoCC.mkDerivation {
  pname = "flake-registry";
  version = "0-unstable-2026-11-27";
  src = fetchFromGitHub {
    owner = "NixOS";
    repo = "flake-registry";
    rev = "0cf23bb0dd27be8fbdc859dc75b93eb09fe0ff94";
    fetchSubmodules = false;
    sha256 = "sha256-o5sDxCJXmzg7gtlcvxr6DksnU1sXCR9deddT419pvm8=";
  };
  installPhase = ''
    mv flake-registry.json $out
  '';

  passthru.updateScript = nix-update-script {
    extraArgs = [ "--version=branch" ];
  };

  meta.platforms = lib.platforms.unix;
}
