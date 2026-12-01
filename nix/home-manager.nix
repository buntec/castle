# The flake passes its own packages: `package` defaults to the one built with
# the flake's nixpkgs, whatever nixpkgs the user's configuration has.
{
  packages ? { },
}:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.castle;
  settingsFormat = pkgs.formats.toml { };

  # `[tools]` keys (docs/config.md) and the executables that provide them.
  toolPaths =
    lib.optionalAttrs (cfg.tools.poppler != null) {
      pdftotext = lib.getExe' cfg.tools.poppler "pdftotext";
      pdfinfo = lib.getExe' cfg.tools.poppler "pdfinfo";
      pdftoppm = lib.getExe' cfg.tools.poppler "pdftoppm";
    }
    // lib.optionalAttrs (cfg.tools.djvulibre != null) {
      djvutxt = lib.getExe' cfg.tools.djvulibre "djvutxt";
    }
    // lib.optionalAttrs (cfg.tools.ffmpeg != null) {
      ffprobe = lib.getExe' cfg.tools.ffmpeg "ffprobe";
      ffmpeg = lib.getExe' cfg.tools.ffmpeg "ffmpeg";
    }
    // lib.optionalAttrs (cfg.tools.tesseract != null) {
      tesseract = lib.getExe' cfg.tools.tesseract "tesseract";
    };

  # Merged here rather than assigned to `settings.tools`, which would take
  # priority over a `settings` the user gives with `mkDefault`. A path in
  # `settings.tools` wins; one that is not a table is left for castle to refuse.
  userTools = cfg.settings.tools or { };
  ownTools = if lib.isAttrs userTools then removeAttrs toolPaths (lib.attrNames userTools) else { };
  settings = cfg.settings // lib.optionalAttrs (ownTools != { }) { tools = ownTools // userTools; };

  rawConfigFile = settingsFormat.generate "castle-config.toml" settings;

  # castle's config is strict: an unknown key, a wrong type or an invalid value
  # fails the build here instead of every castle command after the switch.
  # `castle config` checks everything but that `[tools]` paths are executable:
  # the ones from `programs.castle.tools` are checked here (a package without
  # that executable), the user's may be outside the store. Skipped when this
  # machine cannot run castle (cross-compiling).
  canRun = pkgs.stdenv.buildPlatform.canExecute pkgs.stdenv.hostPlatform;
  # The `programs.castle.tools` option each `[tools]` key comes from, so an
  # error names the option the user set.
  toolOptions = {
    pdftotext = "poppler";
    pdfinfo = "poppler";
    pdftoppm = "poppler";
    djvutxt = "djvulibre";
    ffprobe = "ffmpeg";
    ffmpeg = "ffmpeg";
    tesseract = "tesseract";
  };
  checkTool =
    name: path:
    let
      p = lib.escapeShellArg path;
      msg = "programs.castle.tools.${toolOptions.${name}}: no ${name}:";
    in
    ''[ -x ${p} ] || { echo "${msg} "${p}" is not an executable file" >&2; exit 1; }'';
  configFile = pkgs.runCommand "castle-config.toml" { } ''
    ${lib.concatStringsSep "\n" (lib.mapAttrsToList checkTool ownTools)}
    ${lib.optionalString (cfg.package != null && canRun) ''
      HOME=$TMPDIR CASTLE_CONFIG=${rawConfigFile} ${lib.getExe cfg.package} config > /dev/null
    ''}
    cp ${rawConfigFile} $out
  '';

  toolOption =
    name: default: provides:
    lib.mkOption {
      type = with lib.types; nullOr package;
      inherit default;
      defaultText = lib.literalExpression "pkgs.${name}";
      description = ''
        Package providing ${provides}, which castle runs from `[tools]` in its
        config file. Set to `null` to leave ${provides} to the `PATH` (or a
        path in `settings.tools`).
      '';
    };
in
{
  # For error messages, and so that importing both `homeManagerModules.castle`
  # and `.default` declares the options once.
  _file = ./home-manager.nix;
  key = "castle/nix/home-manager.nix";

  options.programs.castle = {
    enable = lib.mkEnableOption "castle, a content-addressed archive for immutable personal files";

    package = lib.mkOption {
      type = with lib.types; nullOr package;
      default =
        packages.${pkgs.stdenv.hostPlatform.system}.default or (pkgs.callPackage ./package.nix { });
      defaultText = lib.literalExpression "inputs.castle.packages.\${pkgs.stdenv.hostPlatform.system}.default";
      example = lib.literalExpression "pkgs.callPackage (inputs.castle + /nix/package.nix) { }";
      description = ''
        The castle package to install: the flake's, built with the nixpkgs in
        its lock file (`inputs.castle.inputs.nixpkgs.follows` builds it with
        yours instead). On a system the flake has no package for, it is
        built from {file}`nix/package.nix` with your nixpkgs. Set to `null`
        to install castle outside Home Manager and only manage its config
        file, which is then not checked at build time.
      '';
    };

    settings = lib.mkOption {
      inherit (settingsFormat) type;
      default = { };
      example = lib.literalExpression ''
        {
          store = "~/archive/castle";
          ocr.languages = [ "deu" "eng" ];
          serve.open_browser = false;
        }
      '';
      description = ''
        castle's `config.toml` (see docs/config.md), written to
        {file}`$XDG_CONFIG_HOME/castle/config.toml`. Checked with
        `castle config` at build time (unless cross-compiling): an unknown key
        or a wrong type fails the build. The file's `tools` also gets the paths
        of the packages in `programs.castle.tools`; a path set here wins.
      '';
    };

    tools = {
      poppler = toolOption "poppler-utils" pkgs.poppler-utils "`pdftotext`, `pdfinfo` and `pdftoppm`";
      djvulibre = toolOption "djvulibre" pkgs.djvulibre "`djvutxt`";
      ffmpeg = toolOption "ffmpeg" pkgs.ffmpeg "`ffprobe` and `ffmpeg`";
      tesseract = toolOption "tesseract" pkgs.tesseract "`tesseract`";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = lib.optional (cfg.package != null) cfg.package;

    xdg.configFile."castle/config.toml".source = configFile;
  };
}
