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
  openssl,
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
    version = "0.1.0";
    src = lib.fileset.toSource {
      root = ./.;
      fileset = lib.fileset.unions [
        ./Cargo.lock
        ./Cargo.toml
        ./client
        ./lib
        ./server
        ./vendor
      ];
    };

    env = lib.optionalAttrs stdenv.hostPlatform.isDarwin {
      LIBCLANG_PATH = "${libclang.lib}/lib";
    };

    nativeBuildInputs = [
      pkg-config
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
        openssl.dev
      ]
      ++ lib.optionals stdenv.hostPlatform.isLinux [
        gtk3.dev
        xdotool
      ];

    cargoLock.lockFile = ./Cargo.lock;
  };

  client = rustPlatform.buildRustPackage (
    commonArgs
    // rec {
      pname = "hydra-sentinel-client";
      cargoBuildFlags = [ "--package ${pname}" ];
      cargoTestFlags = cargoBuildFlags;
      postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
        wrapProgram $out/bin/hydra-sentinel-client \
          --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath libs}
      '';
    }
  );

  client-headless = rustPlatform.buildRustPackage (
    commonArgs
    // rec {
      pname = "hydra-sentinel-client";
      cargoBuildFlags = [
        "--package ${pname}"
        "--no-default-features"
      ];
      cargoTestFlags = cargoBuildFlags;
    }
  );

  server = rustPlatform.buildRustPackage (
    commonArgs
    // rec {
      pname = "hydra-sentinel-server";
      cargoBuildFlags = [ "--package ${pname}" ];
      cargoTestFlags = cargoBuildFlags;
      nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ protobuf ];
      env = commonArgs.env // hydraProtoEnv;
      passthru.updateScript = cargo-update-script server { breaking = false; };
    }
  );
in
lib.recurseIntoAttrs {
  inherit
    client
    client-headless
    server
    ;

  passthru = {
    devShell = mkRustShell {
      pkg = server;
      inherit rustPlatform;
      env =
        commonArgs.env
        // hydraProtoEnv
        // lib.optionalAttrs stdenv.hostPlatform.isLinux {
          LD_LIBRARY_PATH = lib.makeLibraryPath libs;
        };
    };
  };
}
