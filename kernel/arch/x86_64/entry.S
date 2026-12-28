/* SPDX-License-Identifier: GPL-3.0-only */
.section .text
.global _start
.type _start, @function
_start:
    cli
    cld
    leaq boot_stack_top(%rip), %rsp
    call kernel_main
.global halt_forever
.type halt_forever, @function
halt_forever:
    cli
1:  hlt
    jmp 1b
.section .note.GNU-stack,"",@progbits

.section .bss
.balign 4096
    .skip 65536
.global boot_stack_top
boot_stack_top:
