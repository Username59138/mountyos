// SPDX-License-Identifier: GPL-3.0-only
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    assert_eq!(env::var("TARGET").unwrap(), "x86_64-unknown-none");
    let arch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("arch/x86_64");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=arch/x86_64");
    println!("cargo:rerun-if-changed=../build/limine/limine.h");
    println!("cargo:rerun-if-env-changed=CC");
    for name in ["entry.S", "interrupts.S", "cpu.c", "hal.c"] {
        let obj = out.join(format!("{name}.o"));
        let status = Command::new(env::var_os("CC").unwrap_or_else(|| "cc".into()))
            .args([
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-ffreestanding",
                "-fno-stack-protector",
                "-fno-pic",
                "-fno-pie",
                "-m64",
                "-mno-red-zone",
                "-mgeneral-regs-only",
                "-mcmodel=kernel",
                "-I../build/limine",
                "-c",
            ])
            .arg(arch.join(name))
            .arg("-o")
            .arg(&obj)
            .status()
            .expect("could not run the C compiler");
        assert!(status.success(), "failed to compile {name}");
        println!("cargo:rustc-link-arg={}", obj.display());
    }
    println!("cargo:rustc-link-arg=-T{}", arch.join("link.ld").display());
    println!("cargo:rustc-link-arg=--no-pie");
    println!("cargo:rustc-link-arg=-zmax-page-size=4096");
}
