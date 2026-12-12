/*
 * nhl94_roster_sets.c - another season's rosters on the unchanged cartridge.
 * See nhl94_roster_sets.h and docs/ROSTER_SETS.md.
 *
 * Pack file (tools/rosters/make_roster_pack.py):
 *   0   "N94RSET1"
 *   8   u32 image size, u32 CRC32 of the image (big endian)
 *   16  char name[32]
 *   48  the image, mapped at $400000:
 *         +0    28 x u32  team record addresses   (replace TeamList at $30E)
 *         +112  28 x u32  featured list addresses (replace FeaturedPictures at $0F92F4)
 *         then the team records (NHL 94's layout) and the featured lists.
 *
 * The pack comes over the network on the web, so every byte the game will read
 * is checked here first: offsets inside the image, roster sizes the game's RAM
 * tables hold (26 players, 15 forwards), line-set numbers inside the roster,
 * and featured pictures that are pictures the cartridge itself lists.
 */
#include "nhl94_roster_sets.h"
#include "genesis_runtime.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define RS_MAGIC        "N94RSET1"
#define RS_HEAD         48u
#define RS_MAX_IMAGE    0x40000u      /* far more than 28 teams need (~23 KB) */
#define RS_EXT_BASE     0x400000u
#define RS_TEAMLIST     0x00030Eu     /* TeamList: 28 x u32 */
#define RS_FEATURED     0x0F92F4u     /* FeaturedPictures: 28 x u32 */
#define RS_SUM_END      0x0FFAC0u     /* ValidationRoutine: the boot checksum sums the longs below it */
#define RS_SUM_SKIP     0x00018Cu     /* ... except the header long holding the checksum word */
#define RS_SUM_WANT     0x8AB9F121u   /* the cmpi.l in ValidationRoutine (compiled, not read from g_rom) */
#define RS_SUM_BALANCE  0x000380u     /* a long inside the cartridge's first team record (All Stars East,
                                         $37E), unread once TeamList points at the pack */
#define RS_MAX_PLAYERS  26u           /* tmHotCold: 26 x 16 bytes per team */
#define RS_MAX_FORWARDS 15u           /* srforwards: one nibble */
#define RS_MAX_FEATURED 24u

static int      s_state;              /* 0 not tried, 1 pack loaded, 2 no pack */
static int      s_applied;
static uint32_t s_id;
static uint8_t *s_file;               /* the whole pack; the image starts at s_file + RS_HEAD */
static uint32_t s_image_size;

static NhlRosterTeam   s_teams[NHL_NTEAMS];
static NhlRosterPlayer s_players[NHL_NTEAMS * RS_MAX_PLAYERS];
static unsigned        s_nplayers;
static uint32_t        s_table_crc;
static char            s_pool[NHL_NTEAMS * RS_MAX_PLAYERS * 40 + NHL_NTEAMS * 3 * 64];

static uint32_t crc_update(uint32_t crc, const uint8_t *p, size_t n)
{
    crc = ~crc;
    while (n--) {
        crc ^= *p++;
        for (int k = 0; k < 8; k++) crc = (crc >> 1) ^ (0xEDB88320u & (0u - (crc & 1u)));
    }
    return ~crc;
}

static uint16_t be16(const uint8_t *p) { return (uint16_t)(p[0] << 8 | p[1]); }
static uint32_t be32(const uint8_t *p) { return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3]; }

static unsigned goalie_count(uint16_t w)    /* GetGoalieCount */
{
    unsigned n = 0;
    do { n++; w = (uint16_t)(w << 4); } while (w);
    return n;
}

#define FAIL(...) do { snprintf(why, why_cap, __VA_ARGS__); return 0; } while (0)

/* Check one team record at image offset `r` and add it to the picker table. */
static int load_team(const uint8_t *img, uint32_t n, unsigned t, uint32_t r, size_t *pool,
                     uint32_t *crc, char *why, size_t why_cap)
{
    if (r < 8u * NHL_NTEAMS || r + 12u > n || (r & 1)) FAIL("team %u: record outside the image", t);
    uint16_t h[6];
    static const uint32_t need[6] = {2, 64, 2, 64, 4, 2};   /* pld, pad, tn, ls, sr, godds */
    for (int i = 0; i < 6; i++) {
        h[i] = be16(img + r + 2 * i);
        if (r + h[i] + need[i] > n) FAIL("team %u: offset %d outside the image", t, i);
    }
    /* Strings: city, abbreviation, nickname, arena. */
    const char *str[3] = {0};
    uint32_t a = r + h[2];
    for (int i = 0; i < 4; i++) {
        if (a + 2 > n) FAIL("team %u: strings outside the image", t);
        uint16_t sl = be16(img + a);
        if (sl < 2 || sl >= 64 || a + sl > n) FAIL("team %u: bad string length %u", t, sl);
        if (i < 3) {
            size_t len = 0;
            while (len < (size_t)(sl - 2) && img[a + 2 + len]) len++;
            if (*pool + len + 1 > sizeof s_pool) FAIL("name pool full");
            memcpy(s_pool + *pool, img + a + 2, len);
            s_pool[*pool + len] = '\0';
            str[i] = s_pool + *pool;
            *pool += len + 1;
        }
        a += sl;
    }
    /* Players. */
    const uint8_t *l1 = img + r + h[3];
    NhlRosterTeam *tm = &s_teams[t];
    tm->city = str[0];
    tm->abbr = str[1];
    tm->nick = str[2];
    tm->first = (uint16_t)s_nplayers;
    for (int k = 0; k < 6; k++) tm->line1[k] = l1[k];
    uint32_t p = r + h[0];
    unsigned slot = 0;
    for (;;) {
        if (p + 2 > n) FAIL("team %u: roster runs off the image", t);
        uint16_t ln = be16(img + p);
        if (ln == 2) break;
        if (ln < 4 || ln > 40 || (ln & 1) || p + ln + 8u > n) FAIL("team %u slot %u: bad record", t, slot);
        if (slot >= RS_MAX_PLAYERS) FAIL("team %u: more than %u players", t, RS_MAX_PLAYERS);
        size_t len = (size_t)ln - 2;
        while (len > 0 && img[p + 2 + len - 1] == 0) len--;
        if (!len) FAIL("team %u slot %u: empty name", t, slot);
        for (size_t k = 0; k < len; k++)
            if (img[p + 2 + k] < 0x20 || img[p + 2 + k] > 0x7E) FAIL("team %u slot %u: bad name byte", t, slot);
        if (*pool + len + 1 > sizeof s_pool) FAIL("name pool full");
        NhlRosterPlayer *pl = &s_players[s_nplayers];
        memcpy(s_pool + *pool, img + p + 2, len);
        s_pool[*pool + len] = '\0';
        pl->name = s_pool + *pool;
        *pool += len + 1;
        pl->team = (uint8_t)t;
        pl->slot = (uint8_t)slot;
        memcpy(pl->attr, img + p + ln, 8);
        unsigned role = 7;
        for (unsigned k = 0; k < 6; k++)
            if (l1[k] == slot + 1) role = k;
        pl->flags = (uint8_t)((pl->attr[5] == 0 ? 1u : 0u) | role << 1);
        {   /* the table CRC, as gen_roster.py crc_of() */
            uint8_t ts[2] = {(uint8_t)t, (uint8_t)slot};
            *crc = crc_update(*crc, ts, 2);
            *crc = crc_update(*crc, pl->attr, 8);
            *crc = crc_update(*crc, (const uint8_t *)pl->name, len + 1);
        }
        p += ln + 8u;
        slot++;
        s_nplayers++;
    }
    tm->count = (uint16_t)slot;
    /* Position counts: goalies (goalie word), forwards (scouting byte 3), the rest defense. */
    unsigned g = goalie_count(be16(img + r + h[5]));
    unsigned f = img[r + h[4] + 3] >> 4;
    if (f > RS_MAX_FORWARDS || g + f >= slot) FAIL("team %u: %u goalies + %u forwards of %u players", t, g, f, slot);
    for (unsigned k = 0; k < slot; k++)
        if ((s_players[tm->first + k].attr[5] == 0) != (k < g)) FAIL("team %u slot %u: goalie class does not match the goalie count", t, k);
    /* Line sets: 8 lines, G LD RD LW C RW extra attacker, 1-based, inside the roster. */
    for (unsigned ln = 0; ln < 8; ln++) {
        const uint8_t *l = img + r + h[3] + 8u * ln;
        if (l[0] == 0 || l[0] > g) FAIL("team %u line %u: goalie slot %u", t, ln, l[0]);
        for (unsigned k = 1; k < 7; k++)
            if (l[k] == 0 || l[k] > slot || l[k] <= g) FAIL("team %u line %u: skater slot %u", t, ln, l[k]);
    }
    return 1;
}

static int load_featured(const uint8_t *img, uint32_t n, unsigned t, uint32_t f, char *why, size_t why_cap)
{
    if (f < 8u * NHL_NTEAMS || (f & 1)) FAIL("team %u: featured list outside the image", t);
    for (unsigned k = 0;; k++) {
        if (f + 4 > n) FAIL("team %u: featured list runs off the image", t);
        if (be32(img + f) == 0) return 1;
        if (k >= RS_MAX_FEATURED || f + 6 > n) FAIL("team %u: featured list too long", t);
        if (be16(img + f + 4) >= s_teams[t].count) FAIL("team %u: featured roster index %u", t, be16(img + f + 4));
        f += 6;
    }
}

static int parse(const uint8_t *file, size_t size, char *why, size_t why_cap)
{
    if (size < RS_HEAD || memcmp(file, RS_MAGIC, 8)) FAIL("not a roster pack");
    uint32_t n = be32(file + 8);
    if (n != size - RS_HEAD || n > RS_MAX_IMAGE || (n & 1) || n < 8u * NHL_NTEAMS) FAIL("bad image size %u", n);
    const uint8_t *img = file + RS_HEAD;
    if (crc_update(0, img, n) != be32(file + 12)) FAIL("image CRC mismatch");
    size_t pool = 0;
    uint32_t crc = 0;
    s_nplayers = 0;
    for (unsigned t = 0; t < NHL_NTEAMS; t++) {
        uint32_t a = be32(img + 4 * t);
        if (a < RS_EXT_BASE || a >= RS_EXT_BASE + n) FAIL("team %u: record address %06X", t, a);
        if (!load_team(img, n, t, a - RS_EXT_BASE, &pool, &crc, why, why_cap)) return 0;
    }
    for (unsigned t = 0; t < NHL_NTEAMS; t++) {
        uint32_t a = be32(img + 4 * (NHL_NTEAMS + t));
        if (a < RS_EXT_BASE || a >= RS_EXT_BASE + n) FAIL("team %u: featured address %06X", t, a);
        if (!load_featured(img, n, t, a - RS_EXT_BASE, why, why_cap)) return 0;
    }
    s_table_crc = crc;
    s_image_size = n;
    return 1;
}
#undef FAIL

int nhl94_rs_load_bytes(const uint8_t *pack, size_t size, char *why, size_t why_cap)
{
    free(s_file);
    s_file = NULL;
    s_state = 2;
    s_id = 0;
    memset(s_teams, 0, sizeof s_teams);
    if (!pack || !(s_file = malloc(size ? size : 1))) { snprintf(why, why_cap, "out of memory"); return 0; }
    memcpy(s_file, pack, size);
    if (!parse(s_file, size, why, why_cap)) {
        free(s_file);
        s_file = NULL;
        memset(s_teams, 0, sizeof s_teams);
        s_nplayers = 0;
        return 0;
    }
    s_id = crc_update(0, s_file, size);
    s_state = 1;
    return 1;
}

static void die(const char *path, const char *why)
{
    if (!path) path = "(memory)";
    fprintf(stderr, "nhl94: roster pack %s: %s -- refusing to start with other rosters than asked for\n",
            path, why);
    fflush(stderr);
    exit(1);
}

static void load(void)
{
    if (s_state) return;
    const char *path = getenv("NHL94_ROSTER_PACK");
    if (!path || !*path) { s_state = 2; return; }
    FILE *fh = fopen(path, "rb");
    if (!fh) die(path, "cannot open");
    uint8_t *buf = malloc(RS_HEAD + RS_MAX_IMAGE + 1);
    if (!buf) die(path, "out of memory");
    size_t size = fread(buf, 1, RS_HEAD + RS_MAX_IMAGE + 1, fh);
    fclose(fh);
    char why[160];
    if (!nhl94_rs_load_bytes(buf, size, why, sizeof why)) die(path, why);
    free(buf);
    fprintf(stderr, "nhl94: roster pack %s (\"%.31s\", id %08X, %u players)\n",
            path, (const char *)(s_file + 16), (unsigned)s_id, s_nplayers);
}

/* A pack replaces the original cartridge's rosters: a hack or expansion ROM
 * (running interpreted) keeps its own teams, so no pack is active there. */
static int pack_usable(void)
{
    static int said;
    if (!genesis_rom_interpreted()) return 1;
    if (s_state == 1 && !said) {
        said = 1;
        fprintf(stderr, "nhl94: roster pack %08X not used: this cartridge is not the original "
                        "NHL 94 and keeps its own rosters\n", (unsigned)s_id);
    }
    return 0;
}
int nhl94_rs_active(void) { load(); return s_state == 1 && pack_usable(); }
uint32_t nhl94_rs_id(void) { load(); return s_state == 1 && pack_usable() ? s_id : 0u; }

/* The pictures the cartridge itself lists (NoPic silhouettes and photo cards):
 * the only picture addresses a pack may use. Read before the list is repointed. */
static int picture_known(uint32_t pic)
{
    for (unsigned t = 0; t < NHL_NTEAMS; t++) {
        uint32_t a = be32(g_rom + RS_FEATURED + 4 * t);
        if (a >= 0x100000u) return 0;
        for (unsigned k = 0; k < RS_MAX_FEATURED && a + 6 <= 0x100000u; k++, a += 6) {
            uint32_t p = be32(g_rom + a);
            if (!p) break;
            if (p == pic) return 1;
        }
    }
    return 0;
}

static uint32_t boot_sum(void)
{
    uint32_t sum = 0;
    for (uint32_t a = 0; a < RS_SUM_END; a += 4)
        if (a != RS_SUM_SKIP) sum += be32(g_rom + a);
    return sum;
}

static void put32(uint32_t a, uint32_t v)
{
    g_rom[a] = (uint8_t)(v >> 24); g_rom[a + 1] = (uint8_t)(v >> 16);
    g_rom[a + 2] = (uint8_t)(v >> 8); g_rom[a + 3] = (uint8_t)v;
}

void nhl94_rs_apply(void)
{
    if (!nhl94_rs_active() || s_applied) return;
    const uint8_t *img = s_file + RS_HEAD;
    const char *path = getenv("NHL94_ROSTER_PACK");
    if (be32(g_rom + RS_TEAMLIST) == 0) die(path, "the cartridge is not mapped yet");
    if (boot_sum() != RS_SUM_WANT) die(path, "the cartridge is not the retail NHL 94 image");
    for (unsigned t = 0; t < NHL_NTEAMS; t++) {
        uint32_t f = be32(img + 4 * (NHL_NTEAMS + t)) - RS_EXT_BASE;
        for (; be32(img + f); f += 6)
            if (!picture_known(be32(img + f))) die(path, "featured picture the cartridge does not have");
    }
    g_rom_ext = (uint8_t *)img;
    g_rom_ext_size = s_image_size;
    for (unsigned t = 0; t < NHL_NTEAMS; t++) {
        put32(RS_TEAMLIST + 4 * t, be32(img + 4 * t));
        put32(RS_FEATURED + 4 * t, be32(img + 4 * (NHL_NTEAMS + t)));
    }
    /* Keep the boot checksum: ValidationRoutine compares the sum with a
     * compiled constant, so balance it in a long nothing reads any more. */
    put32(RS_SUM_BALANCE, be32(g_rom + RS_SUM_BALANCE) + (RS_SUM_WANT - boot_sum()));
    s_applied = 1;
    fprintf(stderr, "nhl94: rosters from pack %08X mapped at $%06X (%u bytes)\n",
            (unsigned)s_id, RS_EXT_BASE, (unsigned)s_image_size);
}

/* ---- the build picker's table ---- */
#ifdef NHL94_ROSTER_RUNTIME
void nhl94_roster_ensure(void);
#define CART_ENSURE() nhl94_roster_ensure()
#else
#define CART_ENSURE() ((void)0)
#endif

const NhlRosterTeam *nhl94_rs_teams(void)
{
    if (nhl94_rs_active()) return s_teams;
    CART_ENSURE();
    return g_nhl_teams;
}
const NhlRosterPlayer *nhl94_rs_players(void)
{
    if (nhl94_rs_active()) return s_players;
    CART_ENSURE();
    return g_nhl_players;
}
unsigned nhl94_rs_nplayers(void) { return nhl94_rs_active() ? s_nplayers : g_nhl_nplayers; }
uint32_t nhl94_rs_table_crc(void) { return nhl94_rs_active() ? s_table_crc : g_nhl_table_crc; }

int nhl94_rs_team_base_ok(uint32_t base)
{
    if (base >= RS_TEAMLIST + 4u * NHL_NTEAMS && base < 0x100000u) return 1;
    return nhl94_rs_active() && base >= RS_EXT_BASE + 8u * NHL_NTEAMS && base < RS_EXT_BASE + s_image_size;
}

/* ---- session image ---- */
void nhl94_rs_config_image(char *out, size_t cap)
{
    if (!out || !nhl94_rs_active()) return;
    size_t l = strnlen(out, cap);
    if (l < cap)
        snprintf(out + l, cap - l, "%snhl94.roster=%08X", l ? ";" : "", (unsigned)s_id);
}

int nhl94_rs_adopt(const char *image)
{
    const char *k = image ? strstr(image, "nhl94.roster=") : NULL;
    uint32_t want = k ? (uint32_t)strtoul(k + strlen("nhl94.roster="), NULL, 16) : 0u;
    if (want != nhl94_rs_id()) {
        fprintf(stderr, "nhl94: the session plays roster pack %08X, this process has %08X -- refusing\n",
                (unsigned)want, (unsigned)nhl94_rs_id());
        return 1;
    }
    return 0;
}
