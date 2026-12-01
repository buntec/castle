# Checks the Home Manager module without Home Manager: evaluates it with
# stand-ins for the two Home Manager options it sets, and builds the config
# files it writes (which runs `castle config` and checks the tools' paths).
{
  lib,
  pkgs,
  module,
}:

let
  eval =
    modules:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        {
          options.home.packages = lib.mkOption { type = with lib.types; listOf package; };
          options.xdg.configFile = lib.mkOption {
            type = with lib.types; attrsOf (attrsOf anything);
          };
        }
      ]
      ++ modules;
    }).config;

  configFile = modules: (eval modules).xdg.configFile."castle/config.toml".source;

  defaults = configFile [
    module
    # Imported twice, as `homeManagerModules.castle` and `.default`.
    module
    { programs.castle.enable = true; }
  ];

  # `mkDefault` settings survive the module's `[tools]`; a path in
  # `settings.tools` wins; a `null` tool is left out.
  overridden = configFile [
    module
    {
      programs.castle = {
        enable = true;
        settings = lib.mkDefault {
          store = "~/archive/castle";
          tools.ffmpeg = "/opt/bin/ffmpeg";
        };
        tools.djvulibre = null;
      };
    }
  ];

  # A typo, and a package without the tool's executable, fail the build.
  typo = configFile [
    module
    {
      programs.castle = {
        enable = true;
        settings.serve.prot = 8080;
      };
    }
  ];
  wrongTool = configFile [
    module
    {
      programs.castle = {
        enable = true;
        tools.poppler = pkgs.hello;
      };
    }
  ];

  installed =
    (eval [
      module
      { programs.castle.enable = true; }
    ]).home.packages;
in
pkgs.runCommand "castle-home-manager-check"
  {
    typo = pkgs.testers.testBuildFailure typo;
    wrongTool = pkgs.testers.testBuildFailure wrongTool;
  }
  ''
    fail() { echo "home-manager-check: $*" >&2; exit 1; }
    [ ${toString (lib.length installed)} = 1 ] || fail "installs more than castle"
    [ -x ${lib.getExe (lib.head installed)} ] || fail "castle not installed"
    grep -q '^pdftotext = "/nix/store/' ${defaults} || fail "no pdftotext by default"
    grep -q '^djvutxt = "/nix/store/' ${defaults} || fail "no djvutxt by default"
    grep -q '^store = "~/archive/castle"$' ${overridden} || fail "mkDefault settings lost"
    grep -q '^ffmpeg = "/opt/bin/ffmpeg"$' ${overridden} || fail "settings.tools path does not win"
    grep -q '^ffprobe = "/nix/store/' ${overridden} || fail "a tool lost by a settings.tools override"
    if grep -q djvutxt ${overridden}; then fail "a null tool is in [tools]"; fi
    grep -q 'serve.prot: unknown key' $typo/testBuildFailure.log || fail "a typo builds"
    grep -q 'programs.castle.tools.poppler: no pdf[a-z]*: .* is not an executable file' \
      $wrongTool/testBuildFailure.log \
      || fail "a missing tool executable builds"
    touch $out
  ''
