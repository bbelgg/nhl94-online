/*
 * nhl94_hooks.c - hook contracts checked against the loaded cartridge
 * (nhl94_hooks.h, docs/CUSTOM_ROMS_PLAN.md section 2.7).
 */
#include "nhl94_hooks.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "genesis_runtime.h"
#include "nhl94_seats.h"
#include "nhl94_ram.h"
#include "nhl94_builds.h"

static const Nhl94HookContract s_table[] = {
#include "nhl94_hook_contracts.inc"
};
#define NCONTRACTS ((int)(sizeof s_table / sizeof s_table[0]))

static int s_verified;                 /* nhl94_hooks_verify has run */
static uint32_t s_avail = NHL94_F_ALL;
static int s_all_held = 1;             /* every contract held: hook_enabled fast path */
static uint8_t s_held[NCONTRACTS];
static int s_first_fail[8];            /* per feature bit: index of its first failed contract, or -1 */
static int s_roster_differs;           /* builds off: another cartridge's rosters (nhl94_hooks_startup) */

uint32_t nhl94_crc32(const uint8_t *p, uint32_t n)
{
    uint32_t c = 0xFFFFFFFFu;
    for (uint32_t i = 0; i < n; i++) {
        c ^= p[i];
        for (int k = 0; k < 8; k++) c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1u)));
    }
    return ~c;
}

/* One hex instruction of c->moved (from *pp up to '|' or the end) into out; its length, 0 at the end. */
static uint32_t next_piece(const char **pp, uint8_t *out, uint32_t cap)
{
    const char *p = *pp;
    uint32_t n = 0;
    while (*p && *p != '|' && p[1] && n < cap) {
        unsigned v;
        if (sscanf(p, "%2x", &v) != 1) return 0;
        out[n++] = (uint8_t)v;
        p += 2;
    }
    if (*p == '|') p++;
    *pp = p;
    return n;
}

static uint32_t find_bytes(const uint8_t *hay, uint32_t hn, const uint8_t *nd, uint32_t nn)
{
    for (uint32_t i = 0; nn && i + nn <= hn; i += 2)          /* 68000 code is word aligned */
        if (!memcmp(hay + i, nd, nn)) return i;
    return UINT32_MAX;
}

/* The splice: c->moved still in place at c->splice_at (the original), or jsr abs.l T there with
 * T's first 64 bytes holding c->moved in order and rts after the last. */
static int splice_holds(const Nhl94HookContract *c, const uint8_t *rom, uint32_t len)
{
    uint32_t s = c->splice_at;
    {
        const char *p = c->moved;
        uint8_t ins[16];
        uint32_t n, at = s;
        int same = 1;
        while (same && (n = next_piece(&p, ins, sizeof ins)) != 0) {
            same = at + n <= len && !memcmp(rom + at, ins, n);
            at += n;
        }
        if (same) return 1;
    }
    if (s + 6 > len || rom[s] != 0x4E || rom[s + 1] != 0xB9) return 0;
    uint32_t t = ((uint32_t)rom[s + 2] << 24) | ((uint32_t)rom[s + 3] << 16) | ((uint32_t)rom[s + 4] << 8) | rom[s + 5];
    if (t & 1u || t >= len) return 0;
    uint32_t end = t + 64 < len ? t + 64 : len, at = t;
    const char *p = c->moved;
    uint8_t ins[16];
    uint32_t n, last_end = 0;
    while ((n = next_piece(&p, ins, sizeof ins)) != 0) {
        uint32_t off = find_bytes(rom + at, end - at, ins, n);
        if (off == UINT32_MAX) return 0;
        at += off + n;
        last_end = at;
    }
    return last_end && last_end + 2 <= len && rom[last_end] == 0x4E && rom[last_end + 1] == 0x75;
}

static int bit_index(uint32_t f)
{
    for (int i = 0; i < 8; i++) if (f == (1u << i)) return i;
    return -1;
}

uint32_t nhl94_hooks_verify(const uint8_t *rom, uint32_t len)
{
    uint32_t failed = 0;
    s_all_held = 1;
    for (int i = 0; i < 8; i++) s_first_fail[i] = -1;
    for (int i = 0; i < NCONTRACTS; i++) {
        const Nhl94HookContract *c = &s_table[i];
        int ok = rom && c->start + c->len <= len && nhl94_crc32(rom + c->start, c->len) == c->crc
                 && (!c->splice_at || splice_holds(c, rom, len));
        s_held[i] = (uint8_t)ok;
        if (!ok) s_all_held = 0;
    }
    for (int i = 0; i < NCONTRACTS; i++) {
        const Nhl94HookContract *c = &s_table[i];
        if (s_held[i]) continue;
        int stood_in = 0;                       /* another contract of its group holds */
        for (int j = 0; c->alt && j < NCONTRACTS; j++)
            if (j != i && s_table[j].alt == c->alt && s_held[j]) stood_in = 1;
        if (stood_in) continue;
        failed |= c->features;
        for (int b = 0; b < 8; b++)
            if ((c->features & (1u << b)) && s_first_fail[b] < 0) s_first_fail[b] = i;
    }
    uint32_t avail = NHL94_F_ALL & ~failed;
    if (!(avail & NHL94_F_VIEW)) avail &= ~NHL94_F_ZOOM;
    if (!(avail & NHL94_F_LOCK)) avail &= ~NHL94_F_BUILDS;
    s_avail = avail;
    s_verified = 1;
    return avail;
}

/* The cartridge is mapped once the reset vector points at code. */
static int rom_mapped(void)
{
    return (g_rom[4] | g_rom[5] | g_rom[6] | g_rom[7]) != 0;
}

uint32_t nhl94_hooks_available(void)
{
    if (!s_verified) {
        if (!rom_mapped()) return NHL94_F_ALL;
        nhl94_hooks_verify(g_rom, (uint32_t)sizeof g_rom);
    }
    return s_avail;
}

int nhl94_feature_ok(uint32_t mask) { return (nhl94_hooks_available() & mask) == mask; }

int nhl94_hook_enabled(uint32_t pc)
{
    uint32_t avail = nhl94_hooks_available();
    if (s_all_held) return 1;
    for (int i = 0; i < NCONTRACTS; i++)
        if (s_table[i].pc == pc) return s_held[i] && (s_table[i].features & avail);
    return 1;
}

const char *nhl94_feature_name(uint32_t feature)
{
    switch (feature) {
    case NHL94_F_CORE:     return "core";
    case NHL94_F_VIEW:     return "views";
    case NHL94_F_ZOOM:     return "zoomed views";
    case NHL94_F_LOCK:     return "Position lock";
    case NHL94_F_CLASSIC4: return "Classic 2v2";
    case NHL94_F_FMT4V4:   return "4v4";
    case NHL94_F_BUILDS:   return "builds";
    default:               return "?";
    }
}

const char *nhl94_feature_reason(uint32_t feature)
{
    static char buf[160];
    int b = bit_index(feature);
    if (b < 0 || (nhl94_hooks_available() & feature)) return "";
    int i = s_first_fail[b];
    if (i >= 0) {
        snprintf(buf, sizeof buf, "this cartridge changes $%06X (%s)", s_table[i].pc, s_table[i].what);
        return buf;
    }
    if (feature == NHL94_F_ZOOM)   return "needs views";
    if (feature == NHL94_F_BUILDS && s_roster_differs)
        return "this cartridge's rosters are not the original's (the picker lists the original's players)";
    if (feature == NHL94_F_BUILDS) return "needs Position lock";
    return "unavailable";
}

const Nhl94HookContract *nhl94_hooks_table(int *count)
{
    if (count) *count = NCONTRACTS;
    return s_table;
}

uint32_t g_nhl94_priv_delta;   /* nhl94_ram.h: 0 on the original cartridge */

void nhl94_hooks_startup(void)
{
    /* Our private RAM: the original's unused block, or $FFF000 up on a hack (its variables
     * can reach into $FFDF00..). Pure function of the ROM: every peer picks the same. */
    g_nhl94_priv_delta = genesis_rom_interpreted() ? NHL94_PRIV_DELTA_HACK : 0u;
    uint32_t avail = nhl94_hooks_verify(g_rom, (uint32_t)sizeof g_rom);
    /* Builds name players from the original's roster table and latch them from the cartridge's
     * records: another cartridge (a hack's own rosters) would put a different player in the seat
     * than the picker showed. The same verdict on every peer (ROM bytes only). */
    s_roster_differs = 0;
    if (genesis_rom_interpreted() && (avail & NHL94_F_BUILDS) && !nhl94_builds_roster_matches()) {
        s_roster_differs = 1;
        avail &= ~NHL94_F_BUILDS;
        s_avail = avail;
    }
    int held = 0;
    for (int i = 0; i < NCONTRACTS; i++) held += s_held[i];
    if (avail == NHL94_F_ALL) {   /* a failed contract may have an alternative that held */
        fprintf(stderr, "nhl94_hooks: %d/%d hook contracts hold; every feature available\n", held, NCONTRACTS);
    } else {
        fprintf(stderr, "nhl94_hooks: %d/%d hook contracts hold\n", held, NCONTRACTS);
        for (uint32_t f = 1; f <= NHL94_F_BUILDS; f <<= 1)
            if (!(avail & f))
                fprintf(stderr, "nhl94_hooks: %s unavailable: %s\n", nhl94_feature_name(f), nhl94_feature_reason(f));
    }
    if (!(avail & NHL94_F_CORE)) {
        fprintf(stderr, "nhl94_hooks: refusing to run this cartridge: %s\n", nhl94_feature_reason(NHL94_F_CORE));
        exit(1);
    }
    nhl94_seats_reload();   /* the seats parsed before the check: apply the verdict now */
}
