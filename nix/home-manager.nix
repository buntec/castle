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
    }
    // lib.optionalAttrs (cfg.tools.libarchive != null) {
      bsdtar = lib.getExe' cfg.tools.libarchive "bsdtar";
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
    bsdtar = "libarchive";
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

  svc = cfg.service;
  # Without a package, only the assertion below: not an error from
  # `lib.getExe null` wherever the unit is evaluated first.
  runService = svc.enable && cfg.package != null;
  inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux;

  # As `castle service` (src/service.rs) runs it, but from the Nix store, with
  # the config file Home Manager writes: a new castle or config changes the
  # unit, and Home Manager restarts the service.
  serviceArgs = [
    (lib.getExe cfg.package)
    "--config"
    "${configFile}"
    "serve"
    "--service"
  ]
  ++ lib.optional svc.tailscale "--tailscale";

  # The XDG directories castle looks in, as your session has them: Home
  # Manager exports them only with `xdg.enable`. Otherwise castle's defaults,
  # which are also Home Manager's.
  xdgVars = [
    "XDG_CONFIG_HOME"
    "XDG_DATA_HOME"
    "XDG_STATE_HOME"
  ];
  xdgEnvironment = lib.optionalAttrs config.xdg.enable {
    XDG_CONFIG_HOME = config.xdg.configHome;
    XDG_DATA_HOME = config.xdg.dataHome;
    XDG_STATE_HOME = config.xdg.stateHome;
  };

  # `castle service install` keeps `PATH` and the XDG directories castle looks
  # in. `CASTLE_SERVICE_MANAGER` tells it to leave this service alone.
  serviceEnvironment = {
    PATH = lib.concatStringsSep ":" (
      lib.optional isLinux "/run/wrappers/bin"
      ++ [
        "${config.home.profileDirectory}/bin"
        "/etc/profiles/per-user/${config.home.username}/bin"
        "/run/current-system/sw/bin"
        "/nix/var/nix/profiles/default/bin"
        # As `brew shellenv` orders them on Apple silicon.
        "/opt/homebrew/bin"
        "/usr/local/bin"
        "/usr/bin"
        "/bin"
        "/usr/sbin"
        "/sbin"
      ]
    );
  }
  // xdgEnvironment
  // svc.environment
  // {
    CASTLE_SERVICE_MANAGER = "home-manager";
  };

  # Seconds a stopping service gets before it is killed: `EXIT_TIMEOUT_SECS`.
  exitTimeout = 45;
  logDir = "${config.home.homeDirectory}/Library/Logs/castle";

  # systemd's quoting: double quotes with C escapes, `%` (specifiers) doubled,
  # and `$` too in a command's arguments (`systemd_quote` in src/service.rs).
  systemdQuote =
    dollars: s:
    let
      escaped = lib.replaceStrings [ "\\" "\"" "%" "\n" ] [ "\\\\" "\\\"" "%%" "\\n" ] s;
    in
    ''"${if dollars then lib.replaceStrings [ "$" ] [ "$$" ] escaped else escaped}"'';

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
      libarchive = toolOption "libarchive" pkgs.libarchive "`bsdtar`";
    };

    service = {
      enable = lib.mkEnableOption ''
        `castle serve` in the background, started at login: the launchd agent
        `com.castle.serve` (macOS) or systemd user unit `castle-serve.service`
        (Linux) that `castle service install` would install. `castle service
        open`, `status` and `restart` work with it; `install` and `uninstall`
        leave it alone'';

      tailscale = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Serve the web UI on the tailnet too (`castle serve --tailscale`), for
          the service only. `false` leaves it to `settings.serve.tailscale`.
          Requires the `tailscale` CLI, MagicDNS and HTTPS certificates for
          the tailnet.
        '';
      };

      environment = lib.mkOption {
        type = with lib.types; attrsOf str;
        default = { };
        example = {
          PATH = "/opt/tools/bin:/usr/bin:/bin";
        };
        description = ''
          Environment variables for the service. `PATH` (Home Manager's
          profile, then the system's) is set and can be overridden here. So
          are `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME`, from
          Home Manager's `xdg`, but only with `xdg.enable`, which exports them
          to your session too. Repeat here any of them you export yourself
          (say in {file}`.zshrc`), and `CASTLE_STORE`: the service must use
          the same ones as `castle service open` and the other commands.
        '';
      };
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        home.packages = lib.optional (cfg.package != null) cfg.package;

        xdg.configFile."castle/config.toml".source = configFile;
      }

      (lib.mkIf svc.enable {
        assertions = [
          {
            assertion = cfg.package != null;
            message = "programs.castle.service needs programs.castle.package (not null)";
          }
          {
            assertion = isDarwin || isLinux;
            message = "programs.castle.service is supported only on macOS and Linux";
          }
        ];

        # Like `castle service install` (src/service.rs): started at load,
        # again after a failure at most once a minute, not after a clean exit.
        launchd.agents.castle-serve = lib.mkIf (runService && isDarwin) {
          enable = true;
          config = {
            # Also the plist's name, so `castle service` finds it.
            Label = "com.castle.serve";
            ProgramArguments = serviceArgs;
            EnvironmentVariables = serviceEnvironment;
            RunAtLoad = true;
            KeepAlive.SuccessfulExit = false;
            ThrottleInterval = 60;
            ExitTimeOut = exitTimeout;
            StandardOutPath = "${logDir}/serve.log";
            StandardErrorPath = "${logDir}/serve.log";
          };
        };

        # launchd does not create the log's directory.
        home.activation.castleServeLogs = lib.mkIf (runService && isDarwin) (
          lib.hm.dag.entryBetween [ "setupLaunchAgents" ] [ "writeBoundary" ] ''
            run mkdir -p ${lib.escapeShellArg logDir}
          ''
        );

        # Started again after a failure, giving up after 5 within 5 minutes.
        systemd.user.services.castle-serve = lib.mkIf (runService && isLinux) {
          Unit = {
            Description = "castle web UI (castle serve)";
            StartLimitIntervalSec = 300;
            StartLimitBurst = 5;
          };
          Service = {
            ExecStart = lib.concatStringsSep " " (
              [ (systemdQuote false (lib.head serviceArgs)) ] ++ map (systemdQuote true) (lib.tail serviceArgs)
            );
            Environment = lib.mapAttrsToList (k: v: systemdQuote false "${k}=${v}") serviceEnvironment;
            # Not from the user manager's environment (environment.d) either,
            # as `castle service install` does.
            UnsetEnvironment = lib.filter (v: !(serviceEnvironment ? ${v})) xdgVars;
            Restart = "on-failure";
            RestartSec = 10;
            TimeoutStopSec = exitTimeout;
          };
          Install.WantedBy = [ "default.target" ];
        };
      })
    ]
  );
}
