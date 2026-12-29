// SPDX-License-Identifier: GPL-3.0-only
//! Initial distribution layout. Persistent supervision is added in Stage 4.
#![no_std]
#![no_main]

use libmounty::{abi, sys};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    for name in ["/apps", "/cfg", "/srv", "/users", "/tmp"] {
        match sys::mkdir(name) {
            Ok(()) | Err(abi::EEXIST) => (),
            Err(_) => sys::exit(1),
        }
    }
    sys::exit(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
