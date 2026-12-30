// SPDX-License-Identifier: GPL-3.0-only
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    assert_eq!(env::var("TARGET").unwrap(), "x86_64-unknown-none");
    let arch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("arch/x86_64");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for file in [
        "../tests/ring3.rs",
        "../abi/user.ld",
        "../abi/src/syscall.rs",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    let status = Command::new(env::var_os("RUSTC").unwrap())
        .args([
            "../tests/ring3.rs",
            "--edition=2021",
            "--target=x86_64-unknown-none",
            "-Cpanic=abort",
            "-Cstrip=symbols",
            "-Copt-level=s",
            "-Crelocation-model=static",
            "-Ccode-model=small",
            "-Clink-arg=--no-pie",
            "-Clink-arg=-T../abi/user.ld",
            "-Clink-arg=-zmax-page-size=4096",
            "-o",
        ])
        .arg(out.join("ring3.elf"))
        .status()
        .expect("could not compile the Ring 3 test image");
    assert!(status.success(), "failed to link the Ring 3 test image");
    for file in [
        "arch/x86_64/entry.S",
        "arch/x86_64/interrupts.S",
        "arch/x86_64/cpu.c",
        "arch/x86_64/hal.c",
        "arch/x86_64/link.ld",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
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
