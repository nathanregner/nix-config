{
  lib,
  stdenv,
  aws-lc,
  cargo-update-script,
  gtk3 ? null,
  hydra-src,
  libGL ? null,
  libappindicator ? null,
  libayatana-appindicator ? null,
  libclang ? null,
  libxkbcommon ? null,
  makeWrapper,
  mkRustShell,
  pkg-config,
  protobuf,
  rustPlatform,
  wayland ? null,
  xcbuild ? null,
  xdotool ? null,
}:
let
  libs = lib.optionals stdenv.hostPlatform.isLinux [
    libGL
    libappindicator
    libayatana-appindicator
    libxkbcommon
    wayland
  ];

  hydraProtoEnv = {
    HYDRA_PROTO_DIR = "${hydra-src}/subprojects/proto";
    HYDRA_WORKSPACE_VERSION = (lib.importTOML "${hydra-src}/Cargo.toml").workspace.package.version;
  };

  commonArgs = {
    pname = "hydra-sentinel";
    version = "0.1.0";
    src = lib.fileset.toSource {
      root = ./.;
      fileset = lib.fileset.unions [
        ./Cargo.lock
        ./Cargo.toml
        ./assets
        ./build.rs
        ./src
        ./tests
      ];
    };

    env =
      hydraProtoEnv
      // lib.optionalAttrs stdenv.hostPlatform.isDarwin {
        LIBCLANG_PATH = "${libclang.lib}/lib";
      };

    nativeBuildInputs = [
      pkg-config
      protobuf
    ]
    ++ lib.optionals stdenv.hostPlatform.isDarwin [
      xcbuild
    ]
    ++ lib.optionals stdenv.hostPlatform.isLinux [
      gtk3.dev
      makeWrapper
    ];

    buildInputs =
      libs
      ++ [
        aws-lc
      ]
      ++ lib.optionals stdenv.hostPlatform.isLinux [
        gtk3.dev
        xdotool
      ];

    cargoLock.lockFile = ./Cargo.lock;
  };

  default = rustPlatform.buildRustPackage (
    commonArgs
    // {
      postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
        wrapProgram $out/bin/hydra-sentinel \
          --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath libs}
      '';
      passthru.updateScript = cargo-update-script default { breaking = false; };
    }
  );

  headless = rustPlatform.buildRustPackage (
    commonArgs
    // {
      cargoBuildFlags = [ "--no-default-features" ];
      cargoTestFlags = [ "--no-default-features" ];
    }
  );
in
lib.recurseIntoAttrs {
  inherit
    default
    headless
    ;

  passthru = {
    devShell = mkRustShell {
      pkg = default;
      inherit rustPlatform;
      env =
        commonArgs.env
        // lib.optionalAttrs stdenv.hostPlatform.isLinux {
          LD_LIBRARY_PATH = lib.makeLibraryPath libs;
        };
    };
  };
}
