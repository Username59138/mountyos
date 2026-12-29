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
    /* User traps resume the suspended kernel caller, never the kernel
     * thread switch path. NMI, double fault and machine check stay fatal. */
    testb $3, 144(%rsp)
    jz .Lkernel
    cmpq $2, 120(%rsp)
    je .Lkernel
    cmpq $8, 120(%rsp)
    je .Lkernel
    cmpq $18, 120(%rsp)
    jne .Luser_trap
.Lkernel:
    movq %rsp, %rdi
    andq $-16, %rsp
    call interrupt_dispatch
    movq %rax, %rsp
.Lrestore:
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

/* One synchronous CPL3 invocation on the bootstrap CPU. IF is clear
 * during transitions. RDI = private CR3, RSI = in/out Frame in kernel RAM. */
.global user_enter
.type user_enter, @function
user_enter:
    pushq %rbp
    pushq %rbx
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    movq %cr3, %rax
    pushq %rax
    movq %cr0, %rax
    pushq %rax
    orq $8, %rax          /* TS: no shared FPU/SIMD state in this integer ABI */
    movq %rax, %cr0
    pushq %rsi
    movq %rsp, .Lkernel_rsp(%rip)
    movw $0x2b, %ax
    movw %ax, %ds
    movw %ax, %es
    movq %rdi, %cr3
    movq %rsi, %rsp
    jmp .Lrestore

/* Unlike an interrupt gate, SYSCALL leaves RSP under user control.
 * Save the value without dereferencing it. Build the same frame as the IDT. */
.global syscall_entry
.type syscall_entry, @function
syscall_entry:
    movq %rsp, .Luser_rsp(%rip)
    leaq user_entry_top(%rip), %rsp
    pushq $0x2b
    pushq .Luser_rsp(%rip)
    pushq %r11
    pushq $0x33
    pushq %rcx
    pushq $0
    pushq $256            /* synthetic syscall vector */
    jmp interrupt_common

.Luser_trap:
    movq %rsp, %rsi
    movq .Lkernel_rsp(%rip), %rsp
    popq %rdi
    popq %rax
    movq %rax, %cr0
    popq %rax
    movq %rax, %cr3
    movw $0x10, %ax
    movw %ax, %ss
    movw %ax, %ds
    movw %ax, %es
    xorw %ax, %ax
    movw %ax, %fs
    movw %ax, %gs
    movl $22, %ecx
    rep movsq
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbx
    popq %rbp
    ret

.bss
.balign 16
.Lkernel_rsp: .quad 0
.Luser_rsp: .quad 0
    .skip 16384
.global user_entry_top
user_entry_top:
.section .note.GNU-stack,"",@progbits
