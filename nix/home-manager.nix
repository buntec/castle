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

  rawConfigFile = settingsFormat.generate "castle-config.toml" cfg.settings;

  # castle's config is strict: an unknown key, a wrong type or an invalid value
  # fails the build here instead of every castle command after the switch.
  # `castle config` checks everything but that `[tools]` paths are executable.
  configFile =
    if cfg.package == null then
      rawConfigFile
    else
      pkgs.runCommand "castle-config.toml" { } ''
        HOME=$TMPDIR CASTLE_CONFIG=${rawConfigFile} ${lib.getExe cfg.package} config > /dev/null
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
  options.programs.castle = {
    enable = lib.mkEnableOption "castle, a content-addressed archive for immutable personal files";

    package = lib.mkOption {
      type = with lib.types; nullOr package;
      default = pkgs.castle or (pkgs.callPackage ./package.nix { });
      defaultText = lib.literalExpression "pkgs.castle or ./nix/package.nix";
      example = lib.literalExpression "inputs.castle.packages.\${pkgs.stdenv.hostPlatform.system}.default";
      description = ''
        The castle package to install. Set to `null` to install castle outside
        Home Manager and only manage its config file, which is then not
        checked at build time.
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
        `castle config` at build time: an unknown key or a wrong type fails
        the build. `tools` gets the paths of the packages in
        `programs.castle.tools`; a path set here wins.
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

    programs.castle.settings.tools = lib.mkIf (toolPaths != { }) (
      lib.mapAttrs (_: lib.mkDefault) toolPaths
    );

    xdg.configFile."castle/config.toml".source = configFile;
  };
}
