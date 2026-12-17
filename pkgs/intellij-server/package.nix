{
  lib,
  alsa-lib,
  autoPatchelfHook,
  fetchzip,
  fontconfig,
  freetype,
  libx11,
  libxi,
  libxrender,
  libxtst,
  makeWrapper,
  nix,
  python3Packages,
  stdenv,
  writers,
  zlib,
}:
let
  lock = builtins.fromJSON (builtins.readFile ./version.lock);
  inherit (lock) version;
  base = "https://download.jetbrains.com/language-server/intellij-server/${version}/intellij-server-${version}";
  urls = {
    aarch64-darwin = "${base}-aarch64.sit";
    x86_64-darwin = "${base}.sit";
    aarch64-linux = "${base}-aarch64.tar.gz";
    x86_64-linux = "${base}.tar.gz";
  };
  sources = builtins.mapAttrs (system: url: {
    inherit url;
    hash = lock.hashes.${system};
  }) urls;
in
stdenv.mkDerivation {
  pname = "intellij-server";
  inherit version;

  src = fetchzip (
    sources.${stdenv.hostPlatform.system}
    // {
      # the .sit archives are plain zips, which fetchzip only unpacks by extension
      extension = if stdenv.hostPlatform.isDarwin then "zip" else null;
    }
  );

  nativeBuildInputs = [
    makeWrapper
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [ autoPatchelfHook ];
  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    stdenv.cc.cc.lib
    zlib
    freetype
    fontconfig
    alsa-lib
    libxtst
    libxrender
    libxi
    libx11
  ];

  # Re-signing/stripping would invalidate the bundled JetBrains Runtime
  dontStrip = true;
  dontFixup = stdenv.hostPlatform.isDarwin;

  installPhase = ''
    runHook preInstall

    mkdir -p $out/share/intellij-server $out/bin
    cp -r . $out/share/intellij-server
    # the launcher locates the bundled runtime relative to itself
    # the server refuses to start until it is given the leading 16 hex chars of the bundled EULA's sha256
    eulaHash=$(sha256sum $out/share/intellij-server/EULA.txt | cut -c1-16)
    makeWrapper $out/share/intellij-server/bin/intellij-server $out/bin/intellij-server \
      --add-flags "--eula=$eulaHash"

    runHook postInstall
  '';

  passthru.updateScript = [
    (lib.getExe (
      writers.writeNuBin "update-intellij-server" {
        makeWrapperArgs = [
          "--prefix"
          "PATH"
          ":"
          "${
            lib.makeBinPath [
              nix
              python3Packages.remotezip
            ]
          }"
        ];
      } ./update.nu
    ))
  ];

  meta = {
    description = "Java and Kotlin language server from IntelliJ IDEA";
    homepage = "https://www.jetbrains.com/help/intellij-vscode/About-instance.html";
    license = lib.licenses.unfree;
    mainProgram = "intellij-server";
    platforms = builtins.attrNames urls;
    sourceProvenance = with lib.sourceTypes; [
      binaryBytecode
      binaryNativeCode
    ];
  };
}
