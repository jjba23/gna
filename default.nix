# gna -- a notification daemon for the desktop
#
# SPDX-License-Identifier: MIT
# Copyright ?? Josep Bigorra <jjbigorra@gmail.com>

{
  lib,
  rustPlatform,
  pkg-config,
  gtk4,
  gtk4-layer-shell,
  wayland,
  guile_3_0,
}:

rustPlatform.buildRustPackage (finalAttrs: {
  pname = "gna";
  version = "0.9.0";

  src = lib.cleanSourceWith {
    src = ./.;
    filter =
      path: type:
      let
        base = baseNameOf (toString path);
      in
      !(builtins.elem (toString path) [ (toString ./target) ])
      && !(builtins.elem base [ "result" "dist" ".direnv" ])
      && lib.cleanSourceFilter path type;
  };

  cargoLock.lockFile = ./Cargo.lock;

  nativeBuildInputs = [ pkg-config ];
  buildInputs = [
    gtk4
    gtk4-layer-shell
    wayland
    guile_3_0
  ];

  doCheck = true;

  checkPhase = ''
    runHook preCheck

    export HOME=$TMPDIR
    export XDG_RUNTIME_DIR=$TMPDIR

    cargo test --locked

    runHook postCheck
  '';

  installPhase = ''
    runHook preInstall

    install -Dm755 target/release/gna $out/bin/gna

    # The settings language, installed where `scheme_paths` looks for it.
    install -d $out/share/guile/site/3.0
    cp -R scheme/gna $out/share/guile/site/3.0/gna

    install -Dm644 README.org $out/share/doc/gna/README.org
    install -Dm644 NEWS.org $out/share/doc/gna/NEWS.org
    install -d $out/share/doc/gna/contrib
    cp -R contrib/. $out/share/doc/gna/contrib/
    install -d $out/share/gna/sounds
    install -m644 assets/sounds/*.wav $out/share/gna/sounds/
    install -Dm644 assets/gna.svg $out/share/doc/gna/assets/gna.svg
    install -Dm644 LICENSE $out/share/licenses/gna/LICENSE

    runHook postInstall
  '';

  meta = with lib; {
    description = "A standalone notification daemon and centre for GTK4 desktops";
    homepage = "https://github.com/jjba23/gna";
    license = licenses.mit;
    mainProgram = "gna";
    platforms = platforms.linux;
  };
})
