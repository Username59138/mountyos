/* SPDX-License-Identifier: GPL-3.0-only */
#include <stdint.h>
#include <stdbool.h>
#include <cpuid.h>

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

extern void load_segments(const struct descriptor *gdtr);
extern const uintptr_t vector_table[256];
extern uint8_t user_entry_top[];
extern void syscall_entry(void);
static struct task_state tss;
static uint64_t gdt[7] __attribute__((aligned(16))) = {
    0, 0x00af9a000000ffffULL, 0x00cf92000000ffffULL, 0, 0,
    0x00cff2000000ffffULL, 0x00affa000000ffffULL // CPL3 data 0x2b, code 0x33
};
static struct gate idt[256] __attribute__((aligned(16)));
static uint8_t emergency[3][16384] __attribute__((aligned(16)));

void tables_init(void) {
    tss.rsp[0] = (uintptr_t)user_entry_top;
    tss.iomap = sizeof tss;
    for (unsigned i = 0; i < 3; ++i)
        tss.ist[i] = (uintptr_t)emergency[i] + sizeof emergency[i];

    uintptr_t base = (uintptr_t)&tss;
    gdt[3] = (sizeof tss - 1) | ((base & 0xffffff) << 16)
           | (0x89ULL << 40) | ((base & 0xff000000) << 32);
    gdt[4] = base >> 32;
    const struct descriptor gdtr = {sizeof gdt - 1, (uintptr_t)gdt};
    load_segments(&gdtr);

    for (unsigned i = 0; i < 256; ++i) {
        uintptr_t pc = vector_table[i];
        // Dedicated double fault, NMI and machine check stacks.
        uint8_t ist = i == 8 ? 1 : i == 2 ? 2 : i == 18 ? 3 : 0;
        idt[i] = (struct gate){pc, 0x08, ist, 0x8e, pc >> 16, pc >> 32, 0};
    }
    const struct descriptor idtr = {sizeof idt - 1, (uintptr_t)idt};
    __asm__ volatile ("lidt %0" : : "m"(idtr) : "memory");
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

// Require four levels and NX for kernel-owned data pages.
bool paging_prepare(void) {
    uint64_t cr4, cr0;
    uint32_t a, b, c, d;
    __asm__ volatile ("mov %%cr4,%0" : "=r"(cr4));
    if ((cr4 & (1u << 12)) || !__get_cpuid(0x80000001, &a, &b, &c, &d)
        || !(d & (1u << 20))) return false;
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

static void write_msr(uint32_t reg, uint64_t value) {
    __asm__ volatile ("wrmsr" : : "c"(reg), "a"((uint32_t)value),
                      "d"((uint32_t)(value >> 32)) : "memory");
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
