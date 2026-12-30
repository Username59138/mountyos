# SPDX-License-Identifier: GPL-3.0-only
SHELL := /bin/sh
TARGET := x86_64-unknown-none
ELF := target/$(TARGET)/release/mounty-kernel
# Limine v8.7.0 binary distribution, including its matching protocol header.
LIMINE_REV := aad3edd370955449717a334f0289dee10e2c5f01
LIMINE_SHA := 9c23ca261778cbe015041c02220ce26f45e05f38fe3e0c9913be71961f9023e5
LIMINE := build/limine
ARCHIVE := build/limine-$(LIMINE_REV).tar.gz
ISO := build/mountyos.iso
ROOT := build/iso-root
QEMU ?= qemu-system-x86_64
TAR ?= tar

.PHONY: all kernel image run test test-panic test-exceptions fmt-check clean
all: image

$(ARCHIVE):
	mkdir -p build
	curl -fLsS --retry 3 https://codeload.github.com/limine-bootloader/limine/tar.gz/$(LIMINE_REV) -o $@.tmp
	echo "$(LIMINE_SHA)  $@.tmp" | sha256sum -c -
	mv $@.tmp $@

$(LIMINE)/.ready: $(ARCHIVE)
	mkdir -p $(LIMINE)
	$(TAR) -xzf $(ARCHIVE) --strip-components=1 -C $(LIMINE)
	$(MAKE) -C $(LIMINE)
	touch $@

kernel: $(LIMINE)/.ready
	cargo build --locked --release --workspace --target $(TARGET) $(FEATURES)

USER_FLAGS := --edition=2021 --target=$(TARGET) -Cpanic=abort -Copt-level=s \
    -Crelocation-model=static -Ccode-model=small

build/user/libmounty_abi.rlib: abi/src/lib.rs abi/src/syscall.rs rust-toolchain.toml
	mkdir -p build/user
	rustc $(USER_FLAGS) --crate-name mounty_abi --crate-type rlib abi/src/lib.rs -o $@

build/user/liblibmounty.rlib: userspace/libs/libmounty/src/lib.rs userspace/libs/libmounty/src/sys.rs \
    userspace/libs/libmounty/src/io.rs userspace/libs/libmounty/src/args.rs \
    userspace/libs/libmounty/src/heap.rs userspace/libs/libmounty/src/srv.rs \
    build/user/libmounty_abi.rlib
	mkdir -p build/user
	rustc $(USER_FLAGS) --crate-name libmounty --crate-type rlib \
	    --extern mounty_abi=build/user/libmounty_abi.rlib \
	    userspace/libs/libmounty/src/lib.rs -o $@

MPM_SRCS := userspace/libs/libmpm/src/lib.rs userspace/libs/libmpm/src/manifest.rs \
    userspace/libs/libmpm/src/resolve.rs userspace/libs/libmpm/src/run.rs

build/user/liblibmpm_core.rlib: $(MPM_SRCS) build/user/liblibmounty.rlib
	mkdir -p build/user
	rustc $(USER_FLAGS) --crate-name libmpm --crate-type rlib \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/libs/libmpm/src/lib.rs -o $@

build/user/liblibmpm.rlib: $(MPM_SRCS) build/user/liblibmounty.rlib
	mkdir -p build/user
	rustc $(USER_FLAGS) --cfg 'feature="alloc"' --crate-name libmpm --crate-type rlib \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/libs/libmpm/src/lib.rs -o $@

build/init: userspace/init/main.rs build/user/liblibmounty.rlib build/user/liblibmpm_core.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    --extern libmpm=build/user/liblibmpm_core.rlib \
	    userspace/init/main.rs -o build/init

SHELL_SRCS := userspace/shell/main.rs userspace/shell/lang/mod.rs \
    userspace/shell/lang/ast.rs userspace/shell/lang/lex.rs \
    userspace/shell/lang/parse.rs userspace/shell/lang/builtins.rs

build/sh: $(SHELL_SRCS) build/user/liblibmounty.rlib build/user/liblibmpm.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    --extern libmpm=build/user/liblibmpm.rlib \
	    userspace/shell/main.rs -o build/sh

build/echo: userspace/utils/echo.rs build/user/liblibmounty.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/utils/echo.rs -o build/echo

build/logd: userspace/daemons/logd.rs build/user/liblibmounty.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/daemons/logd.rs -o build/logd

build/mpm: userspace/utils/mpm.rs build/user/liblibmounty.rlib build/user/liblibmpm.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    --extern libmpm=build/user/liblibmpm.rlib \
	    userspace/utils/mpm.rs -o build/mpm

build/cat: userspace/utils/cat.rs build/user/liblibmounty.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/utils/cat.rs -o build/cat

build/wc: userspace/utils/wc.rs build/user/liblibmounty.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/utils/wc.rs -o build/wc

build/head: userspace/utils/head.rs build/user/liblibmounty.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/utils/head.rs -o build/head

build/grep: userspace/utils/grep.rs build/user/liblibmounty.rlib abi/user.ld rust-toolchain.toml
	mkdir -p build
	rustc $(USER_FLAGS) -Cstrip=symbols -Clink-arg=--no-pie \
	    -Clink-arg=-Tabi/user.ld -Clink-arg=-zmax-page-size=4096 \
	    -L dependency=build/user --extern libmounty=build/user/liblibmounty.rlib \
	    userspace/utils/grep.rs -o build/grep

APPS := sh echo logd mpm cat wc head grep

build/initramfs.tar: build/init build/sh build/echo build/logd build/mpm build/cat build/wc build/head build/grep
	rm -rf build/initramfs
	mkdir -p build/initramfs
	cp build/init build/initramfs/init
	for app in $(APPS); do \
	    mkdir -p build/initramfs/apps/$$app/base; \
	    cp build/$$app build/initramfs/apps/$$app/base/main; \
	    printf 'name %s\nid org.mountyos.%s\nversion 0.0.1\narch x86_64\nentry main\n' "$$app" "$$app" \
	        > build/initramfs/apps/$$app/base/manifest; \
	done
	$(TAR) --format=ustar -cf build/initramfs.tar -C build/initramfs .

image: kernel build/initramfs.tar
	mkdir -p $(ROOT)/boot/limine $(ROOT)/EFI/BOOT
	cp $(ELF) build/initramfs.tar $(ROOT)/boot/
	cp boot/limine.conf $(LIMINE)/limine-bios.sys $(LIMINE)/limine-bios-cd.bin $(LIMINE)/limine-uefi-cd.bin $(ROOT)/boot/limine/
	cp $(LIMINE)/BOOTX64.EFI $(ROOT)/EFI/BOOT/
	cp $(LIMINE)/LICENSE $(ROOT)/boot/limine/
	xorriso -as mkisofs -quiet -V MOUNTYOS -b boot/limine/limine-bios-cd.bin \
	    -no-emul-boot -boot-load-size 4 -boot-info-table \
	    --efi-boot boot/limine/limine-uefi-cd.bin -efi-boot-part \
	    --efi-boot-image --protective-msdos-label $(ROOT) -o $(ISO)
	$(LIMINE)/limine bios-install $(ISO)

run: image
	$(QEMU) -m 256M -cdrom $(ISO) -boot d -serial stdio -nic none -no-reboot

test: image test-vfs test-elf test-tar test-libmounty test-libmpm test-shell-lang
	rustc --edition 2021 --test tests/terminal.rs -o build/terminal-tests
	build/terminal-tests
	python3 tests/boot.py $(ISO) --qemu $(QEMU)
	python3 tests/boot.py $(ISO) --qemu $(QEMU) --serial-only --ram 64M
	python3 tests/boot.py $(ISO) --qemu $(QEMU) --serial-only --ram 16M

test-panic:
	$(MAKE) image FEATURES="--features panic-test" ISO=build/panic.iso
	python3 tests/boot.py build/panic.iso --qemu $(QEMU) --panic
	python3 tests/boot.py build/panic.iso --qemu $(QEMU) --panic --serial-only

test-exceptions:
	$(MAKE) image FEATURES="--features divide-test" ISO=build/divide.iso
	python3 tests/boot.py build/divide.iso --qemu $(QEMU) --divide
	$(MAKE) image FEATURES="--features fault-test" ISO=build/fault.iso
	python3 tests/boot.py build/fault.iso --qemu $(QEMU) --fault

STANDALONE_RS := userspace/init/main.rs $(SHELL_SRCS) userspace/utils/echo.rs \
    userspace/utils/mpm.rs userspace/utils/cat.rs userspace/utils/wc.rs \
    userspace/utils/head.rs userspace/utils/grep.rs userspace/daemons/logd.rs \
    tests/elf.rs tests/libmounty.rs tests/libmpm.rs tests/ring3.rs tests/shell.rs tests/tar.rs \
    tests/terminal.rs tests/vfs.rs

fmt-check:
	cargo fmt --all -- --check
	rustfmt --edition 2021 --check $(STANDALONE_RS)

clean:
	rm -rf build target

.PHONY: tty tty-image test-tty test-shell
tty-image:
	$(MAKE) image FEATURES="--features tty-echo" ISO=build/tty.iso

tty: tty-image
	$(QEMU) -m 256M -cdrom build/tty.iso -boot d -display none -monitor none -serial stdio -nic none -no-reboot

test-tty: tty-image
	python3 tests/boot.py build/tty.iso --qemu $(QEMU) --echo

test-shell: image
	python3 tests/boot.py $(ISO) --qemu $(QEMU) --shell

.PHONY: test-vfs
test-vfs:
	mkdir -p build
	rustc --edition 2021 --crate-name mounty_abi --crate-type rlib abi/src/lib.rs -o build/libmounty_abi.rlib
	rustc --edition 2021 --test tests/vfs.rs --extern mounty_abi=build/libmounty_abi.rlib -o build/vfs-tests
	build/vfs-tests

.PHONY: test-elf test-tar test-libmounty test-libmpm test-shell-lang
test-elf:
	mkdir -p build
	rustc --edition 2021 --test tests/elf.rs -o build/elf-tests
	build/elf-tests

test-tar:
	mkdir -p build
	rustc --edition 2021 --test tests/tar.rs -o build/tar-tests
	build/tar-tests

test-libmounty:
	mkdir -p build
	rustc --edition 2021 --crate-name mounty_abi --crate-type rlib abi/src/lib.rs -o build/libmounty_abi.rlib
	rustc --edition 2021 --crate-name libmounty --crate-type rlib \
	    --extern mounty_abi=build/libmounty_abi.rlib \
	    userspace/libs/libmounty/src/lib.rs -o build/liblibmounty.rlib
	rustc --edition 2021 --test tests/libmounty.rs -L dependency=build \
	    --extern libmounty=build/liblibmounty.rlib -o build/libmounty-tests
	build/libmounty-tests

test-libmpm:
	mkdir -p build
	rustc --edition 2021 --crate-name mounty_abi --crate-type rlib abi/src/lib.rs -o build/libmounty_abi.rlib
	rustc --edition 2021 --crate-name libmounty --crate-type rlib \
	    --extern mounty_abi=build/libmounty_abi.rlib \
	    userspace/libs/libmounty/src/lib.rs -o build/liblibmounty.rlib
	rustc --edition 2021 --cfg 'feature="alloc"' --crate-name libmpm --crate-type rlib \
	    -L dependency=build --extern libmounty=build/liblibmounty.rlib \
	    userspace/libs/libmpm/src/lib.rs -o build/liblibmpm.rlib
	rustc --edition 2021 --test tests/libmpm.rs -L dependency=build \
	    --extern libmpm=build/liblibmpm.rlib -o build/libmpm-tests
	build/libmpm-tests

test-shell-lang:
	mkdir -p build
	rustc --edition 2021 --test tests/shell.rs -o build/shell-tests
	build/shell-tests
