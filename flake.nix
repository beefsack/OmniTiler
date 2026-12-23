{
  description = "OmniTiler packages";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/54ba4bcec4043e72a4006d825e0d7aff5562008f";

  outputs = { self, nixpkgs }:
    let
      systems = [
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      # Single source of truth: [workspace.package] version in the root
      # Cargo.toml, rewritten by packaging/bump-version.sh. Flakes only
      # see git-tracked files and Cargo.toml is tracked, so evals and
      # builds pick up the committed version.
      omnitilerVersion =
        let
          cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
        in
        cargoToml.workspace.package.version;

      kwinScriptSource = pkgs: pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = pkgs.lib.fileset.unions [
          # License notices travel with the sources.
          ./LICENSE
          ./LICENSES
          ./kwin/metadata.json
          ./kwin/package.json
          ./kwin/package-lock.json
          ./kwin/src
          ./kwin/contents/config/main.xml
          ./kwin/contents/ui/config.ui
          ./ts/world-client
        ];
      };

      traySource = pkgs: pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = pkgs.lib.fileset.unions [
          ./LICENSE
          ./LICENSES
          # Generated union third-party notice (all shipping Rust roots).
          ./THIRD-PARTY-NOTICES
          ./Cargo.toml
          ./Cargo.lock
          ./crates
          ./test-fixtures
          # Whole directory: crates embed several rasters at compile time.
          ./assets/icons
          # Settings and broker tests read the shipped GNOME schema.
          ./gnome/schemas
          # KDE settings exporter drift tests compare these.
          ./kwin/contents/config/main.xml
          ./kwin/native-effect/activeborderconfig.kcfg
          ./kwin/native-effect/generated/kde_settings_descriptors.h
          ./kwin/native-effect/unifiedsettings.ui
          ./packaging/desktop/com.omnitiler.Settings.desktop
          ./home-manager-module.nix
        ];
      };

      plannerDbusServiceSource = pkgs: pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = ./nix/com.omnitiler.Planner.service;
      };

      # Shared hicolor icon delivery: every package shipping KDE metadata
      # with KPlugin Icon "omnitiler" (script, core, native effect, and
      # both KCMs) links the same store source, so each resolves standalone
      # and co-installation shares one identical target.
      hicolorIconLink = ''
        mkdir -p "$out/share/icons/hicolor/scalable/apps"
        ln -s ${./assets/icons/omnitiler.svg} "$out/share/icons/hicolor/scalable/apps/omnitiler.svg"
      '';

      nativeEffectSource = pkgs: pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = pkgs.lib.fileset.unions [
          # First-party license notices travel with the native sources.
          ./LICENSE
          ./LICENSES
          # Complete native-effect subtree for BUILD_TESTING (effect, KCM,
          # all test sources, validators, headers) plus the script metadata
          # referenced by discovery validation. Individual file lists drift;
          # the subtree keeps the fileset exact.
          ./kwin/native-effect
          ./kwin/metadata.json
          # Shared Stage 5 recorded fixtures: the recovery regression test
          # reads these at test time (baked fixture dir, source tree
          # locally and Nix source store here).
          ./test-fixtures/stage5
          # Stage 5 v2 dispatch siblings: native recovery now consumes the
          # genuine v2 dispatch files alongside the shared stage5 tree.
          # No other test-fixtures enter the effect source.
          ./test-fixtures/stage5-v2
          # The native CMake build compiles no Rust: workspace manifests,
          # crates and the generated notice union stay out of this fileset.
        ];
      };

      mkNativeEffect =
        { pkgs
        , kwin ? pkgs.kdePackages.kwin
        , withTests ? false
        , withSanitizers ? false
        }:
        let
          kde = pkgs.kdePackages;
          kwinDev = kwin.dev;
        in
        pkgs.stdenv.mkDerivation {
          pname = "omnitiler-native-effect";
          version = omnitilerVersion;
          meta.license = pkgs.lib.licenses.gpl2Plus;
          src = nativeEffectSource pkgs;
          sourceRoot = "source/kwin/native-effect";

          nativeBuildInputs = [
            pkgs.cmake
            pkgs.ninja
            pkgs.pkg-config
            kde.extra-cmake-modules
          ];
          buildInputs = [
            kwin
            kwinDev
            pkgs.qt6Packages.qtbase
            kde.kcolorscheme
            kde.kconfig
            kde.kcoreaddons
            kde.kcmutils
            kde.ki18n
            kde.kwidgetsaddons
          ];
          dontWrapQtApps = true;

          cmakeFlags = [
            "-DBUILD_TESTING=${if withTests then "ON" else "OFF"}"
            "-DOMNITILER_BUILD_EFFECT=ON"
            # withTests builds the original full tree (settings ON); the
            # shipping derivation stays effect-only (settings OFF).
            "-DOMNITILER_BUILD_SETTINGS=${if withTests then "ON" else "OFF"}"
            "-DKDE_INSTALL_PLUGINDIR=lib/qt-6/plugins"
            "-DKWin_DIR=${kwinDev}/lib/cmake/KWin"
          ] ++ pkgs.lib.optional withSanitizers "-DOMNITILER_SANITIZERS=ON";

          # First-party license notices in the installed output. $src is
          # the fileset store path (postInstall runs from the CMake build
          # dir, not sourceRoot, so no relative path is used).
          postInstall = ''
            ${hicolorIconLink}
            mkdir -p "$out/share/licenses/omnitiler-native-effect"
            cp "$src/LICENSE" "$out/share/licenses/omnitiler-native-effect/LICENSE"
            cp "$src/LICENSES/GPL-2.0-or-later.txt" "$out/share/licenses/omnitiler-native-effect/GPL-2.0-or-later.txt"
          '';

          doInstallCheck = true;
          installCheckPhase = ''
            runHook preInstallCheck
            test -f "$out/lib/qt-6/plugins/kwin/effects/plugins/omnitiler-active-border.so"
            test -s "$out/share/icons/hicolor/scalable/apps/omnitiler.svg"
            grep -Fq "Permission is hereby granted" "$out/share/licenses/omnitiler-native-effect/LICENSE"
            grep -Fq "GNU GENERAL PUBLIC LICENSE" "$out/share/licenses/omnitiler-native-effect/GPL-2.0-or-later.txt"
            test ! -e "$out/share/licenses/omnitiler-native-effect/THIRD-PARTY-NOTICES"
            ${if withTests then ''
              # Test-only derivation: the full tree ships both KCMs as test
              # artifacts alongside the effect.
              test -f "$out/lib/qt-6/plugins/kwin/effects/configs/omnitiler-active-border_config.so"
              test -f "$out/lib/qt-6/plugins/kwin/scripts/configs/omnitiler-kwin_config.so"
            '' else ''
              # Shipping derivation: effect only, never the KCMs.
              test ! -e "$out/lib/qt-6/plugins/kwin/effects/configs/omnitiler-active-border_config.so"
              test ! -e "$out/lib/qt-6/plugins/kwin/scripts/configs/omnitiler-kwin_config.so"
            ''}
            test ! -e "$out/lib/qt-6/plugins/kwin/effects/plugins/omnitiler-drag-oracle.so"
            test ! -e "$out/lib/qt-6/plugins/kwin/scripts/configs/omnitiler-drag-oracle_config.so"
            ${if withTests then ''
              # Hermetic full gates: offscreen platform, isolated config
              # home; the test binaries isolate the session bus themselves.
              # installCheck runs with the build directory as cwd, so invoke
              # ctest directly. This is the 35-test suite (effect logic,
              # presentation consumer, stage 5 handlers, facts/gesture
              # transports, KCM shortcut/config, metadata validation,
              # unified lifecycle).
              export QT_QPA_PLATFORM=offscreen
              export XDG_CONFIG_HOME="$NIX_BUILD_TOP/check-home"
              mkdir -p "$XDG_CONFIG_HOME"
              ctest --output-on-failure
            '' else ""}
            runHook postInstallCheck
          '';
        };

      mkNativeSettings =
        { pkgs
        , withTests ? false
        }:
        let
          kde = pkgs.kdePackages;
        in
        pkgs.stdenv.mkDerivation {
          pname = "omnitiler-native-settings";
          version = omnitilerVersion;
          meta.license = pkgs.lib.licenses.mit;
          src = nativeEffectSource pkgs;
          sourceRoot = "source/kwin/native-effect";

          nativeBuildInputs = [
            pkgs.cmake
            pkgs.ninja
            pkgs.pkg-config
            kde.extra-cmake-modules
          ];
          buildInputs = [
            pkgs.qt6Packages.qtbase
            kde.kconfig
            kde.kcoreaddons
            kde.kcmutils
            kde.ki18n
            kde.kwidgetsaddons
          ];
          dontWrapQtApps = true;

          cmakeFlags = [
            "-DBUILD_TESTING=${if withTests then "ON" else "OFF"}"
            "-DOMNITILER_BUILD_EFFECT=OFF"
            "-DOMNITILER_BUILD_SETTINGS=ON"
            "-DKDE_INSTALL_PLUGINDIR=lib/qt-6/plugins"
          ];

          # MIT notice in the installed output ($src: fileset store path;
          # postInstall runs from the CMake build dir, not sourceRoot).
          postInstall = ''
            ${hicolorIconLink}
            mkdir -p "$out/share/licenses/omnitiler-native-settings"
            cp "$src/LICENSE" "$out/share/licenses/omnitiler-native-settings/LICENSE"
          '';

          doInstallCheck = true;
          installCheckPhase = ''
            runHook preInstallCheck
            grep -Fq "Permission is hereby granted" "$out/share/licenses/omnitiler-native-settings/LICENSE"
            test -s "$out/share/icons/hicolor/scalable/apps/omnitiler.svg"
            test -f "$out/lib/qt-6/plugins/kwin/effects/configs/omnitiler-active-border_config.so"
            test -f "$out/lib/qt-6/plugins/kwin/scripts/configs/omnitiler-kwin_config.so"
            test ! -e "$out/lib/qt-6/plugins/kwin/effects/plugins/omnitiler-active-border.so"
            test ! -e "$out/lib/qt-6/plugins/kwin/effects/plugins/omnitiler-drag-oracle.so"
            test ! -e "$out/lib/qt-6/plugins/kwin/scripts/configs/omnitiler-drag-oracle_config.so"
            ${if withTests then ''
              # Hermetic settings gates: offscreen platform, isolated config
              # home; the test binaries isolate the session bus themselves.
              # Effect-gated tests (logic, group, metadata, Rust FFI) are
              # configured out of this settings-only build.
              export QT_QPA_PLATFORM=offscreen
              export XDG_CONFIG_HOME="$NIX_BUILD_TOP/check-home"
              mkdir -p "$XDG_CONFIG_HOME"
              ctest --output-on-failure
            '' else ""}
            runHook postInstallCheck
          '';
        };

      mkKwinScript =
        { pkgs
        , sourceRev ? "local-dev"
        }:
        pkgs.buildNpmPackage {
          pname = "omnitiler-kwin";
          version = omnitilerVersion;
          meta.license = pkgs.lib.licenses.mit;
          src = kwinScriptSource pkgs;
          sourceRoot = "source/kwin";
          npmDepsHash = "sha256-6V4SnPLw4sqYE5QRtx6vr8UQ7nHaLq1nAOgzR1P6bGY=";
          # Installed build only; ordinary npm build stays define-free.
          npmBuildScript = "build:installed";
          # Shared compile-time identity: self.rev or local-dev.
          env.OMNITILER_SOURCE_REV = sourceRev;

          installPhase = ''
            runHook preInstall
            installRoot="$out/share/kwin/scripts/omnitiler-kwin"
            mkdir -p "$installRoot"
            cp -a metadata.json contents "$installRoot/"
            ${hicolorIconLink}
            # MIT notice in the installed output ($src: fileset store path).
            mkdir -p "$out/share/licenses/omnitiler-kwin"
            cp "$src/LICENSE" "$out/share/licenses/omnitiler-kwin/LICENSE"
            # Static build-id marker, no paths.
            printf '%s\n' "package=omnitiler-kwin" "version=${omnitilerVersion}" "source=${sourceRev}" > "$installRoot/build-id"
            runHook postInstall
          '';

          doInstallCheck = true;
          installCheckPhase = ''
            runHook preInstallCheck
            grep -Fq "Permission is hereby granted" "$out/share/licenses/omnitiler-kwin/LICENSE"
            installRoot="$out/share/kwin/scripts/omnitiler-kwin"
            grep -Fx "package=omnitiler-kwin" "$installRoot/build-id"
            grep -Fx "version=${omnitilerVersion}" "$installRoot/build-id"
            grep -Fx "source=${sourceRev}" "$installRoot/build-id"
            # Script-only package keeps the qualified native script KCM
            # reference; the Configure page resolves only alongside the
            # companion ABI-matched native-effect delivery.
            grep -F "kwin/scripts/configs/omnitiler-kwin_config" "$installRoot/metadata.json"
            grep -F '"Icon": "omnitiler"' "$installRoot/metadata.json"
            test -s "$out/share/icons/hicolor/scalable/apps/omnitiler.svg"
            runHook postInstallCheck
          '';
        };

      mkTray =
        { pkgs
        , sourceRev ? "local-dev"
        }:
        pkgs.rustPlatform.buildRustPackage {
          pname = "omnitiler";
          version = omnitilerVersion;
          meta.license = pkgs.lib.licenses.mit;
          src = traySource pkgs;
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "-p" "omnitiler" "-p" "tiler-settings-ui" ];
          nativeBuildInputs = [ pkgs.makeWrapper ];
          # Workspace tests start a private dbus-daemon, run gsettings on
          # compiled schemas, and use jq for scenario fixtures.
          nativeCheckInputs = [ pkgs.dbus.out pkgs.glib.bin pkgs.glib.dev pkgs.jq ];
          buildInputs = [ pkgs.kdePackages.kcmutils ];
          dontWrapQtApps = true;
          env.OMNITILER_KCMSHELL6 =
            "${pkgs.kdePackages.kcmutils}/bin/kcmshell6";
          env.OMNITILER_KWRITECONFIG6 =
            "${pkgs.kdePackages.kconfig}/bin/kwriteconfig6";
          # Shared compile-time identity: self.rev or local-dev.
          env.OMNITILER_SOURCE_REV = sourceRev;
          preCheck = ''
            export HOME="$NIX_BUILD_TOP"
          '';
          postInstall = ''
            ${hicolorIconLink}
            # Full Settings entry point (D7.3 core package): the GNOME
            # preferences window and pager resolve this well-known desktop
            # ID and silently disable themselves while it is absent.
            mkdir -p "$out/share/applications"
            cp "$src/packaging/desktop/com.omnitiler.Settings.desktop" "$out/share/applications/com.omnitiler.Settings.desktop"
            # The Settings UI dlopens its display libraries (winit:
            # wayland-dlopen -> libwayland-client/-cursor, x11-dl ->
            # libX11/-xcb, x11rb dl-libxcb, xkbcommon-dl ->
            # libxkbcommon/-x11), and a Nix store binary cannot rely on
            # the ambient loader path the dev shell provides. Wrap the
            # binary with its runtime libraries; the planner/tray binary
            # links directly and stays unwrapped.
            wrapProgram "$out/bin/omnitiler-settings" \
              --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (with pkgs; [
                wayland
                libxkbcommon
                libX11
                libXcursor
                libXext
                libXi
                libxrandr
                libxcb
              ])} \
              --suffix PATH : "${pkgs.glib.bin}/bin:${pkgs.xdg-utils}/bin"
            mkdir -p "$out/share/dbus-1/services"
            substitute "${plannerDbusServiceSource pkgs}/nix/com.omnitiler.Planner.service" "$out/share/dbus-1/services/com.omnitiler.Planner.service" --replace-fail "@out@" "$out"
            # Static build-id marker, no paths.
            mkdir -p "$out/share/omnitiler"
            printf '%s\n' "package=omnitiler" "version=${omnitilerVersion}" "source=${sourceRev}" > "$out/share/omnitiler/build-id"
            # MIT notice in the installed output ($src: fileset store path).
            mkdir -p "$out/share/licenses/omnitiler"
            cp "$src/LICENSE" "$out/share/licenses/omnitiler/LICENSE"
            cp "$src/THIRD-PARTY-NOTICES" "$out/share/licenses/omnitiler/THIRD-PARTY-NOTICES"
          '';
          doInstallCheck = true;
          installCheckPhase = ''
            runHook preInstallCheck
            grep -Fq "Permission is hereby granted" "$out/share/licenses/omnitiler/LICENSE"
            grep -Fq "THIRD-PARTY NOTICES FOR OMNITILER" "$out/share/licenses/omnitiler/THIRD-PARTY-NOTICES"
            test -s "$out/share/icons/hicolor/scalable/apps/omnitiler.svg"
            test -x "$out/bin/omnitiler-settings"
            # Wrapped, not a bare ELF: the wrapper embeds resolved store
            # paths (library dirs and bin dirs), not library or command
            # file names, so check the exact paths it must contain.
            grep -Fq "LD_LIBRARY_PATH" "$out/bin/omnitiler-settings"
            grep -Fq "${pkgs.wayland}/lib" "$out/bin/omnitiler-settings"
            grep -Fq "${pkgs.libxkbcommon}/lib" "$out/bin/omnitiler-settings"
            grep -Fq "${pkgs.libX11}/lib" "$out/bin/omnitiler-settings"
            grep -Fq "${pkgs.libxcb}/lib" "$out/bin/omnitiler-settings"
            grep -Fq "${pkgs.glib.bin}/bin" "$out/bin/omnitiler-settings"
            grep -Fq "${pkgs.xdg-utils}/bin" "$out/bin/omnitiler-settings"
            test -x "${pkgs.glib.bin}/bin/gsettings"
            test -x "${pkgs.xdg-utils}/bin/xdg-open"
            test -s "$out/share/applications/com.omnitiler.Settings.desktop"
            grep -Fx "Exec=omnitiler-settings" "$out/share/applications/com.omnitiler.Settings.desktop"
            grep -Fx "Icon=omnitiler" "$out/share/applications/com.omnitiler.Settings.desktop"
            grep -Fx "StartupWMClass=com.omnitiler.Settings" "$out/share/applications/com.omnitiler.Settings.desktop"
            test -s "$out/share/dbus-1/services/com.omnitiler.Planner.service"
            grep -Fx "[D-BUS Service]" "$out/share/dbus-1/services/com.omnitiler.Planner.service"
            grep -Fx "Name=com.omnitiler.Planner" "$out/share/dbus-1/services/com.omnitiler.Planner.service"
            grep -Fx "Exec=$out/bin/omnitiler planner-service" "$out/share/dbus-1/services/com.omnitiler.Planner.service"
            grep -Fx "SystemdService=omnitiler-planner.service" "$out/share/dbus-1/services/com.omnitiler.Planner.service"
            grep -Fx "package=omnitiler" "$out/share/omnitiler/build-id"
            grep -Fx "version=${omnitilerVersion}" "$out/share/omnitiler/build-id"
            grep -Fx "source=${sourceRev}" "$out/share/omnitiler/build-id"
            runHook postInstallCheck
          '';
        };
    in
    {
      lib = {
        inherit mkKwinScript mkNativeEffect mkNativeSettings mkTray;
      };

      nixosModules.default = { config, lib, pkgs, ... }:
        import ./nixos-module.nix {
          inherit config lib pkgs;
          kwinScript = self.lib.mkKwinScript {
            inherit pkgs;
            sourceRev = self.rev or "local-dev";
          };
          nativeEffect = self.lib.mkNativeEffect { inherit pkgs; };
          nativeSettings = self.lib.mkNativeSettings { inherit pkgs; };
        };

      homeManagerModules.default = { config, lib, pkgs, ... }:
        import ./home-manager-module.nix {
          inherit config lib pkgs;
          trayPackage = self.lib.mkTray {
            inherit pkgs;
            sourceRev = self.rev or "local-dev";
          };
        };

      checks = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          kwinScript = self.lib.mkKwinScript {
            inherit pkgs;
            sourceRev = self.rev or "local-dev";
          };
          nativeEffect = self.lib.mkNativeEffect { inherit pkgs; };
          nativeSettings = self.lib.mkNativeSettings { inherit pkgs; };
          tray = self.lib.mkTray {
            inherit pkgs;
            sourceRev = self.rev or "local-dev";
          };
          enabledNixos = nixpkgs.lib.nixosSystem {
            inherit system;
            modules = [
              self.nixosModules.default
              { programs.omnitiler.enable = true; }
            ];
          };
          disabledNixos = nixpkgs.lib.nixosSystem {
            inherit system;
            modules = [ self.nixosModules.default ];
          };
          homeModuleOptions = { lib, ... }: {
            config._module.args.pkgs = pkgs;
            options.home.file = lib.mkOption {
              type = lib.types.attrsOf (lib.types.submodule ({ ... }: {
                options.text = lib.mkOption {
                  type = lib.types.lines;
                  default = "";
                };
              }));
              default = { };
            };
            options.home.packages = lib.mkOption {
              type = lib.types.listOf lib.types.package;
              default = [ ];
            };
            options.systemd.user.services = lib.mkOption {
              type = lib.types.attrsOf (lib.types.submodule {
                options = {
                  Unit = lib.mkOption {
                    type = lib.types.attrs;
                    default = { };
                  };
                  Service = lib.mkOption {
                    type = lib.types.attrs;
                    default = { };
                  };
                  Install = lib.mkOption {
                    type = lib.types.attrs;
                    default = { };
                  };
                };
              });
              default = { };
            };
          };
          enabledHome = nixpkgs.lib.evalModules {
            modules = [
              homeModuleOptions
              self.homeManagerModules.default
              {
                programs.omnitiler.tray.enable = true;
                programs.omnitiler.planner.enable = true;
              }
            ];
          };
          disabledHome = nixpkgs.lib.evalModules {
            modules = [ homeModuleOptions self.homeManagerModules.default ];
          };
          plannerDisabledHome = nixpkgs.lib.evalModules {
            modules = [
              homeModuleOptions
              self.homeManagerModules.default
              { programs.omnitiler.planner.enable = false; }
            ];
          };
          customPlanner = pkgs.runCommand "custom-planner-test" { } ''
            mkdir -p "$out/bin"
            touch "$out/bin/omnitiler"
            chmod +x "$out/bin/omnitiler"
          '';
          customPlannerHome = nixpkgs.lib.evalModules {
            modules = [
              homeModuleOptions
              self.homeManagerModules.default
              {
                programs.omnitiler.planner.enable = true;
                programs.omnitiler.planner.package = customPlanner;
              }
            ];
          };
          activation = enabledNixos.config.environment.etc."xdg/kwinrc".text;
          desktopFile = ".config/autostart/omnitiler.desktop";
          trayUnit = enabledHome.config.systemd.user.services."omnitiler-tray";
          descriptorTemplate = builtins.readFile ./nix/com.omnitiler.Planner.service;
          expectedTemplate = "[D-BUS Service]\nName=com.omnitiler.Planner\nExec=@out@/bin/omnitiler planner-service\nSystemdService=omnitiler-planner.service\n";
          expectedDescriptor = "[D-BUS Service]\nName=com.omnitiler.Planner\nExec=${tray}/bin/omnitiler planner-service\nSystemdService=omnitiler-planner.service\n";
          plannerUnit = enabledHome.config.systemd.user.services."omnitiler-planner";
          defaultPlannerUnit = disabledHome.config.systemd.user.services."omnitiler-planner";
          customPlannerUnit = customPlannerHome.config.systemd.user.services."omnitiler-planner";
        in
        assert activation == "[Plugins]\nomnitiler-kwinEnabled=true\n";
        assert !(nixpkgs.lib.hasInfix "omnitiler-active-borderEnabled" activation);
        assert !(nixpkgs.lib.hasInfix "Planner" activation);
        assert !(nixpkgs.lib.hasInfix "planner" activation);
        assert builtins.elem kwinScript enabledNixos.config.environment.systemPackages;
        assert builtins.elem nativeEffect enabledNixos.config.environment.systemPackages;
        assert builtins.elem nativeSettings enabledNixos.config.environment.systemPackages;
        assert !(builtins.elem tray enabledNixos.config.environment.systemPackages);
        assert !(builtins.hasAttr "xdg/kwinrc" disabledNixos.config.environment.etc);
        assert !(builtins.hasAttr desktopFile enabledHome.config.home.file);
        assert !(builtins.hasAttr desktopFile disabledHome.config.home.file);
        assert !(builtins.hasAttr "activation" enabledHome.config.home);
        assert !(builtins.hasAttr ".config/autostart/omnitiler-planner.desktop" enabledHome.config.home.file);
        assert !(builtins.hasAttr ".config/autostart/omnitiler-planner.desktop" disabledHome.config.home.file);
        assert builtins.hasAttr "omnitiler-tray" enabledHome.config.systemd.user.services;
        assert !(builtins.hasAttr "omnitiler-tray" disabledHome.config.systemd.user.services);
        assert trayUnit.Unit.PartOf == [ "graphical-session.target" ];
        assert trayUnit.Service.ExecStart == "${tray}/bin/omnitiler tray";
        assert trayUnit.Service.Restart == "on-failure";
        assert trayUnit.Install.WantedBy == [ "graphical-session.target" ];
        assert descriptorTemplate == expectedTemplate;
        assert !(nixpkgs.lib.hasInfix "/nix/store" descriptorTemplate);
        assert builtins.replaceStrings [ "@out@" ] [ "${tray}" ] descriptorTemplate == expectedDescriptor;
        assert !(nixpkgs.lib.hasInfix (toString ./.) expectedDescriptor);
        assert disabledHome.config.programs.omnitiler.planner.enable == true;
        assert enabledHome.config.programs.omnitiler.planner.enable == true;
        assert plannerDisabledHome.config.programs.omnitiler.planner.enable == false;
        assert builtins.hasAttr "omnitiler-planner" enabledHome.config.systemd.user.services;
        assert builtins.hasAttr "omnitiler-planner" disabledHome.config.systemd.user.services;
        assert !(builtins.hasAttr "omnitiler-planner" plannerDisabledHome.config.systemd.user.services);
        assert plannerUnit.Service.Type == "dbus";
        assert plannerUnit.Service.BusName == "com.omnitiler.Planner";
        assert plannerUnit.Service.ExecStart == "${tray}/bin/omnitiler planner-service";
        assert plannerUnit.Service.Restart == "no";
        assert builtins.attrNames plannerUnit.Service == [ "BusName" "ExecStart" "Restart" "StandardError" "StandardOutput" "Type" ];
        assert !(builtins.hasAttr "ProtectSystem" plannerUnit.Service);
        assert !(builtins.hasAttr "ProtectHome" plannerUnit.Service);
        assert !(builtins.hasAttr "PrivateDevices" plannerUnit.Service);
        assert !(builtins.hasAttr "PrivateNetwork" plannerUnit.Service);
        assert !(builtins.hasAttr "ProtectKernelTunables" plannerUnit.Service);
        assert !(nixpkgs.lib.hasInfix "/bin/sh" plannerUnit.Service.ExecStart);
        assert !(nixpkgs.lib.hasInfix "sh -c" plannerUnit.Service.ExecStart);
        assert !(nixpkgs.lib.hasInfix (toString ./.) plannerUnit.Service.ExecStart);
        assert nixpkgs.lib.hasInfix "/bin/omnitiler planner-service" plannerUnit.Service.ExecStart;
        assert plannerUnit.Unit.Description == "OmniTiler Planner (on-demand D-Bus service)";
        assert plannerUnit.Install == { };
        assert defaultPlannerUnit.Service.ExecStart == "${tray}/bin/omnitiler planner-service";
        assert builtins.elem tray enabledHome.config.home.packages;
        assert builtins.elem tray disabledHome.config.home.packages;
        assert plannerDisabledHome.config.home.packages == [ ];
        assert customPlannerUnit.Service.ExecStart == "${customPlanner}/bin/omnitiler planner-service";
        assert builtins.elem customPlanner customPlannerHome.config.home.packages;
        assert !(builtins.elem tray customPlannerHome.config.home.packages);
        assert customPlannerUnit.Service.Type == "dbus";
        assert customPlannerUnit.Service.BusName == "com.omnitiler.Planner";
        assert customPlannerUnit.Service.Restart == "no";
        {
          module-boundary = pkgs.runCommand "omnitiler-module-boundary" { } ''
            touch "$out"
          '';
          native-effect = nativeEffect;
          native-settings = nativeSettings;
          # Exercise standalone C++ tests under ASan and UBSan, offscreen.
          # Also build and check the effect and both KCMs without instrumentation.
          native-effect-tests = self.lib.mkNativeEffect {
            inherit pkgs;
            withTests = true;
            withSanitizers = true;
          };
          # Test-enabled settings-only build: compiles the KCM sources with
          # BUILD_TESTING=ON and runs the hermetic settings CTest gates
          # (reconciler, KCM shortcut/config, script discovery validation)
          # offscreen. Effect-gated tests are configured out here.
          native-settings-tests = self.lib.mkNativeSettings { inherit pkgs; withTests = true; };
        });

      packages = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          kwinScript = mkKwinScript {
            inherit pkgs;
            sourceRev = self.rev or "local-dev";
          };
          tray = mkTray {
            inherit pkgs;
            sourceRev = self.rev or "local-dev";
          };
        in
        {
          default = tray;
          kwin-script = kwinScript;
          native-effect = mkNativeEffect { inherit pkgs; };
          native-settings = mkNativeSettings { inherit pkgs; };
          tray = tray;
        });
    };
}
