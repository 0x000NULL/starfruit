// cputest.z64: Starfruit's own VR4300 test ROM (MIT). Each check runs a few instructions and
// compares the result with what the hardware does, as recorded by the hardware-verified suites
// named beside it (Thar0/N64-CPU-Tests, nemu64-test) or, for rounding, by IEEE 754 itself. It
// reports through the emulator log (ISViewer): one "cputest: PASS name" or "cputest: FAIL name"
// line per check, then "cputest: done, P passed, F failed", and shows the totals on screen.

#include <libdragon.h>

static int passed, failed;

static void check(const char *name, uint64_t got, uint64_t want) {
    if (got == want) {
        passed++;
        debugf("cputest: PASS %s\n", name);
    } else {
        failed++;
        debugf("cputest: FAIL %s: %016llx, want %016llx\n", name, (unsigned long long)got,
               (unsigned long long)want);
    }
}

// ---- integer ------------------------------------------------------------------------------

// MULT reads all 64 bits of rs and the low 35 of rt, both signed (nemu64-test's MULT, and all of
// Thar0's mult records).
static void mult(uint64_t rs, uint64_t rt, uint64_t *hi, uint64_t *lo) {
    uint64_t h, l;
    __asm__ volatile("mult %2, %3\n\tmfhi %0\n\tmflo %1" : "=r"(h), "=r"(l) : "r"(rs), "r"(rt) : "hi", "lo");
    *hi = h;
    *lo = l;
}

static void test_integer(void) {
    uint64_t hi, lo;
    mult(0x000000EEFFFFFFFFull, 0x10, &hi, &lo);
    check("MULT rs beyond 32 bits: HI", hi, 0xEEF);
    check("MULT rs beyond 32 bits: LO", lo, 0xFFFFFFFFFFFFFFF0ull);
    mult(0x10, 0x000000EEFFFFFFFFull, &hi, &lo);
    check("MULT rt beyond 32 bits: HI", hi, 0xFFFFFFFFFFFFFFEFull);
    mult(0x12334, 0x00000FF012345678ull, &hi, &lo);
    check("MULT rt beyond 35 bits: HI", hi, 0x14B5);
    check("MULT rt beyond 35 bits: LO", lo, 0x30EBF860);

    // A partial LWR leaves the register's upper word alone (Thar0's lwr records).
    static volatile uint32_t word __attribute__((aligned(8))) = 0x11223344;
    uint64_t r = 0xAAAAAAAABBBBBBBBull;
    __asm__ volatile("lwr %0, 1(%1)" : "+r"(r) : "r"(&word) : "memory");
    check("LWR offset 1 keeps the upper word", r, 0xAAAAAAAABBBB1122ull);
}

// ---- COP1 ---------------------------------------------------------------------------------

#define FCSR_CAUSE(f) (((f) >> 12) & 0x3F)
#define CAUSE_I 0x01
#define CAUSE_O 0x04

// `insn` on $f0 (and $f2) into $f4 under rounding mode `rm`; returns $f4 (64 bits) and FCSR.
#define FPU_D(fn, insn, load)                                                                     \
    static uint64_t fn(uint64_t a, uint64_t b, uint32_t rm, uint32_t *fcsr) {                     \
        uint64_t r;                                                                               \
        uint32_t f, saved;                                                                        \
        __asm__ volatile("cfc1 %[s], $31\n\t"                                                     \
                         "ctc1 %[rm], $31\n\t"                                                    \
                         "dmtc1 %[a], $f0\n\t"                                                    \
                         "dmtc1 %[b], $f2\n\t"                                                    \
                         "nop\n\t" insn "\n\t"                                                    \
                         "nop\n\t" load " %[r], $f4\n\t"                                          \
                         "cfc1 %[f], $31\n\t"                                                     \
                         "ctc1 %[s], $31"                                                         \
                         : [r] "=&r"(r), [f] "=&r"(f), [s] "=&r"(saved)                           \
                         : [a] "r"(a), [b] "r"(b), [rm] "r"(rm)                                   \
                         : "$f0", "$f2", "$f4");                                                  \
        *fcsr = f;                                                                                \
        return r;                                                                                 \
    }

FPU_D(mul_d, "mul.d $f4, $f0, $f2", "dmfc1")
FPU_D(add_d, "add.d $f4, $f0, $f2", "dmfc1")
FPU_D(cvt_s_d, "cvt.s.d $f4, $f0", "mfc1")

static void test_cop1(void) {
    uint32_t fcsr;
    // Rounding up a product just above the smallest normal: the exact product lies below the
    // rounded-to-nearest one, so upward rounding takes the lower neighbour (IEEE 754).
    uint64_t r = mul_d(0x004AEE18AF38A124ull, 0xBFED765E9C4E7FC7ull, 2, &fcsr);
    check("MUL.D rounding up near the smallest normal", r, 0x8048CB63F8C4BDCBull);
    check("MUL.D rounding up near the smallest normal: cause", FCSR_CAUSE(fcsr), CAUSE_I);

    // Just above the largest single, but within half an ulp: rounds to it, inexact only
    // (nemu64-test's CVT.S.fmt).
    r = cvt_s_d(0x47EFFFFFE225E4D1ull, 0, 0, &fcsr);
    check("CVT.S.D just above FLT_MAX", r & 0xFFFFFFFF, 0x7F7FFFFF);
    check("CVT.S.D just above FLT_MAX: cause", FCSR_CAUSE(fcsr), CAUSE_I);

    // 1.6e308 + 8e307 overflows: infinity, overflow and inexact (nemu64-test's ADD.D).
    r = add_d(0x7FEC7B1F3CAC7433ull, 0x7FDC7B1F3CAC7433ull, 0, &fcsr);
    check("ADD.D overflow", r, 0x7FF0000000000000ull);
    check("ADD.D overflow: cause", FCSR_CAUSE(fcsr), CAUSE_O | CAUSE_I);
}

// ---- COP0 and the TLB ---------------------------------------------------------------------

// TLB entry 31 is written with invalid pages at VPN 7F000000h, which nothing here touches.
#define SCRATCH_INDEX 31
#define SCRATCH_VPN 0x7F000000u

static uint32_t mfc0_entry_hi(void) {
    uint32_t v;
    __asm__ volatile("mfc0 %0, $10" : "=r"(v));
    return v;
}

// Writes entry 31 with `pm` and `hi`, reads it back; returns PageMask, and EntryHi in *hi_out.
static uint32_t tlb_roundtrip(uint32_t pm, uint32_t hi, uint32_t *hi_out) {
    uint32_t pm_out, h;
    __asm__ volatile("mtc0 %[i], $0\n\t"
                     "mtc0 %[pm], $5\n\t"
                     "mtc0 %[hi], $10\n\t"
                     "mtc0 $0, $2\n\t"
                     "mtc0 $0, $3\n\t"
                     "nop\n\tnop\n\t"
                     "tlbwi\n\t"
                     "nop\n\tnop\n\t"
                     "mtc0 $0, $5\n\t"
                     "mtc0 $0, $10\n\t"
                     "nop\n\tnop\n\t"
                     "tlbr\n\t"
                     "nop\n\tnop\n\t"
                     "mfc0 %[pmo], $5\n\t"
                     "mfc0 %[ho], $10"
                     : [pmo] "=&r"(pm_out), [ho] "=&r"(h)
                     : [i] "r"(SCRATCH_INDEX), [pm] "r"(pm), [hi] "r"(hi));
    *hi_out = h;
    return pm_out;
}

static void test_cop0(void) {
    const uint32_t entry_hi = mfc0_entry_hi();
    uint32_t hi;

    // PageMask is kept per bit pair: a pair counts when its upper bit is set (nemu64-test's
    // PageMask after TLBWI/TLBR).
    check("PageMask 2000h reads back 0", tlb_roundtrip(0x2000, SCRATCH_VPN, &hi), 0);
    check("PageMask 17FC000h reads back 1FFE000h", tlb_roundtrip(0x017FC000, SCRATCH_VPN, &hi), 0x1FFE000);
    // EntryHi's VPN2 reads back masked by that kept PageMask (nemu64-test's EntryLo0/1/Hi after
    // TLBWI/TLBR).
    tlb_roundtrip(0x7F2000 /* pairs 11_11_11_10_01: kept as 11_11_11_11_00 */, 0x7FFFE0FF, &hi);
    check("EntryHi masked by the kept PageMask", hi, 0x7F8060FF);
    tlb_roundtrip(0, SCRATCH_VPN, &hi);
    __asm__ volatile("mtc0 %0, $10\n\tnop\n\tnop" : : "r"(entry_hi));

    // Index keeps P (bit 31) and the 6-bit index (nemu64-test's Index (masking)).
    uint32_t index;
    __asm__ volatile("mtc0 %1, $0\n\tnop\n\tnop\n\tmfc0 %0, $0\n\tmtc0 $0, $0" : "=r"(index) : "r"(0xFFFFFFFFu));
    check("Index masking", index, 0x8000003F);

    // Random counts down from 31 and reloads on reaching Wired, so with Wired above 31 it wraps
    // through 0-63 (nemu64-test's Wired OOB/Random).
    __asm__ volatile("mtc0 %0, $6\n\tnop\n\tnop" : : "r"(40));
    uint32_t top = 0;
    for (int i = 0; i < 4000 && top < 32; i++) {
        uint32_t random;
        for (volatile int k = 0; k < (i & 7); k++) {
        }
        __asm__ volatile("mfc0 %0, $1" : "=r"(random));
        if (random > top) top = random;
    }
    __asm__ volatile("mtc0 $0, $6\n\tnop\n\tnop");
    check("Random reaches 32-63 when Wired is 40", top >= 32, 1);
}

// ---- the RCP bus --------------------------------------------------------------------------

static void test_bus(void) {
    // PIF RAM and SP memory take whole words: SB/SH send the register shifted to the addressed
    // lane with zeroes elsewhere, SD its upper word (nemu64-test's pifram and spmem tests).
    volatile uint32_t *pif = (volatile uint32_t *)0xBFC007D0;
    *pif = 0xFFFFFFFF;
    __asm__ volatile("sb %0, 1(%1)" : : "r"(0x12345678), "r"(pif) : "memory");
    check("PIF RAM SB at offset 1", *pif, 0x56780000);
    *pif = 0;

    volatile uint32_t *dmem = (volatile uint32_t *)0xA4000100;
    dmem[0] = 0xFFFFFFFF;
    __asm__ volatile("sh %0, 0(%1)" : : "r"(0x424131E2), "r"(dmem) : "memory");
    check("DMEM SH at offset 0", dmem[0], 0x31E20000);
    dmem[2] = 0xDEADBEEF;
    dmem[3] = 0xBADDECAF;
    uint64_t v = 0xABCDEF9876543210ull;
    __asm__ volatile("sd %0, 8(%1)" : : "r"(v), "r"(dmem) : "memory");
    check("DMEM SD: upper word", dmem[2], 0xABCDEF98);
    check("DMEM SD: next word untouched", dmem[3], 0xBADDECAF);

    // An LD from an RDRAM register reads it into the upper word (nemu64-test's rdram-regs).
    uint64_t reg;
    __asm__ volatile("ld %0, 0(%1)" : "=r"(reg) : "r"(0xA3F00000) : "memory");
    check("RDRAM register LD", reg & 0xFFFFFFFF, 0);
}

int main(void) {
    debug_init(DEBUG_FEATURE_LOG_EMU);

    disable_interrupts();
    test_integer();
    test_cop1();
    test_cop0();
    test_bus();
    enable_interrupts();
    debugf("cputest: done, %d passed, %d failed\n", passed, failed);

    display_init(RESOLUTION_320x240, DEPTH_16_BPP, 2, GAMMA_NONE, FILTERS_RESAMPLE);
    char line[48];
    snprintf(line, sizeof line, "%d passed, %d failed", passed, failed);
    const uint32_t paper = graphics_make_color(0xF4, 0xEF, 0xE3, 255);
    const uint32_t ink = graphics_make_color(0x1A, 0x1A, 0x1A, 255);
    while (1) {
        surface_t *disp = display_get();
        graphics_fill_screen(disp, paper);
        graphics_set_color(ink, paper);
        graphics_draw_text(disp, 108, 100, "STARFRUIT CPUTEST");
        graphics_draw_text(disp, 100, 130, line);
        display_show(disp);
    }
}
