/* perf_hud.c - optional on-screen performance and netplay HUD (perf_hud.h).
 *
 * The text is drawn with the shared 8x8 bitmap font into a small ARGB texture
 * that is rebuilt twice a second and copied over the picture at physical
 * pixel size (1 or 2 screen pixels per font pixel), so it stays small and
 * sharp whatever the game's logical size or zoom. Nothing here runs guest
 * code or touches guest, snapshot or netplay state.
 */
#include "perf_hud.h"

#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <SDL2/SDL.h>

#include "overlay_draw.h"
#if GENESIS_HAS_RECOMP_NET
#include "genesis_netplay.h"
#endif

#define HUD_LINES 6
#define HUD_COLS 40
#define HUD_PAD 3
#define HUD_W (HUD_COLS * 8 + 2 * HUD_PAD)
#define HUD_H (HUD_LINES * 10 + 2 * HUD_PAD)

#define C_TEXT 0xFFE8E8E8u
#define C_GOOD 0xFF7CE07Cu
#define C_WARN 0xFFFFD040u
#define C_BAD  0xFFFF5A4Au
#define C_DIM  0xFF9AA4B0u
#define C_BG   0xB0101418u

typedef struct {
    uint32_t ticks, presents, fresh, repeats, late, skips;
    double work_sum_ms, work_max_ms, gap_max_ms;
    uint32_t work_n;
} HudWin;

static struct {
    int on;
    int inited;
    double tick_hz;
    int lod;
    HudWin w;
    uint64_t win_start, last_present, freq;
    uint64_t last_hash;
    int have_hash, picture_noted, picture_new;
    /* the text shown (rebuilt each window) */
    char line[HUD_LINES][HUD_COLS + 1];
    uint32_t color[HUD_LINES];
    int lines;
    int dirty;
    int box_w, box_h;   /* used part of the texture */
    SDL_Texture *tex;
    SDL_Renderer *tex_owner;
    uint32_t pixels[HUD_W * HUD_H];
    void (*listener)(int on);
#if GENESIS_HAS_RECOMP_NET
    GenesisNetHudStats net_prev;
    int net_prev_ok;
#endif
} s_hud;

void perf_hud_init(int initially_on)
{
    memset(&s_hud, 0, sizeof s_hud);
    s_hud.inited = 1;
    s_hud.on = initially_on != 0;
    s_hud.tick_hz = 60000.0 / 1001.0;
}

int perf_hud_visible(void) { return s_hud.on; }

void perf_hud_set_visible(int on)
{
    on = on != 0;
    if (on == s_hud.on) return;
    s_hud.on = on;
    /* Start a fresh window so the first numbers are not stale. */
    memset(&s_hud.w, 0, sizeof s_hud.w);
    s_hud.win_start = 0;
    s_hud.have_hash = 0;
    s_hud.lines = 0;
#if GENESIS_HAS_RECOMP_NET
    s_hud.net_prev_ok = 0;
#endif
}

int perf_hud_toggle(void)
{
    perf_hud_set_visible(!s_hud.on);
    if (s_hud.listener) s_hud.listener(s_hud.on);
    return s_hud.on;
}

void perf_hud_set_toggle_listener(void (*fn)(int on)) { s_hud.listener = fn; }
void perf_hud_set_tick_hz(double hz) { if (hz > 1.0) s_hud.tick_hz = hz; }
void perf_hud_set_lod(int level) { s_hud.lod = level; }

void perf_hud_note_tick(void) { if (s_hud.on) s_hud.w.ticks++; }
void perf_hud_note_skip(void) { if (s_hud.on) s_hud.w.skips++; }

void perf_hud_note_work(uint64_t counts, uint64_t freq)
{
    if (!s_hud.on || !freq) return;
    double ms = (double)counts * 1000.0 / (double)freq;
    s_hud.w.work_sum_ms += ms;
    s_hud.w.work_n++;
    if (ms > s_hud.w.work_max_ms) s_hud.w.work_max_ms = ms;
}

/* 64-bit multiply-mix over the picture; equality is all that matters. */
static uint64_t picture_hash(const uint32_t *px, int stride, int width, int height)
{
    uint64_t h = 0x9E3779B97F4A7C15ull;
    for (int y = 0; y < height; ++y) {
        const uint32_t *row = px + (size_t)y * (size_t)stride;
        int x = 0;
        for (; x + 1 < width; x += 2) {
            uint64_t v = (uint64_t)row[x] | ((uint64_t)row[x + 1] << 32);
            h = (h ^ v) * 0x100000001B3ull;
            h ^= h >> 29;
        }
        if (x < width) h = (h ^ row[x]) * 0x100000001B3ull;
    }
    return h;
}

void perf_hud_note_picture(const uint32_t *pixels, int stride, int width, int height)
{
    if (!s_hud.on || !pixels || width <= 0 || height <= 0) return;
    uint64_t h = picture_hash(pixels, stride, width, height);
    s_hud.picture_noted = 1;
    s_hud.picture_new = !s_hud.have_hash || h != s_hud.last_hash;
    s_hud.last_hash = h;
    s_hud.have_hash = 1;
}

static void put_line(uint32_t color, const char *fmt, ...)
{
    if (s_hud.lines >= HUD_LINES) return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(s_hud.line[s_hud.lines], sizeof s_hud.line[0], fmt, ap);
    va_end(ap);
    for (char *c = s_hud.line[s_hud.lines]; *c; ++c)
        if (*c >= 'a' && *c <= 'z') *c = (char)(*c - 'a' + 'A');
    s_hud.color[s_hud.lines++] = color;
}

static uint32_t worst(uint32_t a, uint32_t b)
{
    int ra = a == C_BAD ? 2 : a == C_WARN ? 1 : 0, rb = b == C_BAD ? 2 : b == C_WARN ? 1 : 0;
    return ra >= rb ? a : b;
}

static void build_text(double secs)
{
    const HudWin *w = &s_hud.w;
    double per = 1000.0 / s_hud.tick_hz;
    double fps = w->presents / secs, fresh = w->fresh / secs, tick = w->ticks / secs;
    double work = w->work_n ? w->work_sum_ms / w->work_n : 0.0;

    s_hud.lines = 0;
    uint32_t c = C_GOOD;
    if (fresh < s_hud.tick_hz - 1.5 || w->late) c = C_WARN;
    if (fresh < s_hud.tick_hz * 0.9 || w->late > 3) c = C_BAD;
    put_line(c, "FPS %.0f NEW %.0f REP %u MISS %u", fps, fresh, w->repeats, w->late);
    c = w->work_max_ms > per * 0.85 ? C_BAD : w->work_max_ms > per * 0.6 ? C_WARN : C_TEXT;
    char extra[24] = "";
    if (s_hud.lod) snprintf(extra, sizeof extra, " LOD %d", s_hud.lod);
    else if (w->skips) snprintf(extra, sizeof extra, " SKIP %u", w->skips);
    put_line(c, "CPU %.1f MAX %.1f MS GAP %.0f%s", work, w->work_max_ms, w->gap_max_ms, extra);
    put_line(tick < s_hud.tick_hz * 0.99 ? C_WARN : C_DIM, "TICK %.2f HZ", tick);

#if GENESIS_HAS_RECOMP_NET
    GenesisNetHudStats n;
    if (genesis_netplay_hud_stats(&n, 1)) {
        const GenesisNetHudStats *p = s_hud.net_prev_ok ? &s_hud.net_prev : NULL;
        uint32_t rb = p ? n.rollbacks - p->rollbacks : 0u;
        uint64_t dsum = p ? n.depth_sum - p->depth_sum : 0u;
        uint64_t rus = p ? n.replay_us - p->replay_us : 0u;
        uint32_t own = p ? n.subs_own - p->subs_own : 0u;
        uint32_t all = p ? n.subs_total - p->subs_total : 0u;
        uint32_t holds = p ? n.holds - p->holds : 0u, bursts = p ? n.bursts - p->bursts : 0u;
        uint32_t fix = p ? (n.resyncs - p->resyncs) + (n.desyncs - p->desyncs) : 0u;

        c = n.rtt_ms > 180 ? C_BAD : n.rtt_ms > 100 ? C_WARN : C_GOOD;
        if (n.authority)
            put_line(c, "HOST PING %u JIT %u H %u D %u", n.rtt_ms, n.jitter_ms, n.H, n.delay);
        else if (n.slack > -128)
            put_line(worst(c, n.slack < 0 ? C_BAD : n.slack < 1 ? C_WARN : C_GOOD),
                     "PING %u JIT %u D %u SLACK %d", n.rtt_ms, n.jitter_ms, n.delay, (int)n.slack);
        else
            put_line(c, "PING %u JIT %u D %u", n.rtt_ms, n.jitter_ms, n.delay);

        double rps = rb / secs, depth = rb ? (double)dsum / rb : 0.0;
        c = n.depth_win_max > 8 ? C_WARN : C_TEXT;
        put_line(c, "RB %.1f/S DEPTH %.1f MAX %u CPU %.1fMS", rps, depth, n.depth_win_max,
                 rus / 1000.0 / secs);

        if (n.authority)
            put_line(all ? C_WARN : C_DIM, "SUBS %u FIX %u", all, fix);
        else
            put_line(own || fix ? C_BAD : holds || bursts ? C_WARN : C_DIM,
                     "LATE INPUTS %u HOLD %u BURST %u FIX %u", own, holds, bursts, fix);
        s_hud.net_prev = n;
        s_hud.net_prev_ok = 1;
    } else {
        s_hud.net_prev_ok = 0;
    }
#endif
    s_hud.dirty = 1;
}

void perf_hud_note_present(uint64_t now, uint64_t freq)
{
    if (!s_hud.on || !freq) return;
    s_hud.freq = freq;
    HudWin *w = &s_hud.w;
    w->presents++;
    if (!s_hud.picture_noted || s_hud.picture_new) w->fresh++;
    else w->repeats++;
    s_hud.picture_noted = 0;
    if (s_hud.last_present) {
        double gap = (double)(now - s_hud.last_present) * 1000.0 / (double)freq;
        if (gap > w->gap_max_ms) w->gap_max_ms = gap;
        /* A refresh went by without a new present: the host was late. */
        if (gap > 1.5 * 1000.0 / s_hud.tick_hz) w->late++;
    }
    s_hud.last_present = now;
    if (!s_hud.win_start) { s_hud.win_start = now; return; }
    double secs = (double)(now - s_hud.win_start) / (double)freq;
    if (secs >= 0.5) {
        build_text(secs);
        memset(w, 0, sizeof *w);
        s_hud.win_start = now;
    }
}

static void render_pixels(void)
{
    int rows = s_hud.lines ? s_hud.lines : 1;
    int cols = 0;
    for (int i = 0; i < s_hud.lines; ++i) {
        int n = (int)strlen(s_hud.line[i]);
        if (n > cols) cols = n;
    }
    if (!s_hud.lines) cols = 9;
    int bw = cols * 8 + 2 * HUD_PAD, bh = rows * 10 + 2 * HUD_PAD - 2;
    if (bw > HUD_W) bw = HUD_W;
    if (bh > HUD_H) bh = HUD_H;
    s_hud.box_w = bw;
    s_hud.box_h = bh;
    for (int i = 0; i < HUD_W * HUD_H; ++i) s_hud.pixels[i] = 0;
    gen_ovl_fill_rect(s_hud.pixels, HUD_W, HUD_H, 0, 0, bw, bh, C_BG);
    if (!s_hud.lines)
        gen_ovl_draw_text(s_hud.pixels, HUD_W, HUD_H, HUD_PAD, HUD_PAD, "HUD ...", C_DIM, 1);
    for (int i = 0; i < s_hud.lines; ++i)
        gen_ovl_draw_text(s_hud.pixels, HUD_W, HUD_H, HUD_PAD, HUD_PAD + i * 10,
                          s_hud.line[i], s_hud.color[i], 1);
}

void perf_hud_draw(SDL_Renderer *renderer)
{
    if (!s_hud.on || !renderer) return;
    if (s_hud.tex && s_hud.tex_owner != renderer) { SDL_DestroyTexture(s_hud.tex); s_hud.tex = NULL; }
    if (!s_hud.tex) {
        s_hud.tex = SDL_CreateTexture(renderer, SDL_PIXELFORMAT_ARGB8888,
                                      SDL_TEXTUREACCESS_STREAMING, HUD_W, HUD_H);
        if (!s_hud.tex) return;
        SDL_SetTextureBlendMode(s_hud.tex, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(s_hud.tex, SDL_ScaleModeNearest);
        s_hud.tex_owner = renderer;
        s_hud.dirty = 1;
    }
    if (s_hud.dirty) {
        render_pixels();
        SDL_UpdateTexture(s_hud.tex, NULL, s_hud.pixels, HUD_W * 4);
        s_hud.dirty = 0;
    }
    /* Physical pixels: leave the logical canvas for the copy, then restore. */
    int lw = 0, lh = 0, ow = 0, oh = 0;
    SDL_RenderGetLogicalSize(renderer, &lw, &lh);
    SDL_Rect vp;
    SDL_RenderGetViewport(renderer, &vp);
    if (lw > 0 && lh > 0) SDL_RenderSetLogicalSize(renderer, 0, 0);
    SDL_GetRendererOutputSize(renderer, &ow, &oh);
    /* Top right: the games keep their own labels at the top left. */
    int scale = oh >= 1000 ? 2 : 1;
    SDL_Rect src = { 0, 0, s_hud.box_w, s_hud.box_h };
    SDL_Rect dst = { ow - s_hud.box_w * scale - 8, 8, s_hud.box_w * scale, s_hud.box_h * scale };
    if (dst.x < 0) dst.x = 0;
    SDL_RenderCopy(renderer, s_hud.tex, &src, &dst);
    if (lw > 0 && lh > 0) SDL_RenderSetLogicalSize(renderer, lw, lh);
    else SDL_RenderSetViewport(renderer, &vp);
}
