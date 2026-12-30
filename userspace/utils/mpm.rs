// SPDX-License-Identifier: GPL-3.0-only
//! Mount Package Manager CLI: `list`, `info <app>`, and `run [-t|-e|-r] [-d <dir>] <app> [args...]`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use libmounty::{
    abi,
    args::Args,
    io::{self, Fd},
    sys, Heap, MountMode,
};
use libmpm::{
    manifest::Manifest,
    resolve::{resolve, OsProbe, Resolved},
    run, DataMode, OutputMode, RunOptions,
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn read_fd_all(fd: &Fd) -> Result<Vec<u8>, isize> {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        let n = fd.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn read_text(path: &str) -> Option<String> {
    let fd = Fd::open(path, false).ok()?;
    let bytes = read_fd_all(&fd).ok()?;
    String::from_utf8(bytes).ok()
}

fn mode_name(m: MountMode) -> &'static str {
    match m {
        MountMode::Read => "read",
        MountMode::Write => "write",
        MountMode::Ram => "ram",
    }
}

fn cmd_list(out: &mut Fd) -> i32 {
    let Ok(fd) = Fd::open("/apps", false) else {
        let _ = writeln!(out, "mpm: cannot open /apps");
        return 1;
    };
    let Ok(raw) = read_fd_all(&fd) else {
        let _ = writeln!(out, "mpm: cannot read /apps");
        return 1;
    };
    let mut names: Vec<String> = raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    names.sort_unstable();
    for name in names {
        let manifest_path = format!("/apps/{name}/base/manifest");
        if let Some(text) = read_text(&manifest_path) {
            if let Ok(m) = Manifest::parse(&text) {
                let ver = m.version.unwrap_or("-");
                let label = m.name.unwrap_or(&name);
                let _ = writeln!(out, "{name}\t{ver}\t({label})");
                continue;
            }
        }
        let _ = writeln!(out, "{name}\t-");
    }
    0
}

fn cmd_info(out: &mut Fd, target: &str) -> i32 {
    let resolved = match resolve(&mut OsProbe, target, &["/apps"]) {
        Ok(r) => r,
        Err(err) => {
            let _ = writeln!(out, "mpm: cannot resolve '{target}': {err:?}");
            return 1;
        }
    };
    match &resolved {
        Resolved::File(path) => {
            let _ = writeln!(out, "type:   file");
            let _ = writeln!(out, "binary: {path}");
        }
        Resolved::App {
            app_dir,
            base_dir,
            binary,
        } => {
            let _ = writeln!(out, "type:   app");
            let _ = writeln!(out, "dir:    {app_dir}");
            let _ = writeln!(out, "binary: {binary}");
            let manifest_path = format!("{base_dir}/manifest");
            if let Some(text) = read_text(&manifest_path) {
                match Manifest::parse(&text) {
                    Ok(m) => {
                        if let Some(v) = m.name {
                            let _ = writeln!(out, "name:   {v}");
                        }
                        if let Some(v) = m.id {
                            let _ = writeln!(out, "id:     {v}");
                        }
                        if let Some(v) = m.version {
                            let _ = writeln!(out, "ver:    {v}");
                        }
                        if let Some(v) = m.arch {
                            let _ = writeln!(out, "arch:   {v}");
                        }
                        let _ = writeln!(out, "entry:  {}", m.entry);
                        for req in m.requests() {
                            let tag = if req.optional { "opt" } else { "req" };
                            let _ =
                                writeln!(out, "{tag}:    {} ({})", req.path, mode_name(req.mode));
                        }
                    }
                    Err(_) => {
                        let _ = writeln!(out, "mpm: invalid manifest at {manifest_path}");
                        return 1;
                    }
                }
            }
        }
    }
    0
}

fn ensure_dir(path: &str) -> Result<(), isize> {
    match sys::mkdir(path) {
        Ok(()) | Err(abi::EEXIST) => Ok(()),
        Err(e) => Err(e),
    }
}

fn cmd_run(out: &mut Fd, args: &[String]) -> i32 {
    let mut flag_temp = false;
    let mut flag_empty = false;
    let mut flag_ro = false;
    let mut data_dir: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-t" => {
                flag_temp = true;
                i += 1;
            }
            "-e" => {
                flag_empty = true;
                i += 1;
            }
            "-r" => {
                flag_ro = true;
                i += 1;
            }
            "-d" => {
                if i + 1 >= args.len() {
                    let _ = writeln!(out, "mpm run: -d requires a directory path");
                    return 2;
                }
                data_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--" => {
                i += 1;
                break;
            }
            s if s.starts_with('-') => {
                let _ = writeln!(out, "mpm run: unknown option '{s}'");
                return 2;
            }
            _ => break,
        }
    }

    if i >= args.len() {
        let _ = writeln!(out, "usage: mpm run [-t|-e|-r] [-d <dir>] <app> [args...]");
        return 2;
    }
    if usize::from(flag_temp) + usize::from(flag_empty) + usize::from(flag_ro) > 1 {
        let _ = writeln!(out, "mpm run: -t, -e, and -r are mutually exclusive");
        return 2;
    }

    let target = &args[i];
    let cmd_args = &args[i + 1..];

    let default_profile;
    let data_mode = if flag_empty {
        DataMode::Empty
    } else if flag_temp || flag_ro || data_dir.is_some() {
        let dir = if let Some(ref d) = data_dir {
            d.as_str()
        } else {
            let resolved = match resolve(&mut OsProbe, target, &["/apps"]) {
                Ok(Resolved::App { app_dir, .. }) => app_dir,
                Ok(Resolved::File(_)) => {
                    let _ = writeln!(out, "mpm run: use -d <dir> or -e for direct binaries");
                    return 2;
                }
                Err(err) => {
                    let _ = writeln!(out, "mpm run: cannot resolve '{target}': {err:?}");
                    return 1;
                }
            };
            let data_root = format!("{resolved}/data");
            default_profile = format!("{data_root}/default");
            if !flag_ro {
                let _ = ensure_dir(&data_root);
                let _ = ensure_dir(&default_profile);
            }
            default_profile.as_str()
        };
        if flag_temp {
            DataMode::Temp(dir)
        } else if flag_ro {
            DataMode::ReadOnly(dir)
        } else {
            if let Err(e) = ensure_dir(dir) {
                let _ = writeln!(out, "mpm run: mkdir {dir}: {} ({e})", io::err_name(e));
                return 1;
            }
            DataMode::Direct(dir)
        }
    } else {
        DataMode::None
    };

    let opts = RunOptions {
        search_dirs: &["/apps"],
        output: OutputMode::Stream,
        ns: None,
        stdin: None,
        input: None,
        stdout: None,
        data: data_mode,
    };
    match run(target, cmd_args, &opts) {
        Ok(res) => res.code as i32,
        Err(err) => {
            let _ = writeln!(out, "mpm run: {err}");
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let args_iter = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(mut out) = io::open_stdout() else {
        sys::exit(1);
    };
    let args: Vec<String> = args_iter.map(String::from).collect();
    let code = match args.first().map(String::as_str) {
        Some("list") if args.len() == 1 => cmd_list(&mut out),
        Some("info") if args.len() == 2 => cmd_info(&mut out, &args[1]),
        Some("run") => cmd_run(&mut out, &args[1..]),
        _ => {
            let _ = writeln!(out, "usage:");
            let _ = writeln!(out, "  mpm list");
            let _ = writeln!(out, "  mpm info <app>");
            let _ = writeln!(out, "  mpm run [-t|-e|-r] [-d <dir>] <app> [args...]");
            2
        }
    };
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
