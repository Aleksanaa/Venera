{
  description = "Venera: Direct3D, Vulkan and OpenGL for Windows guests on QEMU + Venus";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      mingw = pkgs.pkgsCross.mingwW64;
      mcfg = mingw.windows.mcfgthreads;
      # The 32-bit UMDs and Mesa drivers, for 32-bit processes (the *Wow entries in pkg/venera.inf).
      mingw32 = pkgs.pkgsCross.mingw32;
      mcfg32 = mingw32.windows.mcfgthreads;
      # vkd3d-proton generates its D3D12 headers from IDL with widl. nixpkgs ships widl only with Wine: expose just
      # that binary, so wine itself stays off PATH.
      widl = pkgs.runCommand "widl" { } ''
        mkdir -p $out/bin
        ln -s ${pkgs.wine64Packages.minimal}/bin/widl $out/bin/widl
      '';
    in {
      packages.${system}.venera-debug-host = pkgs.callPackage ./debug-channel/package.nix { };

      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          cmake ninja pkg-config nlohmann_json
          # Host Rust tools with standard libraries for Linux and Windows GNU.
          cargo mingw.buildPackages.rustc
          nodejs_22 yarn-berry
          unzip osslsigncode wimlib curl openssl
          # Mesa (icd/build.sh): meson and its Python code generators.
          meson bison flex
          (python3.withPackages (p: [ p.mako p.pyyaml p.packaging p.jsonschema ]))
          # vkd3d-proton (third_party/vkd3d-proton): IDL headers and its internal GLSL shaders.
          widl glslang
          mingw.buildPackages.gcc
          mingw.buildPackages.binutils
          mingw32.buildPackages.gcc
          mingw32.buildPackages.binutils
          # Wraps the MinGW compilers when on PATH (icd/build.sh, CMakeLists.txt, cmake/meson.cmake).
          ccache
          # Builds the standalone MSI (wixl, msiinfo, msibuild) and the installer ISO.
          msitools xorriso
          # Compiles the setup wizard and renders its artwork.
          nsis librsvg imagemagick
        ];

        # Every store path has the same mtime, so ccache's default check would miss a compiler update: hash the
        # compiler (the wrapper script, which names the GCC it runs) instead.
        CCACHE_COMPILERCHECK = "content";

        # Read by cmake/mingw-w64*.cmake and icd/build.sh: GCC from nixpkgs uses the mcfgthread model,
        # whose headers and static library live outside the wrapper's default paths.
        VENERA_MINGW_MCFG_INCLUDE = "${mcfg.dev}/include";
        VENERA_MINGW_MCFG_LIB = "${mcfg}/lib";
        VENERA_MINGW32_MCFG_INCLUDE = "${mcfg32.dev}/include";
        VENERA_MINGW32_MCFG_LIB = "${mcfg32}/lib";

        CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "${mingw.buildPackages.gcc}/bin/x86_64-w64-mingw32-gcc";
        CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = "-L native=${mingw.windows.pthreads}/lib";

        # Read by cmake/clang-cl-kmd.cmake. Not on PATH: unwrapped clang would shadow the host cc/cpp.
        VENERA_CLANG_CL = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang-cl";
        VENERA_LLD_LINK = "${pkgs.lld}/bin/lld-link";
        VENERA_LLVM_RC = "${pkgs.llvmPackages.llvm}/bin/llvm-rc";
        VENERA_LLVM_LIB = "${pkgs.llvmPackages.llvm}/bin/llvm-lib";
      };
    };
}
