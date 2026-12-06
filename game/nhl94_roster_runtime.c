/*
 * nhl94_roster_runtime.c - the build picker's roster table, read from the
 * player's own ROM at run time (NHL94_ROSTER_RUNTIME, the web build).
 *
 * The desktop build bakes the table in at build time (tools/builds/gen_roster.py
 * writes names and ratings into nhl94_roster_table.c). A build that is served
 * publicly must not carry ROM content, so there the generator emits only the
 * layout, the counts and the table CRC, and this file fills the same tables
 * from g_rom -- the same walk gen_roster.py does, with its result checked
 * against the build's CRC so the picker can never list a different roster
 * than the desktop build would.
 *
 * ROM layout (teamdata94.asm; gen_roster.py asserts every item):
 *   $00030E     28 x u32 team block addresses
 *   team block  six u16 offsets: Playerdata, Palettedata, Teamname, LineSets, ...
 *   Playerdata  records until a length word of 2: u16 len, name, 8 rating bytes
 *   LineSets    8 lines x 8 bytes, 1-based roster numbers G LD RD LW C RW
 *   Teamname    length-prefixed strings: city, abbreviation, nickname
 */
#include "nhl94_roster_table.h"

#ifdef NHL94_ROSTER_RUNTIME
#include "genesis_runtime.h"

#include <stdio.h>
#include <string.h>

NhlRosterTeam   g_nhl_teams[NHL_NTEAMS];
NhlRosterPlayer g_nhl_players[NHL_NPLAYERS];

/* Names and team strings: every player name is < 40 bytes (gen_roster.py). */
static char s_pool[NHL_NPLAYERS * 40 + NHL_NTEAMS * 3 * 64];
static int s_state; /* 0 not tried, 1 loaded, -1 refused */

static uint32_t crc_update(uint32_t crc, const uint8_t *p, size_t n)
{
    crc = ~crc;
    while (n--) {
        crc ^= *p++;
        for (int k = 0; k < 8; k++) crc = (crc >> 1) ^ (0xEDB88320u & (0u - (crc & 1u)));
    }
    return ~crc;
}

static uint16_t be16(const uint8_t *rom, uint32_t a) { return (uint16_t)(rom[a] << 8 | rom[a + 1]); }
static uint32_t be32(const uint8_t *rom, uint32_t a)
{
    return (uint32_t)rom[a] << 24 | (uint32_t)rom[a + 1] << 16 | (uint32_t)rom[a + 2] << 8 | rom[a + 3];
}

static void clear(void)
{
    memset(g_nhl_teams, 0, sizeof g_nhl_teams);
    memset(g_nhl_players, 0, sizeof g_nhl_players);
}

int nhl94_roster_load(const uint8_t *rom, uint32_t size)
{
    size_t pool = 0;
    unsigned np = 0;
    uint32_t crc = 0;

    clear();
    if (!rom || size < 0x100000u || be32(rom, 0x30A) != 0) return 0;
    for (unsigned t = 0; t < NHL_NTEAMS; t++) {
        uint32_t base = be32(rom, 0x30E + 4 * t), a;
        uint16_t hdr[6];
        const char *str[3];
        if (base < 0x30E + 4 * NHL_NTEAMS || base >= 0x100000u - 64 || (base & 1)) goto bad;
        for (int i = 0; i < 6; i++) hdr[i] = be16(rom, base + 2 * i);
        a = base + hdr[2];
        for (int i = 0; i < 3; i++) {   /* city, abbreviation, nickname */
            uint16_t n = be16(rom, a);
            size_t len = 0;
            if (n < 2 || n >= 64 || pool + 64 > sizeof s_pool) goto bad;
            while (len < (size_t)(n - 2) && rom[a + 2 + len]) len++;
            memcpy(s_pool + pool, rom + a + 2, len);
            s_pool[pool + len] = '\0';
            str[i] = s_pool + pool;
            pool += len + 1;
            a += n;
        }
        const uint8_t *l1 = rom + base + hdr[3];   /* line 1 */
        NhlRosterTeam *tm = &g_nhl_teams[t];
        tm->city = str[0];
        tm->abbr = str[1];
        tm->nick = str[2];
        tm->first = (uint16_t)np;
        for (int r = 0; r < 6; r++) tm->line1[r] = l1[r];
        uint32_t p = base + hdr[0];
        unsigned slot = 0;
        while (be16(rom, p) != 2) {
            uint16_t ln = be16(rom, p);
            size_t len = (size_t)ln - 2;
            if (ln < 4 || ln > 40 || slot >= 26 || np >= NHL_NPLAYERS || pool + 41 > sizeof s_pool) goto bad;
            while (len > 0 && rom[p + 2 + len - 1] == 0) len--;   /* rstrip the even pad */
            NhlRosterPlayer *pl = &g_nhl_players[np];
            memcpy(s_pool + pool, rom + p + 2, len);
            s_pool[pool + len] = '\0';
            pl->name = s_pool + pool;
            pool += len + 1;
            pl->team = (uint8_t)t;
            pl->slot = (uint8_t)slot;
            memcpy(pl->attr, rom + p + ln, 8);
            unsigned role = 7;
            for (unsigned r = 0; r < 6; r++)
                if (l1[r] == slot + 1) role = r;
            pl->flags = (uint8_t)((pl->attr[5] == 0 ? 1u : 0u) | role << 1);
            {   /* the table CRC, as gen_roster.py crc_of() */
                uint8_t ts[2] = {(uint8_t)t, (uint8_t)slot};
                crc = crc_update(crc, ts, 2);
                crc = crc_update(crc, pl->attr, 8);
                crc = crc_update(crc, (const uint8_t *)pl->name, len + 1);
            }
            p += ln + 8u;
            slot++;
            np++;
        }
        tm->count = (uint16_t)slot;
    }
    if (np != NHL_NPLAYERS || crc != g_nhl_table_crc) goto bad;
    return 1;
bad:
    clear();
    return 0;
}

void nhl94_roster_ensure(void)
{
    if (s_state) return;
    /* The pre-boot waiting room can ask before the cartridge is mapped: an
     * empty team table then, and the next call tries again. */
    if (be32(g_rom, 0x30E) == 0) return;
    s_state = nhl94_roster_load(g_rom, 0x100000u) ? 1 : -1;
    if (s_state < 0)
        fprintf(stderr, "nhl94_roster: this ROM's rosters do not match the build's table "
                        "(crc %08X) -- build picker empty\n", (unsigned)g_nhl_table_crc);
}
#endif
