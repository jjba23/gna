# chime -- a notification daemon for the desktop
#
# SPDX-License-Identifier: MIT
# Copyright © Josep Bigorra <jjbigorra@gmail.com>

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
  pname = "chime";
  version = "0.2.0";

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

    install -Dm755 target/release/chime $out/bin/chime

    # The settings language, installed where `scheme_paths` looks for it.
    install -d $out/share/guile/site/3.0
    cp -R scheme/chime $out/share/guile/site/3.0/chime

    install -Dm644 README.org $out/share/doc/chime/README.org
    install -Dm644 NEWS.org $out/share/doc/chime/NEWS.org
    install -Dm644 LICENSE $out/share/licenses/chime/LICENSE

    runHook postInstall
  '';

  meta = with lib; {
    description = "A standalone notification daemon and centre";
    homepage = "https://github.com/jjba23/chime";
    license = licenses.mit;
    platforms = platforms.linux;
  };
})
