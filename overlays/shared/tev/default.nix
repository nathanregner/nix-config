prev: pkg:
let
  pinchShim = prev.stdenv.mkDerivation {
    pname = "tev-mac-pinch-shim";
    inherit (pkg) version;

    src = ./pinch-shim.m;
    dontUnpack = true;

    buildPhase = ''
      runHook preBuild
      $CC -shared -fobjc-arc -framework Cocoa -framework CoreGraphics \
        $src -o libtev_pinch.dylib
      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall
      install -Dm755 libtev_pinch.dylib $out/lib/libtev_pinch.dylib
      runHook postInstall
    '';
  };
in
if prev.stdenv.hostPlatform.isDarwin then
  prev.symlinkJoin {
    inherit (pkg) pname version meta;
    paths = [ pkg ];
    nativeBuildInputs = [ prev.makeWrapper ];
    postBuild = ''
      wrapProgram $out/bin/tev \
        --prefix DYLD_INSERT_LIBRARIES : "${pinchShim}/lib/libtev_pinch.dylib"
    '';
  }
else
  pkg
