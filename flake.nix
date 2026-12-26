{
  inputs = {
    # Nix
    nixpkgs.url = "github:nixos/nixpkgs/release-26.11";
    nixpkgs-unstable.url = "github:nixos/nixpkgs/nixpkgs-unstable";
    home-manager = {
      url = "github:nix-community/home-manager/release-26.11";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    home-manager-unstable = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs-unstable";
    };
    nix-darwin = {
      url = "github:LnL7/nix-darwin/nix-darwin-26.11";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    multiverse.url = "github:fzakaria/nixpkgs-multiverse";
    microvm = {
      url = "github:microvm-nix/microvm.nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    import-tree.url = "github:vic/import-tree";

    # Misc
    catppuccin-nix = {
      url = "github:catppuccin/nix/release-26.11";
      inputs.nixpkgs.follows = "nixpkgs-unstable";
    };
    deploy-rs = {
      url = "github:serokell/deploy-rs";
      inputs = {
        flake-compat.follows = "flake-compat";
        nixpkgs.follows = "nixpkgs";
      };
    };
    devshell = {
      url = "github:numtide/devshell";
      inputs.nixpkgs.follows = "nixpkgs-unstable";
    };
    disko = {
      url = "github:nix-community/disko";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    disko-zfs = {
      url = "github:numtide/disko-zfs";
      inputs = {
        flake-parts.follows = "flake-parts";
        nixpkgs.follows = "nixpkgs";
        disko.follows = "disko";
      };
    };
    flake-compat.url = "github:edolstra/flake-compat";
    flake-parts.url = "github:hercules-ci/flake-parts";
    # don't follow nixpkgs: hydra pins the nixpkgs/nix it's tested against
    hydra.url = "github:NixOS/hydra";
    hydra-sentinel = {
      url = "github:nathanregner/hydra-sentinel";
      inputs = {
        flake-parts.follows = "flake-parts";
        hydra.follows = "hydra";
        nixpkgs.follows = "nixpkgs-unstable";
        treefmt-nix.follows = "treefmt-nix";
      };
    };
    mac-app-util = {
      url = "github:hraban/mac-app-util";
      inputs = {
        cl-nix-lite.inputs = {
          nixpkgs.follows = "nixpkgs-unstable";
          treefmt-nix.follows = "treefmt-nix";
          flake-parts.follows = "flake-parts";
        };
        flake-compat.follows = "flake-compat";
        nixpkgs.follows = "nixpkgs-unstable";
        treefmt-nix.follows = "treefmt-nix";
      };
    };
    nix-index-database = {
      url = "github:Mic92/nix-index-database";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nixos-generators = {
      url = "github:nix-community/nixos-generators";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nixos-hardware = {
      url = "github:nixos/nixos-hardware";
      inputs.nixpkgs.follows = "nixpkgs-unstable";
    };
    pkgs-by-name-for-flake-parts.url = "github:drupol/pkgs-by-name-for-flake-parts/e0f9d279fe1f97184482b202ebaf52d013d38f7f";
    sops-nix = {
      url = "github:Mic92/sops-nix";
      inputs.nixpkgs.follows = "nixpkgs-unstable";
    };
    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs-unstable";
    };
  };

  outputs =
    {
      deploy-rs,
      flake-parts,
      home-manager-unstable,
      nix-darwin,
      nixpkgs,
      nixpkgs-unstable,
      self,
      ...
    }@inputs:
    let
      inherit (self) outputs;
      inherit (nixpkgs) lib;
    in
    flake-parts.lib.mkFlake { inherit inputs; } {
      # nix eval .#debug.<...>
      # debug = true;
      systems = [
        "aarch64-linux"
        "x86_64-linux"
        "aarch64-darwin"
      ];
      imports = [
        inputs.flake-parts.flakeModules.modules
        inputs.pkgs-by-name-for-flake-parts.flakeModule
        inputs.treefmt-nix.flakeModule
      ]
      ++ (inputs.import-tree ./modules/flake inputs).imports;

      perSystem =
        {
          config,
          system,
          inputs',
          pkgs,
          ...
        }:
        {
          # apply overlays to flake-parts: https://flake.parts/overlays#consuming-an-overlay
          _module.args.pkgs = import inputs.nixpkgs-unstable (
            { inherit system; } // (import ./nixpkgs.nix { inherit inputs outputs; })
          );

          devShells = import ./shells.nix {
            inherit inputs' pkgs config;
          };

          # https://github.com/drupol/pkgs-by-name-for-flake-parts
          pkgsDirectory = ./pkgs;

          treefmt = import ./treefmt.nix { inherit pkgs; };
        };

      flake = rec {
        globals = import ./globals.nix { inherit lib; };

        # custom packages and modifications, exported as overlays
        overlays = import ./overlays { inherit inputs outputs; };

        nixosConfigurations = {
          # Desktop
          iapetus = lib.nixosSystem {
            specialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/iapetus/configuration.nix
            ];
          };

          # GE73VR Laptop
          callisto = lib.nixosSystem {
            specialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/callisto/configuration.nix
            ];
          };

          # Server
          sagittarius = lib.nixosSystem {
            specialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/sagittarius/configuration.nix
            ];
          };

          # Voron 2.4r2 Klipper machine
          voron = lib.nixosSystem {
            specialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/voron/configuration.nix
            ];
          };

          # Sunlu S8 Klipper
          sunlu-s8 = lib.nixosSystem {
            specialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/sunlu-s8/configuration.nix
            ];
          };
        };

        darwinConfigurations = {
          "enceladus" = nix-darwin.lib.darwinSystem {
            specialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/enceladus/configuration.nix
            ];
          };
        };

        homeConfigurations = {
          "nregner@iapetus" = home-manager-unstable.lib.homeManagerConfiguration {
            pkgs = nixpkgs-unstable.legacyPackages.x86_64-linux;
            extraSpecialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/iapetus/home.nix
            ];
          };
          "nregner@callisto" = home-manager-unstable.lib.homeManagerConfiguration {
            pkgs = nixpkgs-unstable.legacyPackages.x86_64-linux;
            extraSpecialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/callisto/home.nix
            ];
          };
          "nregner@enceladus" = home-manager-unstable.lib.homeManagerConfiguration {
            pkgs = nixpkgs-unstable.legacyPackages.aarch64-darwin;
            extraSpecialArgs = {
              inherit self inputs outputs;
            };
            modules = [
              ./machines/enceladus/home.nix
            ];
          };
        };

        images = lib.mapAttrs (
          name: nixosConfiguration:
          let
            inherit (nixosConfiguration) config pkgs;
            inherit (config.nixpkgs.hostPlatform) system;
          in
          {
            iso-installer = inputs.nixos-generators.nixosGenerate {
              inherit system;
              specialArgs = {
                inherit self inputs outputs;
              };
              modules = [
                "${nixpkgs}/nixos/modules/installer/cd-dvd/installation-cd-minimal.nix"
                ./modules/nixos/base/nix.nix
                ./modules/nixos/desktop/kanata.nix
                {
                  environment.etc."nixos/flake".source = self.outPath;
                  environment.systemPackages = [
                    # copy system closure so we don't have to download/rebuild on the host
                    # config.system.build.toplevel
                    (pkgs.symlinkJoin {
                      name = "flake-inputs";
                      paths = map (input: "${input}") (builtins.attrValues inputs);
                    })
                    (pkgs.runCommand "install-scripts" { } ''
                      mkdir -p $out/bin
                      cp ${config.system.build.diskoScript} $out/bin/disko
                      cp ${config.system.build.formatScript} $out/bin/disko-format
                      cp ${config.system.build.mountScript} $out/bin/disko-mount
                      cp ${pkgs.writeShellScript "install" ''
                        sudo nixos-install --root /mnt --flake ${self.outPath}#${name}
                      ''} $out/bin/nixos-install-flake
                    '')
                  ];
                  isoImage.squashfsCompression = "zstd -Xcompression-level 1";
                }
              ];
              format = "install-iso";
            };
          }
        ) nixosConfigurations;

        deploy.nodes =
          let
            homeProfiles =
              activate: hostName:
              let
                homeConfiguration = homeConfigurations."nregner@${hostName}" or null;
              in
              if homeConfiguration != null then
                {
                  home = {
                    user = "nregner";
                    path = activate homeConfiguration;
                  };
                }
              else
                { };
            systemProfiles =
              type:
              lib.mapAttrs (
                _name:
                { config, pkgs, ... }@systemConfiguration:
                {
                  hostname = config.networking.hostName;
                  profiles =
                    let
                      # Reuse the flake input's activation lib, but substitute the (cached) nixpkgs
                      # deploy-rs binary for `activate-rs` instead of building the input from source.
                      inputVersion = (lib.importTOML "${deploy-rs}/Cargo.toml").package.version;
                      deployPkgs = pkgs // {
                        deploy-rs.deploy-rs =
                          lib.warnIf (pkgs.deploy-rs.version != inputVersion)
                            "deploy-rs: nixpkgs version (${pkgs.deploy-rs.version}) differs from flake input version (${inputVersion})"
                            pkgs.deploy-rs;
                      };
                      inherit ((deploy-rs.overlays.default deployPkgs pkgs).deploy-rs.lib) activate;
                    in
                    {
                      system = {
                        user = "root";
                        path = activate.${type} systemConfiguration;
                      };
                    }
                    // (homeProfiles activate.home-manager config.networking.hostName);
                }
              );
          in
          systemProfiles "nixos" nixosConfigurations // systemProfiles "darwin" darwinConfigurations;

        hydraJobs =
          let
            mkAggregates = import ./lib/mkAggregates.nix nixpkgs;
          in
          {
            deploy = lib.mapAttrs (
              _name: { profiles, ... }: builtins.mapAttrs (_: { path, ... }: path) profiles
            ) deploy.nodes;

            devShells = mkAggregates "devShells" [
              "aarch64-darwin"
              "x86_64-linux"
            ] outputs.devShells;

            packages = mkAggregates "packages" [
              "aarch64-darwin"
              "aarch64-linux"
              "x86_64-linux"
            ] outputs.legacyPackages;
          };

        templates = builtins.mapAttrs (name: _: {
          description = "Rust nightly";
          path = ./templates + "/${name}";
        }) (builtins.readDir ./templates);
      };
    };
}
