{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = {nixpkgs, ...}: let
    system = "x86_64-linux";
    pkgs = import nixpkgs {inherit system;};
  in {
    devShells.${system}.default = pkgs.mkShell {
      nativeBuildInputs = with pkgs; [
        pkg-config
      ];
      buildInputs = with pkgs; [
        wayland
        libglvnd
        libxkbcommon
      ];
      packages = with pkgs; [
        rustc
        cargo
        clippy
        rustfmt
      ];
      # libEGL.so.1 (glvnd) and libxkbcommon.so.0 are dlopen'ed at runtime, so they must be on the library path.
      # glvnd then loads the vendor driver (mesa/nvidia) from /run/opengl-driver.
      LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (with pkgs; [wayland libglvnd libxkbcommon]);
    };
  };
}
