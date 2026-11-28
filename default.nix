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
}:

rustPlatform.buildRustPackage (finalAttrs: {
  pname = "chime";
  version = "0.1.1";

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
  buildInputs = [ gtk4 gtk4-layer-shell wayland ];

  doCheck = true;

  checkPhase = ''
    runHook preCheck
    export HOME=$TMPDIR
    export XDG_RUNTIME_DIR=$TMPDIR
    cargo test --locked
    runHook postCheck
  '';

  meta = with lib; {
    description = "A standalone notification daemon and centre";
    homepage = "https://github.com/jjba23/chime";
    license = licenses.mit;
    platforms = platforms.linux;
  };
})
