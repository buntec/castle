{
  lib,
  stdenvNoCC,
  rustPlatform,
  bun,
  nodejs,
  pkg-config,
  sqlite,
}:

let
  fs = lib.fileset;
  root = ../.;
  cargoToml = lib.importTOML ../Cargo.toml;

  # Only what Bun reads to install the packages, so the hash rarely changes.
  frontendSrc = fs.toSource {
    inherit root;
    fileset = fs.unions [
      ../frontend/package.json
      ../frontend/bun.lock
    ];
  };

  frontend = fs.unions [
    ../frontend/src
    ../frontend/index.html
    ../frontend/package.json
    ../frontend/bun.lock
    ../frontend/vite.config.ts
    ../frontend/tsconfig.json
  ];

  # The web UI's npm packages, fetched by Bun. A fixed-output derivation:
  # update `outputHash` when frontend/bun.lock changes (docs/install.md).
  # `--os`/`--cpu`/`--libc` fetch every platform's native packages, so the
  # hash is the same on every system.
  nodeModules = stdenvNoCC.mkDerivation {
    pname = "castle-frontend-node-modules";
    version = cargoToml.package.version;
    src = frontendSrc;
    nativeBuildInputs = [ bun ];
    dontConfigure = true;
    dontFixup = true;
    buildPhase = ''
      runHook preBuild
      cd frontend
      export HOME=$TMPDIR
      bun install --frozen-lockfile --ignore-scripts --no-progress \
        --backend=copyfile --os='*' --cpu='*' --libc='*'
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      rm -rf node_modules/.cache
      mv node_modules $out
      runHook postInstall
    '';
    outputHashMode = "recursive";
    outputHashAlgo = "sha256";
    outputHash = "sha256-MO6idAoHlcpkHrJt09leWbq0paoSgne7GU9GWdcYyPY=";
  };
in
rustPlatform.buildRustPackage {
  pname = "castle";
  version = cargoToml.package.version;

  src = fs.toSource {
    inherit root;
    fileset = fs.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../build.rs
      ../src
      ../data
      frontend
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # build.rs builds the web UI with Bun from these packages. Their scripts
  # run on Node (`#!/usr/bin/env node`, which patchShebangs points at it).
  nativeBuildInputs = [
    bun
    nodejs
    pkg-config
  ];
  # nixpkgs' Rust builds link system libraries instead of bundled ones:
  # rusqlite uses nixpkgs' SQLite (built with FTS5) here.
  buildInputs = [ sqlite ];
  preBuild = ''
    cp -r ${nodeModules} frontend/node_modules
    chmod -R u+w frontend/node_modules
    patchShebangs frontend/node_modules
    export HOME=$TMPDIR
  '';

  # The tests run in CI (`cargo test`); skip them here.
  doCheck = false;

  passthru = { inherit nodeModules; };

  meta = {
    inherit (cargoToml.package) description;
    homepage = cargoToml.package.repository;
    license = lib.licenses.mit;
    mainProgram = "castle";
  };
}
