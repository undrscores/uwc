# `programs.uwc.enable = true;` on NixOS: uwc in the list of the login screen, and what a session needs.
# `uwc` is this repository, as a flake input or from `builtins.fetchGit` (INSTALL.md has both).
uwc:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.uwc;
in
{
  options.programs.uwc = {
    enable = lib.mkEnableOption "uwc, a Wayland compositor with an infinite canvas";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./package.nix { commit = uwc.shortRev or uwc.dirtyShortRev or null; };
      defaultText = lib.literalMD "uwc from this repository, built with your nixpkgs";
      description = "The uwc to use.";
    };

    config = lib.mkOption {
      type = lib.types.lines;
      default = "";
      example = ''
        monitor "DP-1" { mode 3440 1440 175; }
        input { keyboard { xkb-layout "de"; } }
        binds defaults=true { Mod+T { spawn "kitty"; } }
      '';
      description = ''
        The config for everybody, as in {file}`~/.config/uwc/config.kdl`, which goes over it. A mistake in it stops the
        build. A uwc that runs has the new one at once.
      '';
    };

    extraPackages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = with pkgs; [
        brightnessctl
        foot
        grim
        playerctl
      ];
      defaultText = lib.literalExpression "with pkgs; [ brightnessctl foot grim playerctl ]";
      description = "Programs to install with it. The default ones are those that the default key binds start.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ] ++ cfg.extraPackages;
    environment.pathsToLink = [ "/share/uwc" ]; # config.def.kdl, the themes and shaders
    environment.etc."xdg/uwc/config.kdl" = lib.mkIf (cfg.config != "") {
      source = pkgs.writeTextFile {
        name = "uwc-config.kdl";
        text = cfg.config;
        checkPhase = "${lib.getExe cfg.package} --check-config --config $target";
      };
    };
    services.displayManager.sessionPackages = [ cfg.package ];
    systemd.packages = [ cfg.package ]; # uwc-session.service

    # The same as nixpkgs does for its compositors: graphics, sound, fonts; and without the PAM service swaylock would
    # lock the screen and then take no password.
    services.graphical-desktop.enable = true;
    security.polkit.enable = true;
    security.pam.services.swaylock = { };
    programs.dconf.enable = lib.mkDefault true;
    programs.xwayland.enable = lib.mkDefault true;

    # Screen sharing; the package says which portal is for what (uwc-portals.conf).
    xdg.portal = {
      enable = lib.mkDefault true;
      wlr.enable = lib.mkDefault true;
      # Click on the monitor to share. By itself the portal looks for a menu program as soon as a program would take a
      # window too, as browsers do, and refuses when there is none. (A shell with a list of its own goes over this.)
      wlr.settings.screencast = {
        chooser_type = lib.mkOverride 1100 "simple";
        chooser_cmd = lib.mkOverride 1100 "${lib.getExe pkgs.slurp} -f 'Monitor: %o' -or";
      };
      extraPortals = [ pkgs.xdg-desktop-portal-gtk ];
      configPackages = [ cfg.package ];
    };
  };
}
