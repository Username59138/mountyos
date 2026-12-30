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
 * with no red zone. GS_BASE always points to this CPU's cpu_local in Ring 0
 * and KERNEL_GS_BASE holds it while in Ring 3. */
interrupt_common:
    cld
    /* Before pushing GPRs, saved CS is at 24(%rsp): [vec(0), err(8), rip(16), cs(24)]. */
    testb $3, 24(%rsp)
    jz .Lpush_all
    swapgs
.Lpush_all:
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
    jz .Lkernel_check_gs
    cmpq $2, 120(%rsp)
    je .Lkernel
    cmpq $8, 120(%rsp)
    je .Lkernel
    cmpq $18, 120(%rsp)
    jne .Luser_trap
    jmp .Lkernel
.Lkernel_check_gs:
    /* NMI, #DF or #MC can arrive at CPL0 while IA32_GS_BASE is swapped to user (0)
     * in user_enter or syscall_entry. Ensure kernel GS_BASE (high half) before
     * calling Rust fatal diagnostics. Vectors 2, 8 and 18 never return. */
    cmpq $2, 120(%rsp)
    je .Lensure_kernel_gs
    cmpq $8, 120(%rsp)
    je .Lensure_kernel_gs
    cmpq $18, 120(%rsp)
    jne .Lkernel
.Lensure_kernel_gs:
    movl $0xc0000101, %ecx
    rdmsr
    testl $0x80000000, %edx
    jnz .Lkernel
    swapgs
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

/* One synchronous CPL3 invocation on the current CPU. IF is clear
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
    movq %rsp, %gs:0      /* cpu_local.kernel_rsp */
    movw $0x2b, %ax
    movw %ax, %ds
    movw %ax, %es
    swapgs                /* expose user GS=0, stash cpu_local in KERNEL_GS_BASE */
    movq %rdi, %cr3
    movq %rsi, %rsp
    jmp .Lrestore

/* Unlike an interrupt gate, SYSCALL leaves RSP under user control.
 * Swap to kernel GS_BASE first, save user RSP without dereferencing it,
 * and build the same frame as the IDT. */
.global syscall_entry
.type syscall_entry, @function
syscall_entry:
    cld
    swapgs
    movq %rsp, %gs:8      /* cpu_local.user_rsp */
    movq %gs:16, %rsp     /* cpu_local.entry_top */
    pushq $0x2b
    pushq %gs:8
    pushq %r11
    pushq $0x33
    pushq %rcx
    pushq $0
    pushq $256            /* synthetic syscall vector */
    jmp .Lpush_all

.Luser_trap:
    movq %rsp, %rsi
    movq %gs:0, %rsp      /* cpu_local.kernel_rsp */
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
    /* Do NOT reload %gs here: writing 0 to %gs clears IA32_GS_BASE. */
    movl $22, %ecx
    rep movsq
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbx
    popq %rbp
    ret

/* Switch RSP to a fresh 16-byte aligned kernel stack and jump to entry(arg).
 * RDI = stack_top, ESI = arg, RDX = entry function pointer. */
.global jump_with_stack
.type jump_with_stack, @function
jump_with_stack:
    movq %rdi, %rsp
    andq $-16, %rsp
    movl %esi, %edi
    xorq %rbp, %rbp
    call *%rdx
1:  cli
    hlt
    jmp 1b

.section .note.GNU-stack,"",@progbits
