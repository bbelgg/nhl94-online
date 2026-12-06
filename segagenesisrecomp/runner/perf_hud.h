/* perf_hud.h - optional on-screen performance and netplay HUD.
 *
 * Host presentation only: drawn over the presented picture with the SDL
 * renderer, never into the guest frame, never part of any state, digest or
 * netplay input. Toggle with F3 (perf_hud_toggle); GENESIS_HUD=1 starts it on.
 *
 * Every number is a rolling window of about one second, refreshed twice a
 * second. The main loop reports what it already knows (ticks run, presents,
 * host work, the picture handed to the display); netplay numbers come from
 * genesis_netplay_hud_stats().
 */
#ifndef GENESIS_PERF_HUD_H
#define GENESIS_PERF_HUD_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct SDL_Renderer;

void perf_hud_init(int initially_on);
int  perf_hud_visible(void);
void perf_hud_set_visible(int on);
/* Flip visibility; returns the new state. */
int  perf_hud_toggle(void);

/* Guest tick rate the pacer aims at (frames per second). */
void perf_hud_set_tick_hz(double hz);
/* One guest tick ran this pass. */
void perf_hud_note_tick(void);
/* Host work this pass, before any pacing wait (performance-counter units). */
void perf_hud_note_work(uint64_t counts, uint64_t freq);
/* A tick that was not presented on purpose (catch-up, slow-device LOD). */
void perf_hud_note_skip(void);
/* The current slow-device level (0 = every tick presented). */
void perf_hud_set_lod(int level);
/* The picture about to be presented (ARGB, `stride` pixels per row). Only
 * hashed while the HUD is visible: an identical picture counts as a repeat. */
void perf_hud_note_picture(const uint32_t *pixels, int stride, int width, int height);
/* SDL_RenderPresent returned (counter units). */
void perf_hud_note_present(uint64_t now, uint64_t freq);
/* Draw over the current render target (call right before SDL_RenderPresent). */
void perf_hud_draw(struct SDL_Renderer *renderer);
/* Optional: called with the new state whenever the user toggles the HUD
 * (the browser page remembers it). */
void perf_hud_set_toggle_listener(void (*fn)(int on));

#ifdef __cplusplus
}
#endif

#endif
