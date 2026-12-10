/*
 * nhl94_view.h - per-player camera views for NHL Hockey '94 on top of the
 * engine's speculative views (runner/multiview.h). See nhl94_view.c.
 */
#ifndef NHL94_VIEW_H
#define NHL94_VIEW_H
#include <stdint.h>
#include <stdio.h>

/* GameSpec.view_prepare */
void nhl94_view_prepare(int view_index, void *user);
/* GameSpec.view_ready: the last view tick displayed the view's frame. */
int  nhl94_view_ready(int view_index, void *user);
int  nhl94_view_display_needs_tick(int view_index, void *user);
/* GameSpec.view_interp_edit / view_interp_overlay: high-refresh pictures
 * (SMOOTH_PLAY_PLAN.md lever F). */
struct GVDP;
int  nhl94_view_interp_edit(int view_index, void *user, double t, uint32_t tick, struct GVDP *vdp);
void nhl94_view_interp_overlay(uint32_t *pixels, int w, int h, int stride, int view_index, double t);
/* GameSpec.view_default_count: number of entries in the view list. */
int  nhl94_view_default_count(void);
/* GameSpec.view_geometry: the zoomed view's extra columns / rows. */
void nhl94_view_geometry(int view_index, void *user, int *extra_cols, int *extra_rows);
/* GameSpec.present_overlay: a view's held picture through a stoppage, then
 * the name tags (nhl94_tags_present_overlay). */
void nhl94_view_present_overlay(uint32_t *pixels, int w, int h, int stride, int view_index);
/* GameSpec.instruction_hook (game.toml game_hook sites). Returns 1 only for
 * find3d in a zoomed view's speculative tick (replaced by a wider cull). */
int  nhl94_view_instruction_hook(uint32_t pc);

/* The team (0 home, 1 away) whose player view `view_index` is, for the name tags;
 * -1 when the view belongs to the local seat (the seat-derived view) or is unknown. */
int  nhl94_view_team(int view_index);
/* 1 while the seat view is the shared one (two or more people at this computer). */
int  nhl94_view_shared(void);
/* Person 0's seat (what this process presents) and the seats of every person at
 * this computer (bit k = seat k): the name tags. */
int  nhl94_view_local_seat(void);
unsigned nhl94_view_local_mask(void);
/* Which of two or more people at this computer plays `seat` (0..3, also the pad
 * whose star marks him), or -1: nobody here, or only one person here. */
int  nhl94_view_local_person(int seat);
/* GameSpec.local_pad_filter: the other team's d-pad turned 180 degrees in the
 * shared view (see nhl94_view.c). */
uint16_t nhl94_local_pad_filter(int person, int player, uint16_t buttons);

/* Launcher "View zoom" (nhl94_mode.c): quarter steps 4 (1x), 5 (1.25x),
 * 6 (1.5x), 8 (2x); 0 = default (1.5x for position lock, else 1x). */
void nhl94_view_set_zoom_setting(int q);
int  nhl94_view_zoom_setting(void);

/* Camera / zoom hotkeys in nhl94-control.ini (camera_key, camera_pad,
 * zoom_key, zoom_pad): returns 1 when `key` was one of them. */
int  nhl94_view_hotkey_ini_key(const char *key, const char *val);
void nhl94_view_hotkeys_ini_write(FILE *f);   /* nhl94_mode.c save */

#endif /* NHL94_VIEW_H */
