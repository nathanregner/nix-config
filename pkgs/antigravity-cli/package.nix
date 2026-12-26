{
  lib,
  stdenvNoCC,
  fetchurl,
  autoPatchelfHook,
  versionCheckHook,
  unstable,
}:
let
  version = "1.6.2";
  buildId = "5702762789470208";
  wholeVersion = "${version}-${buildId}";
  nixpkgsVersion = unstable.antigravity-cli.version;

  throwSystem = throw "Unsupported system: ${stdenvNoCC.hostPlatform.system}";

  sourceData = {
    x86_64-linux = fetchurl {
      url = "https://storage.googleapis.com/antigravity-public/antigravity-cli/${wholeVersion}/linux-x64/cli_linux_x64.tar.gz";
      hash = "sha512-l85taWwE+MyHGpIJfAQ+D50JIpiWOn7Cr42bX3LYPcK2LrsGf78quNTQa7q7kUCFBNv9JPk/VX/TnUAIjNrpcQ==";
    };
    aarch64-linux = fetchurl {
      url = "https://storage.googleapis.com/antigravity-public/antigravity-cli/${wholeVersion}/linux-arm/cli_linux_arm64.tar.gz";
      hash = "sha512-XFvfkBX7XfMnJuTnnYf/GXOSiBNSgZWPjHkpHisUQhKDpFTDkzYAzBHcDkvJBbxiED0J31tTBGYEr+qWijXQXQ==";
    };
    aarch64-darwin = fetchurl {
      url = "https://storage.googleapis.com/antigravity-public/antigravity-cli/${wholeVersion}/darwin-arm/cli_mac_arm64.tar.gz";
      hash = "sha512-Os1DgZkEk66TgLeHDnZgLIXSir4AxjNbOwm+Gq8S3L63hM7d6k0q08mPKks8fu/M8OiAySNaWu7HuJq2Q2MOwA==";
    };
  };
in
if lib.versionAtLeast nixpkgsVersion version then
  throw "local antigravity-cli (${version}) is obsolete: nixpkgs-unstable already has ${nixpkgsVersion}; remove pkgs/antigravity-cli and switch agy.nix back to pkgs.unstable.antigravity-cli"
else
  stdenvNoCC.mkDerivation (_finalAttrs: {
  pname = "antigravity-cli";
  inherit version;

  strictDeps = true;
  __structuredAttrs = true;

  src = sourceData.${stdenvNoCC.hostPlatform.system} or throwSystem;

  sourceRoot = ".";

  nativeBuildInputs = lib.optionals stdenvNoCC.hostPlatform.isElf [ autoPatchelfHook ];

  dontConfigure = true;
  dontBuild = true;

  installPhase = ''
    runHook preInstall

    install -Dm755 antigravity $out/bin/agy

    runHook postInstall
  '';

  nativeInstallCheckInputs = [ versionCheckHook ];
  doInstallCheck = true;

  passthru = {
    inherit wholeVersion;
  };

  meta = {
    description = "Google's Go-based terminal user interface (TUI) agent client";
    homepage = "https://antigravity.google";
    changelog = "https://antigravity.google/changelog";
    license = lib.licenses.unfree;
    maintainers = with lib.maintainers; [
      adrielvelazquez
      kirillrdy
      u3kkasha
    ];
    platforms = lib.attrNames sourceData;
    mainProgram = "agy";
    sourceProvenance = with lib.sourceTypes; [ binaryNativeCode ];
  };
})
