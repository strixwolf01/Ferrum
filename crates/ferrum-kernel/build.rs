// SPDX-License-Identifier: GPL-2.0-or-later

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=linker.ld");

    if env::var("TARGET").as_deref() == Ok("x86_64-unknown-none") {
        let manifest_dir = PathBuf::from(
            env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"),
        );
        let linker_script = manifest_dir.join("linker.ld");

        println!(
            "cargo:rustc-link-arg-bin=kernel=-T{}",
            linker_script.display()
        );
        println!("cargo:rustc-link-arg-bin=kernel=-static");
        println!("cargo:rustc-link-arg-bin=kernel=-zmax-page-size=0x1000");
        println!("cargo:rustc-link-arg-bin=kernel=-znoexecstack");
    }
}
