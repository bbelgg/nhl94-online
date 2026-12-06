/*
 * toy_asyncify.c — W0a toy: can a suspended Emscripten (Asyncify) fiber be
 * snapshotted and restored the way the runner's rollback does it?
 *
 * The game fiber runs a recursive function with
 *   - wasm locals live across the yield (spilled by Asyncify on unwind),
 *   - an address-taken local array (lives on the C shadow stack),
 *   - a linked list of address-taken frames, head in a global (the runner's
 *     recomp_tail_frame pattern: absolute pointers INTO the shadow stack),
 * and yields mid-recursion once per "frame", at data-dependent depths.
 *
 * main: run W frames, snapshot (globals + fiber), run N frames recording a
 * per-frame hash, restore, replay N frames, compare. Repeated K times, from
 * several snapshot points. Modes:
 *   full   : globals + fiber struct + shadow stack span + asyncify buffer
 *   nobuf  : globals + fiber struct + shadow stack (no asyncify buffer)
 *   nostack: globals + fiber struct + asyncify buffer (no shadow stack)
 */
#include <emscripten.h>
#include <emscripten/fiber.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CSTACK_SIZE   (1u << 20)
#define ASTACK_SIZE   (1u << 20)

static emscripten_fiber_t main_f, game_f;
static unsigned char *game_cstack, *game_astack, *main_astack;

typedef struct Frame { struct Frame *prev; uint32_t tag; } Frame;

/* "Game state" (stands in for 68K RAM + CPU + glue statics). */
static struct {
    Frame   *tail;      /* absolute pointer into the fiber's shadow stack */
    uint64_t acc;
    uint32_t rng;
    uint32_t input;     /* written by main before each resume */
    uint32_t yields;
} G;

static uint64_t fnv(uint64_t h, uint32_t v)
{
    for (int i = 0; i < 4; i++) { h ^= (v >> (8 * i)) & 0xFF; h *= 1099511628211ull; }
    return h;
}

static uint64_t state_hash(void)
{
    uint64_t h = 1469598103934665603ull;
    h = fnv(h, (uint32_t)G.acc); h = fnv(h, (uint32_t)(G.acc >> 32));
    h = fnv(h, G.rng); h = fnv(h, G.yields);
    for (Frame *f = G.tail; f; f = f->prev) h = fnv(h, f->tag);
    return h;
}

static void game_yield(void)
{
    G.yields++;
    emscripten_fiber_swap(&game_f, &main_f);
}

__attribute__((noinline))
static uint32_t rec(int depth, uint32_t x)
{
    Frame fr = { G.tail, x ^ (uint32_t)depth };
    G.tail = &fr;
    volatile uint32_t arr[8];                 /* shadow-stack local */
    for (int i = 0; i < 8; i++) arr[i] = x * 2654435761u + (uint32_t)i * 40503u;
    uint32_t a = x * 2246822519u + (uint32_t)depth;   /* wasm locals */
    uint32_t b = a ^ (a >> 13);
    double d = (double)a * 0.5 + depth;               /* f64 local across yield */
    uint32_t r;
    if (depth == 0) {
        r = a ^ G.input;
    } else {
        r = rec(depth - 1, b);
        if (((x ^ (uint32_t)depth ^ G.rng) % 7u) == 0) {
            G.rng = G.rng * 1103515245u + 12345u;
            game_yield();                     /* suspended with all of the above live */
            r ^= G.input * 31u;
        }
        r += arr[depth & 7] + (uint32_t)(int64_t)d;
    }
    G.acc = G.acc * 6364136223846793005ull + r + b;
    G.tail = fr.prev;
    return r ^ b ^ arr[(depth + 3) & 7];
}

static void game_entry(void *arg)
{
    (void)arg;
    for (uint32_t it = 0;; it++) {
        uint32_t depth = 40 + (G.rng >> 7) % 60;    /* 40..99 deep */
        uint32_t r = rec((int)depth, it ^ G.input);
        G.acc ^= r;
        if ((it & 3) == 0) game_yield();            /* also yield at the top level */
    }
}

/* ---- snapshot ---------------------------------------------------------- */

typedef struct Snap {
    typeof(G) g;
    emscripten_fiber_t fib;
    uintptr_t sp_lo; size_t sp_len; unsigned char *sp_bytes;
    size_t as_len; unsigned char *as_bytes;
} Snap;

enum { MODE_FULL, MODE_NOBUF, MODE_NOSTACK };

static void snap_save(Snap *s)
{
    s->g = G;
    s->fib = game_f;
    s->sp_lo = (uintptr_t)game_f.stack_ptr;
    s->sp_len = (uintptr_t)game_f.stack_base - s->sp_lo;
    s->sp_bytes = malloc(s->sp_len);
    memcpy(s->sp_bytes, (void *)s->sp_lo, s->sp_len);
    s->as_len = (uintptr_t)game_f.asyncify_data.stack_ptr - (uintptr_t)game_astack;
    s->as_bytes = malloc(s->as_len);
    memcpy(s->as_bytes, game_astack, s->as_len);
}

static void snap_load(const Snap *s, int mode)
{
    G = s->g;
    game_f = s->fib;
    if (mode != MODE_NOSTACK) memcpy((void *)s->sp_lo, s->sp_bytes, s->sp_len);
    if (mode != MODE_NOBUF)   memcpy(game_astack, s->as_bytes, s->as_len);
}

static uint32_t input_for(uint32_t frame) { return frame * 2654435761u ^ 0xA5A5u; }

static uint32_t s_frame;
static void run_frame(void)
{
    G.input = input_for(s_frame++);
    emscripten_fiber_swap(&main_f, &game_f);
}

static int trial(int warm, int n, int reps, int mode, const char *name)
{
    /* fresh fiber each trial */
    memset(&G, 0, sizeof G);
    G.rng = 12345;
    s_frame = 0;
    emscripten_fiber_init(&game_f, game_entry, NULL, game_cstack, CSTACK_SIZE,
                          game_astack, ASTACK_SIZE);
    for (int i = 0; i < warm; i++) run_frame();

    Snap s; snap_save(&s);
    uint32_t f0 = s_frame;
    uint64_t *ref = malloc(sizeof(uint64_t) * n);
    size_t max_as = 0, max_sp = 0;
    for (int i = 0; i < n; i++) {
        run_frame();
        ref[i] = state_hash();
        size_t as = (uintptr_t)game_f.asyncify_data.stack_ptr - (uintptr_t)game_astack;
        size_t sp = (uintptr_t)game_f.stack_base - (uintptr_t)game_f.stack_ptr;
        if (as > max_as) max_as = as;
        if (sp > max_sp) max_sp = sp;
    }
    int bad = 0;
    for (int r = 0; r < reps && !bad; r++) {
        snap_load(&s, mode);
        s_frame = f0;
        for (int i = 0; i < n; i++) {
            run_frame();
            if (state_hash() != ref[i]) { bad = 1 + i; break; }
        }
    }
    printf("[%s] warm=%d n=%d reps=%d snapshot: shadow=%zu B asyncify=%zu B | max during run: shadow=%zu asyncify=%zu -> %s",
           name, warm, n, reps, s.sp_len, s.as_len, max_sp, max_as, bad ? "MISMATCH" : "IDENTICAL");
    if (bad) printf(" (first bad replay frame %d)", bad - 1);
    printf("\n");
    free(ref); free(s.sp_bytes); free(s.as_bytes);
    return bad ? 1 : 0;
}

int main(int argc, char **argv)
{
    game_cstack = aligned_alloc(16, CSTACK_SIZE);
    game_astack = aligned_alloc(16, ASTACK_SIZE);
    main_astack = aligned_alloc(16, 64 * 1024);
    emscripten_fiber_init_from_current_context(&main_f, main_astack, 64 * 1024);

    int fails = 0;
    int warms[] = { 1, 7, 23, 100, 311 };
    for (unsigned w = 0; w < sizeof warms / sizeof warms[0]; w++)
        fails += trial(warms[w], 200, 3, MODE_FULL, "full");

    /* timing: frames/s with the swap pair, and save/load cost */
    {
        memset(&G, 0, sizeof G); G.rng = 12345; s_frame = 0;
        emscripten_fiber_init(&game_f, game_entry, NULL, game_cstack, CSTACK_SIZE,
                              game_astack, ASTACK_SIZE);
        double t0 = emscripten_get_now();
        for (int i = 0; i < 100000; i++) run_frame();
        double t1 = emscripten_get_now();
        Snap s; double ts = 0, tl = 0;
        for (int i = 0; i < 1000; i++) {
            run_frame();
            double a = emscripten_get_now(); snap_save(&s); double b = emscripten_get_now();
            snap_load(&s, MODE_FULL); double c = emscripten_get_now();
            ts += b - a; tl += c - b; free(s.sp_bytes); free(s.as_bytes);
        }
        printf("[timing] %.3f us per resume+yield round trip (incl. game work); save %.3f us, load %.3f us\n",
               (t1 - t0) * 1000.0 / 100000, ts, tl);
    }

    int only = argc > 1 ? atoi(argv[1]) : 0;
    int nb = -1, ns = -1;
    if (only == 0 || only == 1) { printf("control nobuf...\n"); fflush(stdout); nb = trial(23, 200, 1, MODE_NOBUF, "nobuf (shadow stack only)"); }
    if (only == 0 || only == 2) { printf("control nostack...\n"); fflush(stdout); ns = trial(23, 200, 1, MODE_NOSTACK, "nostack (asyncify buffer only)"); }
    printf("RESULT full=%s nobuf=%s nostack=%s\n", fails ? "FAIL" : "PASS",
           nb < 0 ? "-" : nb ? "diverges" : "same", ns < 0 ? "-" : ns ? "diverges" : "same");
    return fails;
}
