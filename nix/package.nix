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

  # What build.rs builds the web UI from: keep in step with its list, which
  # it checks is all there.
  frontend = fs.unions [
    ../frontend/src
    ../frontend/index.html
    ../frontend/public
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
    # No version: a Rust-only release must not re-fetch the packages.
    name = "castle-frontend-node-modules";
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
    outputHash = "sha256-sUDLk3yvkRl6Hip8EBjtpD38QzQr/CZFN7ChvyG4zTA=";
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
      ../skills/castle/SKILL.md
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

  # The tests run in CI (`cargo test`); skip them here. Instead check the
  # installed binary works with nixpkgs' SQLite (FTS5, secure-delete).
  doCheck = false;
  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    export CASTLE_STORE=$TMPDIR/store
    export CASTLE_CONFIG=/dev/null
    mkdir $TMPDIR/in
    echo "a made-up lease agreement" > $TMPDIR/in/note.txt
    $out/bin/castle --version
    $out/bin/castle ingest $TMPDIR/in
    hash=$($out/bin/castle find lease --hashes)
    [ -n "$hash" ]
    $out/bin/castle verify --full
    $out/bin/castle remove --yes "$hash"
    [ -z "$($out/bin/castle find lease --hashes)" ]
    $out/bin/castle verify
    runHook postInstallCheck
  '';

  passthru = { inherit nodeModules; };

  meta = {
    inherit (cargoToml.package) description;
    homepage = cargoToml.package.repository;
    license = lib.licenses.mit;
    mainProgram = "castle";
  };
}
