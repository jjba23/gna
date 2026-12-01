// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

fn main() {
    // Only a build with the `guile` feature links libguile, so only that build
    // asks pkg-config for it: a build without the settings language must not
    // need the development files at all, which is half the point of turning the
    // feature off.
    #[cfg(feature = "guile")]
    probe_guile();

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=GNA_SCHEME_DIR");
}

/// Guile is a C library with no stable Rust crate that tracks this project's
/// ABI.  pkg-config supplies the include and linker flags; the declarations in
/// `src/guile/sys.rs` are the small, reviewed boundary this project keeps.
#[cfg(feature = "guile")]
fn probe_guile() {
    pkg_config::Config::new()
        .atleast_version("3.0")
        .probe("guile-3.0")
        .expect("gna needs GNU Guile 3.0 development files (guile-3.0.pc)");
}
