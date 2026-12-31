/* SPDX-License-Identifier: GPL-3.0-only */
#include <limine.h>
#include <stdbool.h>
#include <stddef.h>

#define REQUEST(section_name) __attribute__((used, section(section_name)))
REQUEST(".limine_requests_start") static volatile LIMINE_REQUESTS_START_MARKER
REQUEST(".limine_requests") static volatile LIMINE_BASE_REVISION(3)
REQUEST(".limine_requests") static volatile struct limine_framebuffer_request screen = {
    .id = LIMINE_FRAMEBUFFER_REQUEST,
    .revision = 0,
    .response = NULL
};
REQUEST(".limine_requests") static volatile struct limine_module_request modules = {
    .id = LIMINE_MODULE_REQUEST
};
REQUEST(".limine_requests") static volatile struct limine_smp_request smp_request = {
    .id = LIMINE_SMP_REQUEST,
    .revision = 0,
    .response = NULL,
    .flags = 0
};
REQUEST(".limine_requests_end") static volatile LIMINE_REQUESTS_END_MARKER

bool boot_supported(void) {
    return LIMINE_BASE_REVISION_SUPPORTED;
}

const uint8_t *boot_module(size_t *size) {
    const struct limine_module_response *response = modules.response;
    if (!response || !response->module_count || !response->modules) return NULL;
    const struct limine_file *file = response->modules[0];
    if (!file || !file->address || file->size > UINTPTR_MAX - (uintptr_t)file->address)
        return NULL;
    *size = file->size;
    return file->address;
}

enum { COM1 = 0x3f8, KBD_DATA = 0x60, KBD_STATUS = 0x64, CMOS_ADDR = 0x70, CMOS_DATA = 0x71 };

static inline void outb(uint16_t port, uint8_t value) {
    __asm__ volatile ("outb %0, %1" : : "a"(value), "Nd"(port));
}

static inline uint8_t inb(uint16_t port) {
    uint8_t value;
    __asm__ volatile ("inb %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static uint8_t cmos_read(uint8_t reg) {
    outb(CMOS_ADDR, reg & 0x7f);
    return inb(CMOS_DATA);
}

static bool valid_bcd(uint8_t v) {
    return (v & 0x0f) <= 9 && (v >> 4) <= 9;
}

static uint8_t bcd_to_bin(uint8_t v) {
    return (uint8_t)((v & 0x0f) + ((v >> 4) * 10));
}

static bool rtc_wait_ready(void) {
    for (unsigned i = 0; i < 512; ++i) {
        uint8_t reg_a = cmos_read(0x0a);
        if (reg_a == 0xff) return false;
        if ((reg_a & 0x80) == 0) return true;
    }
    return false;
}

static uint8_t days_in_month(uint16_t year, uint8_t month) {
    static const uint8_t days[12] = { 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31 };
    if (month < 1 || month > 12) return 0;
    if (month == 2 && ((year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)))
        return 29;
    return days[month - 1];
}

bool rtc_read(
    uint16_t *year, uint8_t *month, uint8_t *day,
    uint8_t *hour, uint8_t *min, uint8_t *sec
) {
    if (!year || !month || !day || !hour || !min || !sec) return false;
    uint8_t s = 0, m = 0, h = 0, d = 0, mo = 0, y = 0, c = 0, reg_b = 0;
    bool synced = false;
    for (unsigned attempt = 0; attempt < 4; ++attempt) {
        if (!rtc_wait_ready()) return false;
        uint8_t s1 = cmos_read(0x00), m1 = cmos_read(0x02), h1 = cmos_read(0x04);
        uint8_t d1 = cmos_read(0x07), mo1 = cmos_read(0x08), y1 = cmos_read(0x09);
        uint8_t c1 = cmos_read(0x32), b1 = cmos_read(0x0b);
        if (b1 == 0xff && s1 == 0xff && m1 == 0xff) return false;

        if (!rtc_wait_ready()) return false;
        uint8_t s2 = cmos_read(0x00), m2 = cmos_read(0x02), h2 = cmos_read(0x04);
        uint8_t d2 = cmos_read(0x07), mo2 = cmos_read(0x08), y2 = cmos_read(0x09);
        uint8_t c2 = cmos_read(0x32), b2 = cmos_read(0x0b);
        if (s1 == s2 && m1 == m2 && h1 == h2 && d1 == d2
            && mo1 == mo2 && y1 == y2 && c1 == c2 && b1 == b2) {
            s = s1; m = m1; h = h1; d = d1; mo = mo1; y = y1; c = c1; reg_b = b1;
            synced = true;
            break;
        }
    }
    if (!synced) return false;

    bool binary = (reg_b & 0x04) != 0;
    bool mode24 = (reg_b & 0x02) != 0;
    bool pm = !mode24 && (h & 0x80) != 0;
    uint8_t raw_h = mode24 ? h : (uint8_t)(h & 0x7f);

    if (!binary) {
        if (!valid_bcd(s) || !valid_bcd(m) || !valid_bcd(raw_h)
            || !valid_bcd(d) || !valid_bcd(mo) || !valid_bcd(y))
            return false;
        s = bcd_to_bin(s);
        m = bcd_to_bin(m);
        raw_h = bcd_to_bin(raw_h);
        d = bcd_to_bin(d);
        mo = bcd_to_bin(mo);
        y = bcd_to_bin(y);
        c = (c != 0 && valid_bcd(c)) ? bcd_to_bin(c) : 0;
    } else if (y > 99) {
        return false;
    }

    if (!mode24) {
        if (raw_h < 1 || raw_h > 12) return false;
        h = pm ? (raw_h == 12 ? 12 : (uint8_t)(raw_h + 12))
               : (raw_h == 12 ? 0 : raw_h);
    } else {
        h = raw_h;
    }

    uint16_t full_year = (c >= 19 && c <= 99)
        ? (uint16_t)((uint16_t)c * 100u + y)
        : (uint16_t)(y >= 70 ? 1900u + y : 2000u + y);

    uint8_t max_day = days_in_month(full_year, mo);
    if (max_day == 0 || d < 1 || d > max_day || h > 23 || m > 59 || s > 59)
        return false;

    *year = full_year;
    *month = mo;
    *day = d;
    *hour = h;
    *min = m;
    *sec = s;
    return true;
}

void serial_init(void) {
    outb(COM1 + 1, 0);
    outb(COM1 + 3, 0x80);
    outb(COM1, 1);          /* 115200 baud */
    outb(COM1 + 1, 0);
    outb(COM1 + 3, 3);      /* 8N1 */
    outb(COM1 + 2, 0xc7);
    outb(COM1 + 4, 0x0b);   /* DTR, RTS, OUT2 (IRQ enable) */
}

void serial_put(uint8_t byte) {
    /* A missing UART must not prevent framebuffer output. */
    for (unsigned i = 0; i < 65536; ++i) {
        uint8_t status = inb(COM1 + 5);
        if (status == 0xff) return;
        if (status & 0x20) {
            outb(COM1, byte);
            return;
        }
    }
}

/* Keep the bootloader's pitch and RGB layout inside the HAL. */
static struct limine_framebuffer *fb;

bool screen_init(uint32_t *width, uint32_t *height) {
    if (!boot_supported()) return false;
    struct limine_framebuffer_response *response = screen.response;
    if (!response || !response->framebuffer_count || !response->framebuffers)
        return false;
    struct limine_framebuffer *f = response->framebuffers[0];
    if (!f || !f->address || f->memory_model != LIMINE_FRAMEBUFFER_RGB ||
        f->bpp != 32 || (uintptr_t)f->address % 4 || f->pitch % 4 ||
        f->width < 128 || f->width > 16384 || f->height < 80 || f->height > 16384 ||
        f->pitch < 4 * f->width || f->pitch > (UINTPTR_MAX - (uintptr_t)f->address) / f->height ||
        f->red_mask_size != 8 || f->green_mask_size != 8 || f->blue_mask_size != 8 ||
        f->red_mask_shift > 24 || f->green_mask_shift > 24 || f->blue_mask_shift > 24)
        return false;
    fb = f;
    *width = f->width;
    *height = f->height;
    return true;
}

void screen_rect(uint32_t x, uint32_t y, uint32_t w, uint32_t h, uint32_t rgb) {
    if (!fb || x >= fb->width || y >= fb->height) return;
    if (w > fb->width - x) w = fb->width - x;
    if (h > fb->height - y) h = fb->height - y;
    uint32_t pixel = ((rgb >> 16 & 255) << fb->red_mask_shift)
                   | ((rgb >> 8 & 255) << fb->green_mask_shift)
                   | ((rgb & 255) << fb->blue_mask_shift);
    for (uint32_t i = 0; i < h; ++i) {
        volatile uint32_t *row = (volatile uint32_t *)
            ((uint8_t *)fb->address + (y + i) * fb->pitch);
        for (uint32_t j = 0; j < w; ++j) row[x + j] = pixel;
    }
}

/* Move the text viewport up, preserving the header and any line padding. */
void screen_scroll(uint32_t top, uint32_t end, uint32_t rows, uint32_t bg) {
    if (!fb || top >= end || end > fb->height || !rows || rows > end - top)
        return;
    volatile uint8_t *base = fb->address;
    for (uint32_t y = top; y < end - rows; ++y) {
        volatile uint32_t *dst = (volatile uint32_t *)(base + y * fb->pitch);
        volatile uint32_t *src = (volatile uint32_t *)(base + (y + rows) * fb->pitch);
        for (uint32_t x = 0; x < fb->width; ++x) dst[x] = src[x];
    }
    screen_rect(0, end - rows, fb->width, rows, bg);
}

int serial_read(void) {
    uint8_t status = inb(COM1 + 5);
    if (status != 0xff && (status & 1)) return inb(COM1);
    return -1;
}

int kbd_read(void) {
    for (unsigned i = 0; i < 16; ++i) {
        uint8_t status = inb(KBD_STATUS);
        if (status == 0xff || !(status & 1)) return -1;
        uint8_t data = inb(KBD_DATA);
        if (!(status & 0x20)) return data;
    }
    return -1;
}

REQUEST(".limine_requests") static volatile struct limine_memmap_request memory_map = {
    .id = LIMINE_MEMMAP_REQUEST
};
REQUEST(".limine_requests") static volatile struct limine_hhdm_request direct_map = {
    .id = LIMINE_HHDM_REQUEST
};

size_t memory_info(uintptr_t *offset) {
    if (!memory_map.response || !direct_map.response) return 0;
    *offset = direct_map.response->offset;
    return memory_map.response->entry_count;
}

bool usable_region(size_t index, uintptr_t *start, uintptr_t *length) {
    if (!memory_map.response || !memory_map.response->entries
        || index >= memory_map.response->entry_count)
        return false;
    const struct limine_memmap_entry *entry = memory_map.response->entries[index];
    if (!entry || entry->type != LIMINE_MEMMAP_USABLE) return false;
    *start = entry->base;
    *length = entry->length;
    return true;
}

static void pic_write(uint16_t port, uint8_t value) {
    outb(port, value);
    outb(0x80, 0);
}

void timer_init(void) {
    // Cascaded 8259 PIC, IRQ0..15 at vectors 32..47.
    pic_write(0x20, 0x11); pic_write(0xa0, 0x11);
    pic_write(0x21, 32);   pic_write(0xa1, 40);
    pic_write(0x21, 4);    pic_write(0xa1, 2);
    pic_write(0x21, 1);    pic_write(0xa1, 1);
    pic_write(0x21, 0xff); pic_write(0xa1, 0xff);
    // PIT channel 0, rate generator, approximately 100 Hz.
    const uint16_t divisor = 11932;
    outb(0x43, 0x34);
    outb(0x40, divisor & 0xff);
    outb(0x40, divisor >> 8);
    // Enable COM1 received-data interrupt (IRQ4) after draining stale input.
    if (inb(COM1 + 5) != 0xff) {
        for (unsigned i = 0; i < 256 && (inb(COM1 + 5) & 1); ++i)
            (void)inb(COM1);
        outb(COM1 + 1, 0x01);
    }
    // Drain stale PS/2 keyboard output before unmasking IRQ1.
    if (inb(KBD_STATUS) != 0xff) {
        for (unsigned i = 0; i < 32 && (inb(KBD_STATUS) & 1); ++i)
            (void)inb(KBD_DATA);
    }
    // Unmask IRQ0 (PIT), IRQ1 (PS/2 keyboard), and IRQ4 (COM1).
    outb(0x21, 0xec);
}
void timer_eoi(void) { outb(0x20, 0x20); }
bool pic_irq7_in_service(void) {
    outb(0x20, 0x0b);
    return (inb(0x20) & 0x80) != 0;
}

extern void ap_trampoline(struct limine_smp_info *info);

uint32_t smp_cpu_count(void) {
    const struct limine_smp_response *resp = smp_request.response;
    if (!resp || resp->cpu_count == 0) return 1;
    return resp->cpu_count > UINT32_MAX ? UINT32_MAX : (uint32_t)resp->cpu_count;
}

uint32_t smp_bsp_lapic_id(void) {
    const struct limine_smp_response *resp = smp_request.response;
    return resp ? resp->bsp_lapic_id : 0;
}

bool smp_cpu_lapic_id(uint32_t index, uint32_t *out) {
    const struct limine_smp_response *resp = smp_request.response;
    if (!resp || index >= resp->cpu_count || !resp->cpus || !resp->cpus[index])
        return false;
    *out = resp->cpus[index]->lapic_id;
    return true;
}

void smp_start_ap(uint32_t index, uint32_t logical_id) {
    const struct limine_smp_response *resp = smp_request.response;
    if (!resp || logical_id == 0 || logical_id >= 16 || index >= resp->cpu_count
        || !resp->cpus || !resp->cpus[index])
        return;
    struct limine_smp_info *info = resp->cpus[index];
    info->extra_argument = (uint64_t)logical_id;
    __atomic_store_n(&info->goto_address, ap_trampoline, __ATOMIC_RELEASE);
}
