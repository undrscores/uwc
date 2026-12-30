# A virtual machine with NixOS and `programs.uwc.enable`: somebody logs in, and there is a session that works.
#     nix build .#checks.x86_64-linux.session -L
{ testers, module }:
testers.runNixOSTest {
  name = "uwc";

  nodes.machine =
    { lib, pkgs, ... }:
    {
      imports = [ module ];
      programs.uwc.enable = true;
      programs.uwc.config = "options { border-width 5; }";
      # What `nixos-rebuild switch` does with a session that runs.
      specialisation.other.configuration = {
        programs.uwc.config = lib.mkForce "options { border-width 6; }";
      };
      users.users.alice = {
        isNormalUser = true;
        linger = true; # so that her services can be asked about after the session, too
      };
      # The login screen starts what uwc put in its list.
      services.displayManager = {
        defaultSession = "uwc";
        autoLogin = {
          enable = true;
          user = "alice";
        };
        sddm = {
          enable = true;
          wayland.enable = true;
        };
      };
      environment.systemPackages = [
        pkgs.xterm
        pkgs.jq
        (pkgs.writers.writePython3Bin "share" {
          libraries = [ pkgs.python3Packages.jeepney ];
          doCheck = false;
        } (builtins.readFile ./share.py))
      ];
      virtualisation = {
        memorySize = 2048;
        qemu.options = [ "-vga none -device virtio-gpu-pci" ];
      };
    };

  testScript = ''
    def alice(command):
        return f"su - alice -c 'XDG_RUNTIME_DIR=/run/user/1000 {command}'"

    def state(what):
        machine.wait_until_succeeds(alice("uwc msg state") + f" | jq -e '{what}'")

    machine.wait_for_file("/run/user/1000/uwc-wayland-1.sock")
    state('.backend == "udev" and .config_error == null')
    print(machine.succeed("uwc --version"))
    machine.succeed(alice("uwc msg get border-width") + " | jq -e '.value == 5'")
    print(machine.succeed("/run/current-system/specialisation/other/bin/switch-to-configuration test 2>&1"))
    machine.wait_until_succeeds(alice("uwc msg get border-width") + " | jq -e '.value == 6'", timeout=30)

    # The key for a terminal, and a program for X11.
    machine.send_key("meta_l-ret")
    state('.windows | any(.app_id == "foot")')
    state(".x11_display != null")
    machine.send_chars("xterm\n")
    state('.windows | any(.app_id == "XTerm")')
    machine.screenshot("session")

    # What systemd starts knows where the session is; so programs find the portal that shares the screen.
    machine.wait_until_succeeds(alice("systemctl --user show-environment") + " | grep WAYLAND_DISPLAY=wayland-1")
    portal = "org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop org.freedesktop.portal.ScreenCast"
    print(machine.wait_until_succeeds(alice(f"busctl --user get-property {portal} AvailableSourceTypes")))
    # Somebody in a call shares the screen: a click says which monitor.
    machine.succeed(alice("sh -c \"rm -f shared; share > shared.new 2>&1; mv shared.new shared\"") + " >&2 &")
    state('.monitors | any(.layers | any(.namespace == "selection"))')
    machine.sleep(2)
    machine.send_monitor_command("mouse_button 1")
    machine.send_monitor_command("mouse_button 0")
    machine.wait_for_file("/home/alice/shared", timeout=30)
    shared = machine.succeed("cat /home/alice/shared")
    print(shared)
    assert '"source_type": ["u", 1]' in shared
    # Without it swaylock takes no password.
    machine.succeed("test -e /etc/pam.d/swaylock")
    machine.succeed("uwc -t -c /run/current-system/sw/share/uwc/config.def.kdl")

    # The doctor finds nothing wrong with a system that works.
    doctor = machine.execute(alice("uwc doctor"))[1]
    print(doctor)
    assert "libraries: those of the Nix package" in doctor and "xdg-desktop-portal found" in doctor
    assert "libEGL" not in doctor and "libinput.so" not in doctor

    # And when it is over, systemd knows that too.
    machine.succeed(alice("systemctl --user is-active graphical-session.target"))
    machine.succeed(alice("uwc msg quit"))
    machine.wait_until_fails(alice("systemctl --user is-active graphical-session.target"))
  '';
}
