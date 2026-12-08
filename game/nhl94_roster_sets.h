/*
 * nhl94_roster_sets.h - play NHL 94 with another season's rosters (a "roster
 * pack", tools/rosters/make_roster_pack.py) on the unchanged cartridge.
 *
 *   NHL94_ROSTER_PACK=<path>   the pack to play with; unset = the cartridge's own rosters
 *
 * The pack's image is mapped at $400000 (the engine's expansion bank) and the
 * cartridge's team list ($30E) and featured pictures list ($0F92F4) are pointed
 * at it before the game's first instruction (GameSpec.on_post_reset). Online the
 * pack id rides in the session image ("nhl94.roster=<id>"): a peer with another
 * pack, or none, refuses the session. docs/ROSTER_SETS.md.
 */
#ifndef NHL94_ROSTER_SETS_H
#define NHL94_ROSTER_SETS_H
#include <stddef.h>
#include <stdint.h>
#include "nhl94_roster_table.h"

/* 1 = a pack is in use (NHL94_ROSTER_PACK named one and it loaded). A pack that
 * is named but bad stops the process: running the cartridge's rosters instead
 * would split a session. */
int nhl94_rs_active(void);
/* The pack id: CRC32 of the whole pack file; 0 = the cartridge's rosters. */
uint32_t nhl94_rs_id(void);
/* GameSpec.on_post_reset: map the pack and repoint the cartridge's lists. */
void nhl94_rs_apply(void);

/* The build picker's table: the pack's rosters when one is active, else the
 * cartridge table (nhl94_roster_table.c / nhl94_roster_runtime.c). */
const NhlRosterTeam   *nhl94_rs_teams(void);
const NhlRosterPlayer *nhl94_rs_players(void);
unsigned               nhl94_rs_nplayers(void);
uint32_t               nhl94_rs_table_crc(void);
/* 1 when `base` may hold a team record (cartridge below $100000, or the pack). */
int nhl94_rs_team_base_ok(uint32_t base);

/* Session image: append ";nhl94.roster=<id>" when a pack is active; adopt
 * refuses (1) a host image whose roster is not this process's. */
void nhl94_rs_config_image(char *out, size_t cap);
int  nhl94_rs_adopt(const char *image);

/* Tests: load a pack from memory instead of NHL94_ROSTER_PACK (no apply). */
int nhl94_rs_load_bytes(const uint8_t *pack, size_t size, char *why, size_t why_cap);

#endif
