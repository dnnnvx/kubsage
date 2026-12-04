{
  inputs.flake-utils.url = "github:numtide/flake-utils";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.rust-overlay = {
    url = "github:oxalica/rust-overlay";
    inputs.nixpkgs.follows = "nixpkgs";
  };
  inputs.crane.url = "github:ipetkov/crane";
  inputs.nix2container = {
    url = "github:nlewo/nix2container";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = {
    self,
    nixpkgs,
    flake-utils,
    rust-overlay,
    crane,
    nix2container,
  }:
    flake-utils.lib.eachSystem ["x86_64-linux" "aarch64-linux" "aarch64-darwin"] (
      system: let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [(import rust-overlay)];
        };
        # The rustup channel, without clippy/rust-analyzer/rust-src: the build only needs rustc + cargo
        channel = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain.channel;
        craneLib = (crane.mkLib pkgs).overrideToolchain (p:
          p.rust-bin.fromRustupToolchain {
            inherit channel;
            profile = "minimal";
          });
        commonArgs = {
          # Cargo.toml, Cargo.lock and *.rs only, so eval or docs edits don't rebuild
          src = craneLib.cleanCargoSource ./.;
          strictDeps = true;
          # The tests read eval/ and tests/fixtures/, which the cleaned source leaves out; they run
          # locally with cargo test
          doCheck = false;
          # Only the server: the eval and dev tools stay out of the image
          cargoExtraArgs = "--locked --bin kubsage";
          # The CI build pod has 3Gi
          CARGO_BUILD_JOBS = "2";
        };
        # Dependencies in their own derivation, so source changes don't rebuild them (once cached)
        cargoArtifacts = craneLib.buildDepsOnly commonArgs;
        kubsage = craneLib.buildPackage (commonArgs // {inherit cargoArtifacts;});

        # Hybrid search's embedding model, pinned to a commit and checked by hash like
        # scripts/fetch-models.sh, so the image can't pick up a changed or tampered file
        potionFile = name: sha256:
          pkgs.fetchurl {
            url = "https://huggingface.co/minishlab/potion-base-8M/resolve/bf8b056651a2c21b8d2565580b8569da283cab23/${name}";
            inherit sha256;
          };
        potion = pkgs.linkFarm "potion-base-8M" [
          {
            name = "config.json";
            path = potionFile "config.json" "2a6ac0e9aaa356a68a5688070db78fc3a464fefe85d2f06a1905ce3718687553";
          }
          {
            name = "tokenizer.json";
            path = potionFile "tokenizer.json" "e67e803f624fb4d67dea1c730d06e1067e1b14d830e2c2202569e3ef0f70bb50";
          }
          {
            name = "model.safetensors";
            path = potionFile "model.safetensors" "f65d0f325faadc1e121c319e2faa41170d3fa07d8c89abd48ca5358d9a223de2";
          }
        ];
      in {
        packages =
          {
            default = kubsage;
            inherit potion;
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            image = nix2container.packages.${system}.nix2container.buildImage {
              name = "kubsage";
              # Separate layers per store path (glibc, model, kubsage, …)
              maxLayers = 100;
              config = {
                Entrypoint = ["${kubsage}/bin/kubsage"];
                Env = ["KUBSAGE_POTION=${potion}"];
                User = "65532:65532";
                # Commit date (git+file flake source); infra's release-image never moves a tag back to an older one
                Labels."ci.casasulgorgo.net/commit-timestamp" = toString self.lastModified;
              };
            };
          };
      }
    );
}
