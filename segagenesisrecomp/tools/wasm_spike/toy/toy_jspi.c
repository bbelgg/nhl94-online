/*
 * toy_jspi.c — the same snapshot pattern under JSPI (-sJSPI). Emscripten's
 * fiber API is Asyncify-only, so the "fiber" here is a JSPI-promising export
 * (game_run) that suspends on an async import (js_yield) once per frame;
 * the driver is JS (toy_jspi_driver.js, --post-js).
 *
 * Under JSPI the suspended wasm frames (locals, return addresses) live in
 * the engine's own stack segment, not in linear memory. Only the C shadow
 * stack is addressable. The test copies everything that IS addressable
 * (globals + shadow stack span) and checks whether replay matches.
 */
#include <emscripten.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct Frame { struct Frame *prev; uint32_t tag; } Frame;
static struct { Frame *tail; uint64_t acc; uint32_t rng, input, yields; } G;
static uintptr_t s_stack_base, s_sp_at_yield;

EM_ASYNC_JS(void, js_yield, (), { await Module.onYield(); });

static void game_yield(void)
{
    volatile char marker;
    G.yields++;
    s_sp_at_yield = (uintptr_t)&marker - 256;
    js_yield();
}

__attribute__((noinline))
static uint32_t rec(int depth, uint32_t x)
{
    Frame fr = { G.tail, x ^ (uint32_t)depth };
    G.tail = &fr;
    volatile uint32_t arr[8];
    for (int i = 0; i < 8; i++) arr[i] = x * 2654435761u + (uint32_t)i * 40503u;
    uint32_t a = x * 2246822519u + (uint32_t)depth;
    uint32_t b = a ^ (a >> 13);
    double d = (double)a * 0.5 + depth;
    uint32_t r;
    if (depth == 0) {
        r = a ^ G.input;
    } else {
        r = rec(depth - 1, b);
        if (((x ^ (uint32_t)depth ^ G.rng) % 7u) == 0) {
            G.rng = G.rng * 1103515245u + 12345u;
            game_yield();
            r ^= G.input * 31u;
        }
        r += arr[depth & 7] + (uint32_t)(int64_t)d;
    }
    G.acc = G.acc * 6364136223846793005ull + r + b;
    G.tail = fr.prev;
    return r ^ b ^ arr[(depth + 3) & 7];
}

EMSCRIPTEN_KEEPALIVE void game_run(void)
{
    volatile char top;
    s_stack_base = (uintptr_t)&top + 64;
    memset(&G, 0, sizeof G);
    G.rng = 12345;
    for (uint32_t it = 0;; it++) {
        uint32_t depth = 40 + (G.rng >> 7) % 60;
        uint32_t r = rec((int)depth, it ^ G.input);
        G.acc ^= r;
        if ((it & 3) == 0) game_yield();
    }
}

static uint64_t fnv(uint64_t h, uint32_t v)
{
    for (int i = 0; i < 4; i++) { h ^= (v >> (8 * i)) & 0xFF; h *= 1099511628211ull; }
    return h;
}

EMSCRIPTEN_KEEPALIVE double state_hash(void)
{
    uint64_t h = 1469598103934665603ull;
    h = fnv(h, (uint32_t)G.acc); h = fnv(h, (uint32_t)(G.acc >> 32));
    h = fnv(h, G.rng); h = fnv(h, G.yields);
    for (Frame *f = G.tail; f; f = f->prev) h = fnv(h, f->tag);
    return (double)(h >> 12);
}

EMSCRIPTEN_KEEPALIVE void set_input(uint32_t v) { G.input = v; }

static unsigned char *s_snap; static size_t s_snap_len; static uintptr_t s_snap_lo;
static typeof(G) s_snap_g;
EMSCRIPTEN_KEEPALIVE int snap_save(void)
{
    s_snap_g = G;
    s_snap_lo = s_sp_at_yield;
    s_snap_len = s_stack_base - s_snap_lo;
    free(s_snap);
    s_snap = malloc(s_snap_len);
    memcpy(s_snap, (void *)s_snap_lo, s_snap_len);
    return (int)s_snap_len;
}
EMSCRIPTEN_KEEPALIVE void snap_load(void)
{
    G = s_snap_g;
    memcpy((void *)s_snap_lo, s_snap, s_snap_len);
}
