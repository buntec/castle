# Checks the Home Manager module without Home Manager: evaluates it with
# stand-ins for the Home Manager options it reads and sets, and builds the
# config files it writes (which runs `castle config` and checks the tools'
# paths). The service is evaluated for macOS and Linux on any system.
{
  lib,
  pkgs,
  module,
}:

let
  # Home Manager's `lib.hm.dag`, as far as the module uses it.
  hmLib = lib.extend (
    _: _: {
      hm.dag.entryBetween = before: after: data: { inherit before after data; };
    }
  );

  # `pkgs` as on another platform: only what the module asks it.
  onPlatform =
    platform:
    pkgs
    // {
      stdenv = pkgs.stdenv // {
        hostPlatform = pkgs.stdenv.hostPlatform // {
          isDarwin = platform == "darwin";
          isLinux = platform == "linux";
        };
      };
    };

  evalOn =
    pkgs: modules:
    (hmLib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        {
          options =
            let
              stub = type: default: lib.mkOption { inherit type default; };
              str = default: stub lib.types.str default;
              attrs = stub (with lib.types; attrsOf anything) { };
            in
            {
              home.packages = lib.mkOption { type = with lib.types; listOf package; };
              home.homeDirectory = str "/home/a";
              home.profileDirectory = str "/home/a/.nix-profile";
              home.username = str "a";
              home.activation = attrs;
              xdg.configFile = lib.mkOption {
                type = with lib.types; attrsOf (attrsOf anything);
              };
              xdg.enable = stub lib.types.bool false;
              xdg.configHome = str "/home/a/.config";
              xdg.dataHome = str "/home/a/.local/share";
              xdg.stateHome = str "/home/a/.local/state";
              assertions = stub (with lib.types; listOf (attrsOf anything)) [ ];
              launchd.agents = attrs;
              systemd.user.services = attrs;
            };
        }
      ]
      ++ modules;
    }).config;
  eval = evalOn pkgs;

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

  # The service, on each platform.
  serviceOn =
    platform: extra:
    evalOn (onPlatform platform) [
      module
      {
        programs.castle = lib.recursiveUpdate {
          enable = true;
          service.enable = true;
        } extra;
      }
    ];
  darwin = serviceOn "darwin" { };
  linux = serviceOn "linux" { };
  agent = darwin.launchd.agents.castle-serve;
  unit = linux.systemd.user.services.castle-serve;
  tailnet = serviceOn "darwin" {
    service.tailscale = true;
    service.environment.PATH = "/opt/bin";
  };
  # With `xdg.enable`, Home Manager's directories, as the session has them.
  xdgOn =
    platform:
    evalOn (onPlatform platform) [
      module
      {
        programs.castle = {
          enable = true;
          service.enable = true;
        };
        xdg.enable = true;
        xdg.stateHome = "/home/a/state";
      }
    ];
  xdgDarwin = (xdgOn "darwin").launchd.agents.castle-serve.config.EnvironmentVariables;
  xdgLinux = (xdgOn "linux").systemd.user.services.castle-serve.Service;
  # One exported in .zshrc, repeated in `service.environment`.
  ownXdg =
    (serviceOn "linux" { service.environment.XDG_DATA_HOME = "/home/a/data"; })
    .systemd.user.services.castle-serve.Service;
  noPackage = serviceOn "linux" { package = null; };
  noPackageDarwin = serviceOn "darwin" { package = null; };
  configPath = "${darwin.xdg.configFile."castle/config.toml".source}";

  # What the module's systemd unit and plist look like on disk, roughly as
  # Home Manager writes them.
  unitFile = pkgs.writeText "castle-serve.service" (
    lib.generators.toINI { listsAsDuplicateKeys = true; } unit
  );
  plistFile = pkgs.writeText "com.castle.serve.plist" (
    lib.generators.toPlist { escape = true; } agent.config
  );

  # Failures of what can be checked during evaluation.
  expect = cond: msg: lib.optional (!cond) msg;
  failures =
    expect (
      (eval [
        { programs.castle.enable = true; }
        module
      ]).launchd.agents == { }
    ) "service on by default"
    ++ expect (darwin.systemd.user.services == { }) "a systemd unit on macOS"
    ++ expect (linux.launchd.agents == { }) "a launchd agent on Linux"
    ++ expect (agent.config.Label == "com.castle.serve") "launchd label"
    ++ expect (
      agent.config.ProgramArguments == [
        (lib.getExe darwin.programs.castle.package)
        "--config"
        configPath
        "serve"
        "--service"
      ]
    ) "launchd arguments"
    ++ expect (agent.config.KeepAlive == { SuccessfulExit = false; }) "launchd restart policy"
    ++ expect (agent.config.ThrottleInterval == 60) "launchd throttle"
    ++ expect (agent.config.ExitTimeOut == 45) "launchd stop timeout"
    ++ expect (agent.config.StandardErrorPath == "/home/a/Library/Logs/castle/serve.log") "launchd log"
    ++ expect (
      agent.config.EnvironmentVariables.CASTLE_SERVICE_MANAGER == "home-manager"
    ) "no marker for `castle service`"
    ++ expect (
      !lib.any (v: agent.config.EnvironmentVariables ? ${v}) [
        "XDG_CONFIG_HOME"
        "XDG_DATA_HOME"
        "XDG_STATE_HOME"
      ]
    ) "XDG_* without xdg.enable"
    ++ expect (
      unit.Service.UnsetEnvironment == [
        "XDG_CONFIG_HOME"
        "XDG_DATA_HOME"
        "XDG_STATE_HOME"
      ]
    ) "XDG_* not unset in the systemd unit"
    ++ expect (
      xdgDarwin.XDG_STATE_HOME == "/home/a/state" && xdgDarwin.XDG_CONFIG_HOME == "/home/a/.config"
    ) "no XDG_* with xdg.enable"
    ++ expect (
      lib.elem ''"XDG_STATE_HOME=/home/a/state"'' xdgLinux.Environment && xdgLinux.UnsetEnvironment == [ ]
    ) "no XDG_* in the systemd unit with xdg.enable"
    ++ expect (
      lib.elem ''"XDG_DATA_HOME=/home/a/data"'' ownXdg.Environment
      &&
        ownXdg.UnsetEnvironment == [
          "XDG_CONFIG_HOME"
          "XDG_STATE_HOME"
        ]
    ) "XDG_* from service.environment"
    ++ expect (darwin.home.activation ? castleServeLogs) "log directory not created"
    ++ expect (!(linux.home.activation ? castleServeLogs)) "log directory created on Linux"
    ++ expect (
      lib.last tailnet.launchd.agents.castle-serve.config.ProgramArguments == "--tailscale"
    ) "service.tailscale"
    ++ expect (
      tailnet.launchd.agents.castle-serve.config.EnvironmentVariables.PATH == "/opt/bin"
    ) "service.environment does not win"
    ++ expect (lib.all (a: a.assertion) linux.assertions) "an assertion fails with a package"
    ++ expect (!lib.all (a: a.assertion) noPackage.assertions) "no assertion for package = null"
    # Its units evaluate, to nothing, rather than fail before the assertion.
    ++ expect (
      noPackage.systemd.user.services == { }
      && noPackageDarwin.launchd.agents == { }
      && noPackageDarwin.home.activation == { }
    ) "a service without a package"
    ++ expect (lib.hasInfix "/opt/homebrew/bin:/usr/local/bin" agent.config.EnvironmentVariables.PATH) "PATH: /usr/local/bin before /opt/homebrew/bin"
    ++ expect (
      unit.Service.Restart == "on-failure" && unit.Service.RestartSec == 10
    ) "systemd restart policy"
    ++ expect (unit.Service.TimeoutStopSec == 45) "systemd stop timeout"
    ++ expect (
      unit.Unit.StartLimitBurst == 5 && unit.Unit.StartLimitIntervalSec == 300
    ) "systemd start limit"
    ++ expect (unit.Install.WantedBy == [ "default.target" ]) "systemd WantedBy";
in
assert lib.assertMsg (failures == [ ]) "home-manager-check: ${lib.concatStringsSep ", " failures}";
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
    grep -q '^bsdtar = "/nix/store/' ${defaults} || fail "no bsdtar by default"
    grep -q '^store = "~/archive/castle"$' ${overridden} || fail "mkDefault settings lost"
    grep -q '^ffmpeg = "/opt/bin/ffmpeg"$' ${overridden} || fail "settings.tools path does not win"
    grep -q '^ffprobe = "/nix/store/' ${overridden} || fail "a tool lost by a settings.tools override"
    if grep -q djvutxt ${overridden}; then fail "a null tool is in [tools]"; fi
    grep -q 'serve.prot: unknown key' $typo/testBuildFailure.log || fail "a typo builds"
    grep -qxF 'ExecStart="${lib.getExe linux.programs.castle.package}" "--config" "${configPath}" "serve" "--service"' \
      ${unitFile} || fail "systemd ExecStart"
    grep -qxF 'Environment="CASTLE_SERVICE_MANAGER=home-manager"' ${unitFile} \
      || fail "no marker in the systemd unit"
    grep -qxF 'UnsetEnvironment=XDG_STATE_HOME' ${unitFile} \
      || fail "XDG_STATE_HOME not unset in the systemd unit"
    grep -q '<key>CASTLE_SERVICE_MANAGER</key>' ${plistFile} || fail "no marker in the plist"
    grep -q 'programs.castle.tools.poppler: no pdf[a-z]*: .* is not an executable file' \
      $wrongTool/testBuildFailure.log \
      || fail "a missing tool executable builds"
    touch $out
  ''
