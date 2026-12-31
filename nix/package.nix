# uwc as a Nix package. `commit` is what `uwc --version` says it was made from.
{
  lib,
  rustPlatform,
  pkg-config,
  makeBinaryWrapper,
  libdrm,
  libgbm,
  libglvnd,
  libinput,
  libx11,
  libxcb,
  libxcursor,
  libxi,
  libxkbcommon,
  seatd,
  systemdLibs,
  wayland,
  xwayland,
  commit ? null,
}:
let
  # Opened at run time, so nothing finds them by itself: EGL and GLES, and the others for uwc as a window in another
  # session.
  opened = [
    libglvnd
    libx11
    libxcb
    libxcursor
    libxi
    libxkbcommon
    wayland
  ];
in
rustPlatform.buildRustPackage {
  pname = "uwc";
  version = (lib.importTOML ../Cargo.toml).package.version;

  # (Only what it is made of: a change in the docs or the tests is no reason to build again.)
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.lock
      ../Cargo.toml
      ../LICENSE
      ../Makefile
      ../config.def.kdl
      ../protocols
      ../shaders
      ../src
      ../themes
      ../uwc-portals.conf
      ../uwc-session
      ../uwc-session-end.target
      ../uwc-session.service
      ../uwc.desktop
      ../uwc.svg
      ../vendor
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;
  env = lib.optionalAttrs (commit != null) { UWC_COMMIT = commit; };

  nativeBuildInputs = [
    makeBinaryWrapper
    pkg-config
  ];
  buildInputs = [
    libdrm
    libgbm
    libinput
    libxkbcommon
    seatd
    systemdLibs
  ];

  # They start compositors and real programs: `make check-all`, which is what CI does.
  doCheck = false;

  installPhase = ''
    runHook preInstall
    mkdir -p target/release
    cp target/*/release/uwc target/release/
    make install PREFIX=$out
    runHook postInstall
  '';
  # Xwayland is started by its name; one that is in the PATH already goes first.
  postFixup = ''
    patchelf --add-rpath ${lib.makeLibraryPath opened} $out/bin/uwc
    wrapProgram $out/bin/uwc --suffix PATH : ${lib.makeBinPath [ xwayland ]}
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    $out/bin/uwc --version
    $out/bin/uwc -t -c $out/share/uwc/config.def.kdl
    runHook postInstallCheck
  '';

  passthru.providedSessions = [ "uwc" ];
  meta = {
    description = "Wayland compositor with an infinite canvas and dwm-style workspaces";
    homepage = "https://github.com/undrscores/uwc";
    license = lib.licenses.mit;
    mainProgram = "uwc";
    platforms = lib.platforms.linux;
  };
}
