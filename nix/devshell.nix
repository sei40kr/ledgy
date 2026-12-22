{ inputs, pkgs, ... }:
let
  pre-commit-check = import ./checks/pre-commit-check.nix { inherit inputs pkgs; };
in
pkgs.mkShell {
  packages = with pkgs; [
    cargo
    rustc
    clippy
    rustfmt
    cargo-lambda
    terraform
  ];

  shellHook = ''
    ${pre-commit-check.shellHook}
  '';
}
