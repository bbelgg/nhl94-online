/*
 * test_roster_sets.c - roster packs (game/nhl94_roster_sets.c, docs/ROSTER_SETS.md)
 * against the real ROM and a real pack (tools/rosters/make_roster_pack.py):
 * load, apply onto a copy of the cartridge, the boot checksum, the records the
 * game walks through TeamList, the picker's table and rows, tampered packs refused.
 *
 *   tools/seats/builds_checks.sh builds it (unit tests); by hand:
 *   cc -w <the game's -I/-D flags> -o /tmp/test_roster_sets tools/seats/test_roster_sets.c game/nhl94_seats.c \
 *       game/nhl94_format.c game/nhl94_builds.c game/nhl94_roster_sets.c <build>/nhl94_roster/nhl94_roster_table.c \
 *       game/nhl94_aim.c -lm && /tmp/test_roster_sets game/NHL94.bin <pack>
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nhl94_builds.h"
#include "nhl94_roster_sets.h"
#include "nhl94_seats.h"
#include "game_spec.h"
#include "genesis_runtime.h"

/* ---- stubs: the bus reads g_rom and the expansion bank, RAM reads 0 ---- */
M68KState g_cpu;
uint8_t  g_rom[0x400000], *g_rom_ext;
int genesis_rom_interpreted(void) { return 0; }   /* the original cartridge */
uint32_t g_rom_ext_size;
uint8_t  glue_peek8(uint32_t a)
{
    if (a < 0x100000) return g_rom[a];
    if (g_rom_ext && a >= 0x400000 && a - 0x400000 < g_rom_ext_size) return g_rom_ext[a - 0x400000];
    return 0;
}
uint16_t glue_peek16(uint32_t a) { return (uint16_t)(glue_peek8(a) << 8 | glue_peek8(a + 1)); }
uint32_t glue_peek32(uint32_t a) { return (uint32_t)glue_peek16(a) << 16 | glue_peek16(a + 2); }
void     glue_poke8(uint32_t a, uint8_t v) { (void)a; (void)v; }
void     glue_poke16(uint32_t a, uint16_t v) { (void)a; (void)v; }
void     glue_poke32(uint32_t a, uint32_t v) { (void)a; (void)v; }
uint32_t genesis_sim_pad(int i) { (void)i; return 0; }
uint32_t genesis_sim_human_mask(void) { return 0; }
uint32_t genesis_sim_tick_count(void) { return 0; }
int      genesis_multiview_speculating(void) { return 0; }
void     nhl94_mode_save(void) {}

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("  FAIL: "); printf(__VA_ARGS__); printf("\n"); } } while (0)

static uint8_t *slurp(const char *path, size_t *n)
{
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    static uint8_t *buf;
    buf = malloc(0x200000);
    *n = fread(buf, 1, 0x200000, f);
    fclose(f);
    return buf;
}

static uint32_t boot_sum(void)
{
    uint32_t s = 0;
    for (uint32_t a = 0; a < 0x0FFAC0; a += 4)
        if (a != 0x18C) s += glue_peek32(a);
    return s;
}

static void fix_crc(uint8_t *pack, size_t n)      /* re-sign a tampered image */
{
    uint32_t c = 0xFFFFFFFFu;
    for (size_t i = 48; i < n; i++) {
        c ^= pack[i];
        for (int k = 0; k < 8; k++) c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1u)));
    }
    c = ~c;
    pack[12] = (uint8_t)(c >> 24); pack[13] = (uint8_t)(c >> 16); pack[14] = (uint8_t)(c >> 8); pack[15] = (uint8_t)c;
}

int main(int argc, char **argv)
{
    const char *rom = argc > 1 ? argv[1] : "game/NHL94.bin";
    if (argc < 3) { printf("usage: test_roster_sets <NHL94.bin> <pack>\n"); return 2; }
    size_t rn = 0, pn = 0;
    uint8_t *r = slurp(rom, &rn), *pack;
    if (!r || rn != 0x100000) { printf("no ROM at %s\n", rom); return 2; }
    memcpy(g_rom, r, rn);
    size_t n0;
    uint8_t *p0 = slurp(argv[2], &n0);
    if (!p0) { printf("no pack at %s\n", argv[2]); return 2; }
    pack = malloc(n0); memcpy(pack, p0, n0); pn = n0;
    char why[160];

    /* ---- tampered packs are refused ---- */
    uint8_t *bad = malloc(pn);
    memcpy(bad, pack, pn); bad[pn - 5] ^= 0x40;
    CHECK(!nhl94_rs_load_bytes(bad, pn, why, sizeof why) && strstr(why, "CRC"), "flipped byte: %s", why);
    memcpy(bad, pack, pn); bad[0] = 'X';
    CHECK(!nhl94_rs_load_bytes(bad, pn, why, sizeof why), "bad magic refused (%s)", why);
    CHECK(!nhl94_rs_load_bytes(pack, pn - 2, why, sizeof why), "short pack refused (%s)", why);
    {   /* a line set naming a slot past the roster, re-signed */
        memcpy(bad, pack, pn);
        uint8_t *img = bad + 48;
        uint32_t rec = ((uint32_t)img[0] << 24 | img[1] << 16 | img[2] << 8 | img[3]) - 0x400000;
        uint32_t ls = rec + (uint32_t)(img[rec + 6] << 8 | img[rec + 7]);
        img[ls + 4] = 27;
        fix_crc(bad, pn);
        CHECK(!nhl94_rs_load_bytes(bad, pn, why, sizeof why) && strstr(why, "line"), "line set past roster: %s", why);
        /* a team pointer outside the image */
        memcpy(bad, pack, pn);
        bad[49] = 0x10;                                /* $40xxxx -> $50xxxx */
        fix_crc(bad, pn);
        CHECK(!nhl94_rs_load_bytes(bad, pn, why, sizeof why), "team pointer outside the image (%s)", why);
    }

    /* ---- the pack ---- */
    CHECK(nhl94_rs_load_bytes(pack, pn, why, sizeof why), "pack loads (%s)", why);
    CHECK(nhl94_rs_active() && nhl94_rs_id() != 0, "active, id %08X", (unsigned)nhl94_rs_id());
    uint32_t before = boot_sum();
    CHECK(before == 0x8AB9F121u, "retail boot sum before (%08X)", (unsigned)before);
    nhl94_rs_apply();
    CHECK(boot_sum() == 0x8AB9F121u, "boot sum kept after apply (%08X)", (unsigned)boot_sum());
    CHECK(g_rom_ext && g_rom_ext_size > 0, "expansion bank mapped (%u bytes)", (unsigned)g_rom_ext_size);

    /* The game's view: every TeamList record is in the pack and walks like the picker's table. */
    const NhlRosterTeam *tm = nhl94_rs_teams();
    const NhlRosterPlayer *pl = nhl94_rs_players();
    unsigned total = 0;
    for (int t = 0; t < NHL_NTEAMS; t++) {
        uint32_t base = glue_peek32(0x30E + 4 * t);
        CHECK(base >= 0x400000, "team %d in the pack ($%06X)", t, (unsigned)base);
        uint32_t p = base + glue_peek16(base);
        unsigned s = 0;
        for (; glue_peek16(p) != 2; s++) {
            unsigned ln = glue_peek16(p);
            const NhlRosterPlayer *q = &pl[tm[t].first + s];
            for (unsigned i = 0; i < 8; i++)
                if (glue_peek8(p + ln + i) != q->attr[i]) { CHECK(0, "team %d slot %u byte %u", t, s, i); break; }
            p += ln + 8;
        }
        CHECK(s == tm[t].count && s <= 26, "team %d roster %u = table %u", t, s, tm[t].count);
        uint32_t f = glue_peek32(0x0F92F4 + 4 * t);
        CHECK(f >= 0x400000, "team %d featured list in the pack", t);
        total += s;
    }
    CHECK(total == nhl94_rs_nplayers(), "players %u = table %u", total, nhl94_rs_nplayers());
    CHECK(!strcmp(tm[18].city, "Colorado") && !strcmp(tm[18].nick, "Avalanche"), "QUE slot = %s %s", tm[18].city, tm[18].nick);
    CHECK(!strcmp(tm[25].city, "Phoenix") && !strcmp(tm[25].nick, "Coyotes"), "WPG slot = %s %s", tm[25].city, tm[25].nick);

    /* ---- the picker lists the pack's rosters, and the session image names the pack ---- */
    setenv("NHL94_BUILDS", "", 1);
    setenv("NHL94_SEATS", "home:C,away:G", 1);
    nhl94_seats_reload();
    char img[256] = "";
    nhl94_rs_config_image(img, sizeof img);
    char want[40];
    snprintf(want, sizeof want, "nhl94.roster=%08X", (unsigned)nhl94_rs_id());
    CHECK(!strcmp(img, want), "session image %s", img);
    CHECK(nhl94_rs_adopt(img) == 0, "own image adopted");
    CHECK(nhl94_rs_adopt("nhl94.seats=p2") != 0, "a host without the pack is refused");
    CHECK(nhl94_rs_adopt("nhl94.roster=12345678") != 0, "a host with another pack is refused");
    img[0] = 0;
    nhl94_seats_config_image(img, sizeof img);
    static GamePickRow rows[800];
    int n = nhl94_builds_lobby_query(img, 1, "dafoe", rows, 800);
    CHECK(n == 1 && !strcmp(rows[0].label, "Byron Dafoe"), "goalie seat finds Dafoe (%d)", n);
    n = nhl94_builds_lobby_query(img, 0, "wayne", rows, 800);
    CHECK(n >= 1 && strstr(rows[0].group, "St. Louis"), "Gretzky is a Blue (%s)", n ? rows[0].group : "-");
    n = nhl94_builds_lobby_query(img, 0, "sakic", rows, 800);
    CHECK(n >= 1 && strstr(rows[0].group, "Colorado"), "Sakic in Colorado (%s)", n ? rows[0].group : "-");
    if (n >= 1) {
        CHECK(nhl94_builds_lobby_set(img, 0, rows[0].id) == 0, "pick Sakic");
        char lab[64];
        nhl94_builds_lobby_current(img, 0, lab, sizeof lab);
        CHECK(!strcmp(lab, "Joe Sakic (COL)"), "current = %s", lab);
        nhl94_builds_lobby_set(img, 0, -1);
    }

    printf("%s: %u players in %d teams, pack %08X, table crc %08X\n", fails ? "FAILED" : "ALL PASS",
           nhl94_rs_nplayers(), NHL_NTEAMS, (unsigned)nhl94_rs_id(), (unsigned)nhl94_rs_table_crc());
    return fails ? 1 : 0;
}
