/*
 * test_hooks.c - hook contracts (game/nhl94_hooks.c, docs/CUSTOM_ROMS_PLAN.md section 2.7)
 * against the retail ROM and, optionally, other cartridges:
 *   - retail: every contract holds, every feature available;
 *   - a byte flipped inside each contract: that site off, its features off, the rest untouched;
 *   - a byte flipped just outside each contract: nothing changes;
 *   - the lazy check: unmapped cartridge = no verdict yet, mapped = checked;
 *   - alternatives: a hack's own ReadJoyData keeps Position lock through the MusicVB
 *     post-hook; ChangeOption's store moved into a jsr subroutine (a splice) keeps it through
 *     the post-store hook; a splice that lost the store, the flags or the rts does not.
 * Extra arguments are other cartridges (hack ROMs): their verdict is printed.
 *
 *   tools/seats/builds_checks.sh builds it (unit tests); by hand:
 *   cc -w <the game's -I/-D flags> -o /tmp/test_hooks tools/seats/test_hooks.c game/nhl94_hooks.c \
 *       && /tmp/test_hooks game/NHL94.bin [hack.bin ...]
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nhl94_hooks.h"
#include "genesis_runtime.h"

uint8_t g_rom[0x400000], *g_rom_ext;
uint32_t g_rom_ext_size;
static int s_reloads;
void nhl94_seats_reload(void) { s_reloads++; }
int genesis_rom_interpreted(void) { return 0; }
int nhl94_builds_roster_matches(void) { return 1; }

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("  FAIL: "); printf(__VA_ARGS__); printf("\n"); } } while (0)

static uint8_t *slurp(const char *path, uint32_t *n)
{
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    uint8_t *buf = malloc(0x400000);
    memset(buf, 0xFF, 0x400000);
    *n = (uint32_t)fread(buf, 1, 0x400000, f);
    fclose(f);
    return buf;
}

/* Byte a is one the contract relies on: its span, or the instructions a splice contract needs in place. */
static int covers(const Nhl94HookContract *c, uint32_t a)
{
    return (a >= c->start && a < c->start + c->len) || (c->splice_at && a >= c->splice_at && a < c->pc);
}

/* The features that must be off when the contracts in `failed` (bitmap over the table) fail:
 * a failed contract counts only when no contract of its alternative group holds. */
static uint32_t expect_avail(const Nhl94HookContract *t, int n, const uint8_t *failed)
{
    uint32_t off = 0;
    for (int i = 0; i < n; i++) {
        if (!failed[i]) continue;
        int stood_in = 0;
        for (int j = 0; t[i].alt && j < n; j++) if (j != i && t[j].alt == t[i].alt && !failed[j]) stood_in = 1;
        if (!stood_in) off |= t[i].features;
    }
    uint32_t a = NHL94_F_ALL & ~off;
    if (!(a & NHL94_F_VIEW)) a &= ~NHL94_F_ZOOM;
    if (!(a & NHL94_F_LOCK)) a &= ~NHL94_F_BUILDS;
    return a;
}

static int inside_any(const Nhl94HookContract *t, int n, uint32_t a)
{
    for (int i = 0; i < n; i++) if (covers(&t[i], a)) return 1;
    return 0;
}

static void print_verdict(const char *name, uint32_t avail)
{
    printf("  %-44.44s", name);
    for (uint32_t f = 1; f <= NHL94_F_BUILDS; f <<= 1)
        printf(" %s%s", (avail & f) ? "+" : "-", nhl94_feature_name(f));
    printf("\n");
    for (uint32_t f = 1; f <= NHL94_F_BUILDS; f <<= 1)
        if (!(avail & f)) printf("      %s: %s\n", nhl94_feature_name(f), nhl94_feature_reason(f));
}

int main(int argc, char **argv)
{
    if (argc < 2) { fprintf(stderr, "usage: test_hooks <retail NHL94.bin> [other.bin ...]\n"); return 2; }
    int n;
    const Nhl94HookContract *t = nhl94_hooks_table(&n);
    uint32_t len;
    uint8_t *rom = slurp(argv[1], &len);
    if (!rom || len != 0x100000) { fprintf(stderr, "cannot read the retail ROM %s\n", argv[1]); return 2; }

    /* Lazy check: nothing mapped -> every feature, no verdict remembered. */
    CHECK(nhl94_hooks_available() == NHL94_F_ALL, "unmapped cartridge must not decide");
    CHECK(nhl94_hook_enabled(0x01A370u), "unmapped cartridge: hooks enabled");
    memcpy(g_rom, rom, 0x100000);
    CHECK(nhl94_hooks_available() == NHL94_F_ALL, "retail (lazy): every feature");

    /* Retail. */
    CHECK(nhl94_hooks_verify(rom, len) == NHL94_F_ALL, "retail: every feature");
    for (int i = 0; i < n; i++) CHECK(nhl94_hook_enabled(t[i].pc), "retail: $%06X enabled", t[i].pc);
    CHECK(nhl94_hook_enabled(0x000200u), "a pc without a contract is enabled");
    for (uint32_t f = 1; f <= NHL94_F_BUILDS; f <<= 1) CHECK(!*nhl94_feature_reason(f), "retail: no reason");

    /* Every contract: a byte flipped inside turns its site and features off, nothing else. */
    uint8_t *mut = malloc(len);
    uint8_t failed[256];
    int inside_ok = 0, outside_ok = 0, outside_n = 0;
    for (int i = 0; i < n; i++) {
        memcpy(mut, rom, len);
        uint32_t a = t[i].start + t[i].len / 2u;
        mut[a] ^= 0xFFu;
        memset(failed, 0, sizeof failed);
        for (int j = 0; j < n; j++)
            failed[j] = covers(&t[j], a);   /* contracts can share bytes */
        uint32_t want = expect_avail(t, n, failed);
        uint32_t got = nhl94_hooks_verify(mut, len);
        int ok = got == want;
        CHECK(got == want, "$%06X flipped at $%06X: features %02X, want %02X", t[i].pc, a, got, want);
        CHECK(!nhl94_hook_enabled(t[i].pc), "$%06X flipped: still enabled", t[i].pc);
        for (int j = 0; j < n; j++) {
            int en = !failed[j] && (t[j].features & want);
            if (nhl94_hook_enabled(t[j].pc) != en) {
                ok = 0;
                CHECK(0, "$%06X flipped: $%06X enabled=%d, want %d", t[i].pc, t[j].pc, !en, en);
            }
        }
        for (uint32_t f = 1; f <= NHL94_F_BUILDS; f <<= 1)
            if (!(want & f)) CHECK(*nhl94_feature_reason(f), "$%06X flipped: %s has no reason", t[i].pc, nhl94_feature_name(f));
        inside_ok += ok;
        /* Just outside the span (when no other contract covers it): nothing changes. */
        uint32_t edges[2] = { t[i].start - 1u, t[i].start + t[i].len };
        for (int e = 0; e < 2; e++) {
            if (inside_any(t, n, edges[e])) continue;
            memcpy(mut, rom, len);
            mut[edges[e]] ^= 0xFFu;
            outside_n++;
            if (nhl94_hooks_verify(mut, len) == NHL94_F_ALL) outside_ok++;
            else CHECK(0, "$%06X: a byte outside the contract ($%06X) turned features off", t[i].pc, edges[e]);
        }
    }
    printf("test_hooks: %d contracts; %d/%d flipped inside behave; %d/%d flipped outside harmless\n",
           n, inside_ok, n, outside_ok, outside_n);

    /* The Fight ROM's change to Begin ($0076C6 cmpa.w #$DEF4 -> #$DF02) is outside the stack-reset contract. */
    memcpy(mut, rom, len);
    mut[0x76C8] = 0xDF; mut[0x76C9] = 0x02;
    CHECK(nhl94_hooks_verify(mut, len) == NHL94_F_ALL, "Begin's RAM-clear bound is not part of the core contract");

    /* A hack's own ReadJoyData (AC 2024/2025, NHL 2026: movem; jsr $1FFB20; movem; rts): Position
     * lock and Classic 2v2 stay, through the MusicVB post-hook. */
    {
        static const uint8_t ac_rjd[] = { 0x48,0xE7,0x40,0x80, 0x4E,0xB9,0x00,0x1F,0xFB,0x20, 0x4C,0xDF,0x01,0x02, 0x4E,0x75 };
        uint8_t *big = calloc(1, 0x200000);
        memcpy(big, rom, len);
        memcpy(big + 0x1A370, ac_rjd, sizeof ac_rjd);
        CHECK(nhl94_hooks_verify(big, 0x200000) == NHL94_F_ALL, "own ReadJoyData: every feature (post-hook)");
        CHECK(!nhl94_hook_enabled(0x01A370u) && nhl94_hook_enabled(0x01A50Eu), "own ReadJoyData: replace off, post-hook on");
        big[0x1A50C] ^= 0x01u;   /* ... and MusicVB no longer calls it the same way: both gone */
        CHECK(!(nhl94_hooks_verify(big, 0x200000) & (NHL94_F_LOCK | NHL94_F_CLASSIC4)),
              "own ReadJoyData and a changed MusicVB call: Position lock off");
        CHECK(*nhl94_feature_reason(NHL94_F_LOCK), "a reason for Position lock off");

        /* ChangeOption's store moved by a jsr (Fight, Underground, NHL 2026: cmpi #$10,d7; ble;
         * ... extra rows +$EA6 ...; move.w d3,0(a2,d7.w); tst.w d2; rts). */
        static const uint8_t fight_sub[] = { 0x0C,0x47,0x00,0x10, 0x6F,0x00,0x00,0x12, 0x3F,0x07, 0x06,0x47,0x0E,0xA6,
                                             0x35,0x83,0x70,0x00, 0x3E,0x1F, 0x60,0x00,0x00,0x06, 0x35,0x83,0x70,0x00,
                                             0x4A,0x42, 0x4E,0x75 };
        static const uint8_t jsr_sub[] = { 0x4E,0xB9,0x00,0x10,0x95,0xD6 };
        memcpy(big, rom, len);
        memcpy(big + 0x1095D6, fight_sub, sizeof fight_sub);
        memcpy(big + 0x0F7ABA, jsr_sub, sizeof jsr_sub);
        CHECK(nhl94_hooks_verify(big, 0x200000) == NHL94_F_ALL, "store moved by a jsr: every feature (post-store hook)");
        CHECK(!nhl94_hook_enabled(0x0F7ABAu) && nhl94_hook_enabled(0x0F7AC0u), "store moved: pre-store off, post-store on");
        struct { uint32_t at, at2; uint8_t v; const char *what; } bad[] = {
            { 0x1095D6 + 15, 0x1095D6 + 25, 0x84, "the store's register changed (both copies)" },
            { 0x1095D6 + 28, 0, 0x4B, "tst.w d2 gone" },
            { 0x1095D6 + 31, 0, 0x73, "no rts after tst.w d2" },
        };
        for (unsigned k = 0; k < sizeof bad / sizeof bad[0]; k++) {
            memcpy(big + 0x1095D6, fight_sub, sizeof fight_sub);
            big[bad[k].at] = bad[k].v;
            if (bad[k].at2) big[bad[k].at2] = bad[k].v;
            CHECK(!(nhl94_hooks_verify(big, 0x200000) & NHL94_F_LOCK), "spliced store, %s: Position lock off", bad[k].what);
        }
        memcpy(big + 0x1095D6, fight_sub, sizeof fight_sub);
        big[0x0F7ABA + 3] = 0x11;   /* jsr $1195D6: somewhere else */
        CHECK(!(nhl94_hooks_verify(big, 0x200000) & NHL94_F_LOCK), "jsr to code without the store: Position lock off");
        free(big);
    }

    /* A truncated cartridge fails the contracts it does not cover. */
    CHECK(!(nhl94_hooks_verify(rom, 0x10000) & NHL94_F_LOCK), "a 64 KB image cannot hold Position lock");

    /* Other cartridges: report. */
    if (argc > 2) printf("verdicts (+ available, - off):\n");
    print_verdict("retail", nhl94_hooks_verify(rom, len));
    for (int k = 2; k < argc; k++) {
        uint32_t l;
        uint8_t *h = slurp(argv[k], &l);
        if (!h) { printf("  %s: cannot read\n", argv[k]); continue; }
        const char *base = strrchr(argv[k], '/');
        print_verdict(base ? base + 1 : argv[k], nhl94_hooks_verify(h, l));
        free(h);
    }
    printf(fails ? "test_hooks: %d FAILED\n" : "test_hooks: all passed\n", fails);
    return fails ? 1 : 0;
}
