{
  description = "Daemon that caches shell environment state for instant prompt rendering";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
      in
      {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "beachcomber";
          version = "0.15.0";

          src = ../..;

          cargoLock = {
            lockFile = ../../Cargo.lock;
          };

          nativeBuildInputs = [ pkgs.pkg-config ];

          cargoBuildFlags = [ "-p" "beachcomber" "-p" "comb-ditty" "-p" "libbeachcomber-ffi" ];

          postInstall = ''
            mkdir -p "$out/lib" "$out/include"
            for lib in target/*/release/libbeachcomber.${pkgs.stdenv.hostPlatform.extensions.sharedLibrary} target/release/libbeachcomber.${pkgs.stdenv.hostPlatform.extensions.sharedLibrary}; do
              if [ -f "$lib" ]; then
                cp "$lib" "$out/lib/"
                break
              fi
            done
            cp libbeachcomber-ffi/include/beachcomber.h "$out/include/"
          '';

          meta = with pkgs.lib; {
            description = "Daemon that caches shell environment state for instant prompt rendering";
            homepage = "https://beachcomber.sh";
            license = licenses.mit;
            mainProgram = "comb";
          };
        };
      });
}
