/* SPDX-License-Identifier: GPL-3.0-only */
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <cpuid.h>
#include <limine.h>

#define MAX_CPUS 16

struct __attribute__((packed)) descriptor {
    uint16_t limit;
    uintptr_t base;
};
struct __attribute__((packed)) task_state {
    uint32_t reserved;
    uint64_t rsp[3], reserved1, ist[7], reserved2;
    uint16_t reserved3, iomap;
};
struct __attribute__((packed)) gate {
    uint16_t low, selector;
    uint8_t ist, flags;
    uint16_t middle;
    uint32_t high, zero;
};
_Static_assert(sizeof(struct task_state) == 104, "TSS layout");
_Static_assert(sizeof(struct gate) == 16, "IDT gate layout");

/* Per-CPU state addressed via IA32_GS_BASE while in Ring 0.
 * Offsets 0, 8, 16, and 24 are referenced directly from interrupts.S and cpu_current_id. */
struct __attribute__((aligned(64))) cpu_local {
    uint64_t kernel_rsp;
    uint64_t user_rsp;
    uint64_t entry_top;
    uint32_t cpu_id;
    uint32_t lapic_id;
    struct task_state tss;
    uint64_t gdt[7] __attribute__((aligned(16)));
};
_Static_assert(offsetof(struct cpu_local, kernel_rsp) == 0, "kernel_rsp offset");
_Static_assert(offsetof(struct cpu_local, user_rsp) == 8, "user_rsp offset");
_Static_assert(offsetof(struct cpu_local, entry_top) == 16, "entry_top offset");
_Static_assert(offsetof(struct cpu_local, cpu_id) == 24, "cpu_id offset");

extern void load_segments(const struct descriptor *gdtr);
extern const uintptr_t vector_table[256];
extern void syscall_entry(void);
extern void jump_with_stack(uintptr_t stack_top, uint32_t arg, void (*entry)(uint32_t))
    __attribute__((noreturn));
extern void ap_rust_main(uint32_t cpu_id) __attribute__((noreturn));
extern uint32_t smp_bsp_lapic_id(void);

static struct cpu_local cpus[MAX_CPUS];
static struct gate idt[256] __attribute__((aligned(16)));
static uint8_t bsp_emergency[3][16384] __attribute__((aligned(16)));
static uint8_t bsp_entry_stack[16384] __attribute__((aligned(16)));
static uintptr_t ap_run_top[MAX_CPUS];
static uintptr_t ap_entry_top[MAX_CPUS];
static uintptr_t ap_ist_top[MAX_CPUS][3];
static uintptr_t smp_kernel_cr3 = 0;
static volatile bool percpu_ready = false;

uint64_t read_msr(uint32_t reg) {
    uint32_t a, d;
    __asm__ volatile ("rdmsr" : "=a"(a), "=d"(d) : "c"(reg));
    return ((uint64_t)d << 32) | a;
}

void write_msr(uint32_t reg, uint64_t value) {
    __asm__ volatile ("wrmsr" : : "c"(reg), "a"((uint32_t)value),
                      "d"((uint32_t)(value >> 32)) : "memory");
}

bool cpu_has_apic(void) {
    uint32_t a, b, c, d;
    return __get_cpuid(1, &a, &b, &c, &d) && (d & (1u << 9));
}

void cpu_init_tables(
    uint32_t id,
    uint32_t lapic_id,
    uintptr_t entry_top,
    uintptr_t ist1_top,
    uintptr_t ist2_top,
    uintptr_t ist3_top
) {
    if (id >= MAX_CPUS) return;
    struct cpu_local *cpu = &cpus[id];
    cpu->kernel_rsp = 0;
    cpu->user_rsp = 0;
    cpu->entry_top = entry_top;
    cpu->cpu_id = id;
    cpu->lapic_id = lapic_id;

    cpu->tss = (struct task_state){0};
    cpu->tss.rsp[0] = entry_top;
    cpu->tss.iomap = sizeof cpu->tss;
    cpu->tss.ist[0] = ist1_top;
    cpu->tss.ist[1] = ist2_top;
    cpu->tss.ist[2] = ist3_top;

    cpu->gdt[0] = 0;
    cpu->gdt[1] = 0x00af9a000000ffffULL; /* CPL0 code 0x08 */
    cpu->gdt[2] = 0x00cf92000000ffffULL; /* CPL0 data 0x10 */
    uintptr_t base = (uintptr_t)&cpu->tss;
    cpu->gdt[3] = (sizeof cpu->tss - 1) | ((base & 0xffffff) << 16)
                | (0x89ULL << 40) | ((base & 0xff000000) << 32);
    cpu->gdt[4] = base >> 32;
    cpu->gdt[5] = 0x00cff2000000ffffULL; /* CPL3 data 0x2b */
    cpu->gdt[6] = 0x00affa000000ffffULL; /* CPL3 code 0x33 */

    const struct descriptor gdtr = {sizeof cpu->gdt - 1, (uintptr_t)cpu->gdt};
    load_segments(&gdtr);

    /* load_segments zeroes %gs (clearing GS_BASE); install per-CPU GS_BASE right after. */
    write_msr(0xc0000101u, (uintptr_t)cpu); /* IA32_GS_BASE */
    write_msr(0xc0000102u, 0);              /* IA32_KERNEL_GS_BASE */

    const struct descriptor idtr = {sizeof idt - 1, (uintptr_t)idt};
    __asm__ volatile ("lidt %0" : : "m"(idtr) : "memory");
}

void tables_init(void) {
    for (unsigned i = 0; i < 256; ++i) {
        uintptr_t pc = vector_table[i];
        // Dedicated double fault, NMI and machine check stacks.
        uint8_t ist = i == 8 ? 1 : i == 2 ? 2 : i == 18 ? 3 : 0;
        idt[i] = (struct gate){pc, 0x08, ist, 0x8e, pc >> 16, pc >> 32, 0};
    }
    cpu_init_tables(
        0,
        smp_bsp_lapic_id(),
        (uintptr_t)bsp_entry_stack + sizeof bsp_entry_stack,
        (uintptr_t)bsp_emergency[0] + sizeof bsp_emergency[0],
        (uintptr_t)bsp_emergency[1] + sizeof bsp_emergency[1],
        (uintptr_t)bsp_emergency[2] + sizeof bsp_emergency[2]
    );
    percpu_ready = true;
}

uint32_t cpu_current_id(void) {
    if (!percpu_ready) return 0;
    uint32_t id;
    __asm__ volatile ("movl %%gs:24, %0" : "=r"(id));
    return id;
}

uint64_t irq_save(void) {
    uint64_t flags;
    __asm__ volatile ("pushfq; popq %0; cli" : "=r"(flags) : : "memory");
    return flags;
}

void irq_restore(uint64_t flags) {
    if (flags & (1u << 9)) __asm__ volatile ("sti" : : : "memory");
}

void wait_interrupt(void) {
    __asm__ volatile ("sti; hlt" : : : "memory");
}

void thread_exit(void) {
    __asm__ volatile ("cli; int $0xf0" : : : "memory");
    __builtin_unreachable();
}

uintptr_t fault_address(void) {
    uintptr_t address;
    __asm__ volatile ("mov %%cr2, %0" : "=r"(address));
    return address;
}

void test_breakpoint(void) { __asm__ volatile ("int3"); }
void test_divide(void) {
    __asm__ volatile ("xor %%edx, %%edx; div %%edx" : : : "rax", "rdx", "cc");
}
void test_page_fault(uintptr_t page) {
    (void)*(volatile uint64_t *)page;
}

// Require four levels and NX for kernel-owned data pages; enable SMEP/UMIP when available.
bool paging_prepare(void) {
    uint64_t cr4, cr0;
    uint32_t a, b, c, d;
    __asm__ volatile ("mov %%cr4,%0" : "=r"(cr4));
    if ((cr4 & (1u << 12)) || !__get_cpuid(0x80000001, &a, &b, &c, &d)
        || !(d & (1u << 20))) return false;
    if (__get_cpuid_max(0, NULL) >= 7 && __get_cpuid_count(7, 0, &a, &b, &c, &d)) {
        uint64_t extra = 0;
        if (b & (1u << 7)) extra |= (1ULL << 20);  /* CR4.SMEP */
        if (c & (1u << 2)) extra |= (1ULL << 11);  /* CR4.UMIP */
        if (extra) {
            cr4 |= extra;
            __asm__ volatile ("mov %0,%%cr4" : : "r"(cr4) : "memory");
        }
    }
    __asm__ volatile ("rdmsr" : "=a"(a), "=d"(d) : "c"(0xc0000080u));
    __asm__ volatile ("wrmsr" : : "a"(a | (1u << 11)), "d"(d), "c"(0xc0000080u) : "memory");
    __asm__ volatile ("mov %%cr0,%0" : "=r"(cr0));
    __asm__ volatile ("mov %0,%%cr0" : : "r"(cr0 | (1u << 16)) : "memory");
    return true;
}

uintptr_t active_root(void) {
    uintptr_t root;
    __asm__ volatile ("mov %%cr3,%0" : "=r"(root));
    return root & 0x000ffffffffff000ULL;
}
void activate_root(uintptr_t root) {
    __asm__ volatile ("mov %0,%%cr3" : : "r"(root) : "memory");
}
void invalidate_page(uintptr_t address) {
    __asm__ volatile ("invlpg (%0)" : : "r"(address) : "memory");
}
void flush_tlb_all(void) {
    uintptr_t root = active_root();
    activate_root(root);
}

bool syscall_init(void) {
    uint32_t a, b, c, d;
    if (!__get_cpuid(0x80000001, &a, &b, &c, &d) || !(d & (1u << 11)))
        return false;
    // SYSCALL loads CS=8 and SS=16. Always return via the checked IRET frame.
    write_msr(0xc0000081, (0x20ULL << 48) | (8ULL << 32));
    write_msr(0xc0000082, (uintptr_t)syscall_entry);
    write_msr(0xc0000084, 0xffffffffu); // clear IF, TF, DF, AC and NT on entry
    __asm__ volatile ("rdmsr" : "=a"(a), "=d"(d) : "c"(0xc0000080u));
    write_msr(0xc0000080, ((uint64_t)d << 32) | a | 1); // EFER.SCE
    return true;
}

void smp_configure_ap(
    uint32_t logical_id,
    uintptr_t kernel_cr3,
    uintptr_t run_top,
    uintptr_t entry_top,
    uintptr_t ist1_top,
    uintptr_t ist2_top,
    uintptr_t ist3_top
) {
    if (logical_id == 0 || logical_id >= MAX_CPUS) return;
    __atomic_store_n(&smp_kernel_cr3, kernel_cr3, __ATOMIC_RELEASE);
    ap_run_top[logical_id] = run_top;
    ap_entry_top[logical_id] = entry_top;
    ap_ist_top[logical_id][0] = ist1_top;
    ap_ist_top[logical_id][1] = ist2_top;
    ap_ist_top[logical_id][2] = ist3_top;
}

void ap_trampoline(struct limine_smp_info *info) {
    uint32_t id = (uint32_t)info->extra_argument;
    uint32_t lapic_id = info->lapic_id;
    if (id == 0 || id >= MAX_CPUS || !paging_prepare()) {
        for (;;) __asm__ volatile ("cli; hlt");
    }
    /* EFER.NXE and CR0.WP are enabled before loading our NX kernel page tables. */
    activate_root(__atomic_load_n(&smp_kernel_cr3, __ATOMIC_ACQUIRE));
    cpu_init_tables(
        id,
        lapic_id,
        ap_entry_top[id],
        ap_ist_top[id][0],
        ap_ist_top[id][1],
        ap_ist_top[id][2]
    );
    if (!syscall_init()) {
        for (;;) __asm__ volatile ("cli; hlt");
    }
    jump_with_stack(ap_run_top[id], id, ap_rust_main);
}
