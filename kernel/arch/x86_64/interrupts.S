/* SPDX-License-Identifier: GPL-3.0-only */
.section .text
.global load_segments
.type load_segments, @function
load_segments:
    lgdt (%rdi)
    pushq $0x08
    leaq 1f(%rip), %rax
    pushq %rax
    lretq
1:  movw $0x10, %ax
    movw %ax, %ss
    movw %ax, %ds
    movw %ax, %es
    xorw %ax, %ax
    movw %ax, %fs
    movw %ax, %gs
    movw $0x18, %ax
    ltr %ax
    ret

/* Keep a uniform stack layout, including for exceptions with a CPU error code. */
.section .rodata
.balign 8
.global vector_table
vector_table:
.text
.altmacro
.macro vector n
    .pushsection .rodata
    .quad isr_\n
    .popsection
isr_\n:
    .if !(\n == 8 || (\n >= 10 && \n <= 14) || \n == 17 || \n == 21 || \n == 29 || \n == 30)
        pushq $0
    .endif
    pushq $\n
    jmp interrupt_common
.endm
.set index, 0
.rept 256
    vector %index
    .set index, index+1
.endr
.noaltmacro

/* See Frame in interrupts.rs. All kernel code uses the integer-only ABI
 * with no red zone. The dispatcher may return another thread's frame. */
interrupt_common:
    cld
    pushq %rax
    pushq %rbx
    pushq %rcx
    pushq %rdx
    pushq %rsi
    pushq %rdi
    pushq %rbp
    pushq %r8
    pushq %r9
    pushq %r10
    pushq %r11
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    movq %rsp, %rdi
    andq $-16, %rsp
    call interrupt_dispatch
    movq %rax, %rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %r11
    popq %r10
    popq %r9
    popq %r8
    popq %rbp
    popq %rdi
    popq %rsi
    popq %rdx
    popq %rcx
    popq %rbx
    popq %rax
    addq $16, %rsp
    iretq
.section .note.GNU-stack,"",@progbits
