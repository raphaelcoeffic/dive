{
  description = "{{ description }}";
  inputs = {
    # channel tarball rather than github:, which resolves the branch through
    # GitHub's API and hits its rate limit for unauthenticated requests
    nixpkgs.url = "https://channels.nixos.org/nixos-{{ version }}/nixexprs.tar.xz";
  };

  outputs =
    { self, nixpkgs }:
      let
        forAllSystems = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ];
      in {
        packages = forAllSystems (system:
          let pkgs = import nixpkgs { inherit system; };
          in with pkgs; {
            default = pkgs.buildEnv {
              name = "{{ name }}";
              paths = with pkgs; [ {{ packages }} ];
            };
          }
        );
      };
}
