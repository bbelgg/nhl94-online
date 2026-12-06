/*
 * fiber_compat_emscripten.inc -- wasm32 backend of fiber_compat (included by
 * fiber_compat.c when __EMSCRIPTEN__). SPIKE (W0a, docs/WASM_FIBER_SPIKE.md).
 *
 * Emscripten fibers on Asyncify (-sASYNCIFY). WASM has no addressable native
 * stack; a suspended fiber's execution state is entirely in linear memory:
 *
 *   1. the C shadow stack [ef.stack_ptr, stack_top): address-taken locals,
 *      by-value aggregates, the recompiler's tail-frame list. The engine owns
 *      the buffer and it never moves, so absolute pointers into it (and saved
 *      shadow-stack pointers inside the Asyncify data) stay valid when a
 *      snapshot is copied back into the SAME fiber.
 *   2. the Asyncify data buffer [astack_lo, ef.asyncify_data.stack_ptr):
 *      every wasm local of every frame on the fiber's call chain plus the
 *      call index each frame resumes at, written by the unwind at the yield.
 *   3. the emscripten_fiber_t itself: saved shadow stack pointer, the
 *      Asyncify cursor/limit and rewind_id (an interned id of the bottom
 *      function the rewind re-enters; stable for the process lifetime).
 *
 * Copying (1)+(2)+(3) back restores the fiber exactly (toy and game proven,
 * see the spike report). Like the native blob, a snapshot is only valid in
 * the process (wasm instance) and for the fiber that saved it.
 *
 * There are no guard pages in wasm (no mprotect). Shadow-stack overflow is
 * caught by Emscripten's stack limit checks when built with
 * -sSTACK_OVERFLOW_CHECK; Asyncify-buffer overflow traps in the unwind.
 */
#include <emscripten/fiber.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FIBER_IMPL_MAGIC   0x46494252u   /* 'FIBR' */
#define FIBER_SNAP_MAGIC   0x46534E57u   /* 'FSNW' (wasm layout) */
#define FIBER_SNAP_VERSION 1u

/* Asyncify data buffer per created fiber: holds the spilled wasm locals of
 * the whole suspended call chain. Peak use is reported by
 * fiber_wasm_asyncify_peak(); see the spike report for the game's numbers. */
#ifndef FIBER_ASYNCIFY_BYTES
#  define FIBER_ASYNCIFY_BYTES ((size_t)4u * 1024u * 1024u)
#endif
/* The converted thread's buffer: the scheduler's own chain is unwound on
 * every switch into the game fiber. */
#ifndef FIBER_THREAD_ASYNCIFY_BYTES
#  define FIBER_THREAD_ASYNCIFY_BYTES ((size_t)1u * 1024u * 1024u)
#endif

typedef struct fiber_impl {
    uint32_t           magic;
    int                is_thread;
    emscripten_fiber_t ef;
    fiber_entry_fn     entry;
    void              *arg;
    unsigned char     *cstack;      /* shadow stack, [stack_lo, stack_top) */
    size_t             cstack_size;
    unsigned char     *astack;      /* Asyncify data buffer */
    size_t             astack_size;
    uintptr_t          stack_lo;
    uintptr_t          stack_top;
    size_t             as_peak;     /* diagnostics */
} fiber_impl;

typedef struct FiberSnapHeader {
    uint32_t magic;
    uint32_t version;
    uint64_t stack_lo;     /* identity of the buffers the blob came from */
    uint64_t stack_top;
    uint64_t astack_lo;
    uint64_t span_lo;      /* shadow stack bytes [span_lo, stack_top) */
    uint64_t span_len;
    uint64_t as_len;       /* Asyncify bytes [astack_lo, astack_lo + as_len) */
    uint32_t fib_size;     /* sizeof(emscripten_fiber_t) */
    uint32_t reserved;
} FiberSnapHeader;

static fiber_impl *s_thread  = NULL;
static fiber_impl *s_current = NULL;

/* Spike instrumentation: switch count and the time a switch costs, measured
 * from just before emscripten_fiber_swap in one context to the first
 * instruction after it in the other (unwind + JS trampoline + rewind). */
static double   s_sw_mark, s_sw_ms_in, s_sw_ms_out;
static uint64_t s_sw_in, s_sw_out, s_sw_main_bytes, s_sw_game_bytes;
void fiber_wasm_report(void);
void fiber_wasm_report(void)
{
    if (!s_sw_in) return;
    fprintf(stderr, "[fiber-wasm] switches in=%llu out=%llu | cost in(main->game)=%.3f ms total %.3f us avg"
            " | out(game->main)=%.3f ms total %.3f us avg | avg unwound bytes main=%llu game=%llu\n",
            (unsigned long long)s_sw_in, (unsigned long long)s_sw_out,
            s_sw_ms_in, s_sw_ms_in * 1000.0 / (double)s_sw_in,
            s_sw_ms_out, s_sw_out ? s_sw_ms_out * 1000.0 / (double)s_sw_out : 0.0,
            (unsigned long long)(s_sw_main_bytes / s_sw_in),
            (unsigned long long)(s_sw_out ? s_sw_game_bytes / s_sw_out : 0));
}

static FIBER_NORETURN void fiber_fatal(const char *what)
{
    fprintf(stderr, "[fiber] FATAL: %s\n", what);
    fflush(stderr);
    abort();
}

static void fiber_wasm_entry(void *p)
{
    fiber_impl *f = (fiber_impl *)p;
    f->entry(f->arg);
    fiber_fatal("fiber entry returned (it is contracted to loop forever)");
}

static void fiber_wasm_init(fiber_impl *f)
{
    memset(&f->ef, 0, sizeof f->ef);
    emscripten_fiber_init(&f->ef, fiber_wasm_entry, f, f->cstack, f->cstack_size,
                          f->astack, f->astack_size);
}

static fiber_impl *as_created(fiber_t fiber, const char *op)
{
    fiber_impl *f = (fiber_impl *)fiber;
    if (!f || f->magic != FIBER_IMPL_MAGIC || f->is_thread || !f->cstack)
        return NULL;
    if (f == s_current) {
        char msg[128];
        snprintf(msg, sizeof msg, "%s on the currently running fiber", op);
        fiber_fatal(msg);
    }
    return f;
}

fiber_t fiber_convert_thread(void)
{
    if (s_thread) return (fiber_t)s_thread;
    fiber_impl *f = (fiber_impl *)calloc(1, sizeof *f);
    if (!f) return NULL;
    f->magic = FIBER_IMPL_MAGIC;
    f->is_thread = 1;
    f->astack_size = FIBER_THREAD_ASYNCIFY_BYTES;
    f->astack = (unsigned char *)aligned_alloc(16, f->astack_size);
    if (!f->astack) { free(f); return NULL; }
    emscripten_fiber_init_from_current_context(&f->ef, f->astack, f->astack_size);
    s_thread = f;
    s_current = f;
    atexit(fiber_wasm_report);
    return (fiber_t)f;
}

fiber_t fiber_create(size_t commit, size_t reserve, fiber_entry_fn entry, void *arg)
{
    if (!entry) return NULL;
    size_t stack_size = reserve > commit ? reserve : commit;
    stack_size = (stack_size + 15u) & ~(size_t)15u;
    if (stack_size < 64u * 1024u) stack_size = 64u * 1024u;
    fiber_impl *f = (fiber_impl *)calloc(1, sizeof *f);
    if (!f) return NULL;
    f->magic = FIBER_IMPL_MAGIC;
    f->entry = entry;
    f->arg = arg;
    f->cstack_size = stack_size;
    f->cstack = (unsigned char *)aligned_alloc(16, stack_size);
    f->astack_size = FIBER_ASYNCIFY_BYTES;
    f->astack = (unsigned char *)aligned_alloc(16, f->astack_size);
    if (!f->cstack || !f->astack) {
        free(f->cstack); free(f->astack); free(f);
        return NULL;
    }
    f->stack_lo = (uintptr_t)f->cstack;
    f->stack_top = (uintptr_t)f->cstack + stack_size;
    fiber_wasm_init(f);
    return (fiber_t)f;
}

void fiber_switch(fiber_t target)
{
    fiber_impl *to = (fiber_impl *)target;
    fiber_impl *from = s_current;
    if (!to || to == from) return;
    if (!from || to->magic != FIBER_IMPL_MAGIC)
        fiber_fatal("fiber_switch with an unconverted thread or invalid target");
    if (from->is_thread == to->is_thread)
        fiber_fatal("unsupported switch (only thread <-> created fiber)");
    if (from->is_thread) {
        s_current = to;
        s_sw_mark = emscripten_get_now();
        emscripten_fiber_swap(&from->ef, &to->ef);
        s_sw_ms_out += emscripten_get_now() - s_sw_mark;
        s_sw_out++;
        s_sw_game_bytes += (uintptr_t)to->ef.asyncify_data.stack_ptr - (uintptr_t)to->astack;
        s_current = from;
        /* `to` is suspended again: note its Asyncify high-water mark. */
        size_t as = (size_t)((uintptr_t)to->ef.asyncify_data.stack_ptr - (uintptr_t)to->astack);
        if (as > to->as_peak) to->as_peak = as;
    } else {
        s_sw_mark = emscripten_get_now();
        emscripten_fiber_swap(&from->ef, &to->ef);
        s_sw_ms_in += emscripten_get_now() - s_sw_mark;
        s_sw_in++;
        s_sw_main_bytes += (uintptr_t)to->ef.asyncify_data.stack_ptr - (uintptr_t)to->astack;
    }
}

fiber_t fiber_current(void) { return (fiber_t)s_current; }

void fiber_destroy(fiber_t fiber)
{
    fiber_impl *f = as_created(fiber, "fiber_destroy");
    if (!f) return;
    free(f->cstack);
    free(f->astack);
    f->magic = 0;
    free(f);
}

void fiber_revert_thread(void)
{
    if (s_thread && s_current == s_thread) {
        free(s_thread->astack);
        s_thread->magic = 0;
        free(s_thread);
        s_thread = NULL;
        s_current = NULL;
    }
}

int fiber_reset(fiber_t fiber, fiber_entry_fn entry, void *arg)
{
    fiber_impl *f = as_created(fiber, "fiber_reset");
    if (!f || !entry) return -1;
    f->entry = entry;
    f->arg = arg;
    fiber_wasm_init(f);
    return 0;
}

/* Suspended state spans. A never-run fiber has stack_ptr == stack_top and an
 * empty Asyncify buffer (entry != NULL): its blob is header + struct only. */
static int snap_spans(const fiber_impl *f, uintptr_t *span_lo, size_t *as_len)
{
    uintptr_t sp = (uintptr_t)f->ef.stack_ptr;
    uintptr_t ap = (uintptr_t)f->ef.asyncify_data.stack_ptr;
    if (sp < f->stack_lo || sp > f->stack_top) return -1;
    if (ap < (uintptr_t)f->astack || ap > (uintptr_t)f->astack + f->astack_size) return -1;
    *span_lo = sp;
    *as_len = (size_t)(ap - (uintptr_t)f->astack);
    return 0;
}

size_t fiber_snapshot_bound(fiber_t fiber)
{
    fiber_impl *f = as_created(fiber, "fiber_snapshot_bound");
    uintptr_t lo; size_t as;
    if (!f || snap_spans(f, &lo, &as) != 0) return 0;
    return sizeof(FiberSnapHeader) + sizeof(emscripten_fiber_t) +
           (size_t)(f->stack_top - lo) + as;
}

size_t fiber_snapshot_save(fiber_t fiber, void *dst, size_t cap)
{
    fiber_impl *f = as_created(fiber, "fiber_snapshot_save");
    uintptr_t lo; size_t as;
    if (!f || !dst || snap_spans(f, &lo, &as) != 0) return 0;
    size_t span = (size_t)(f->stack_top - lo);
    size_t need = sizeof(FiberSnapHeader) + sizeof(emscripten_fiber_t) + span + as;
    if (cap < need) return 0;
    FiberSnapHeader h;
    memset(&h, 0, sizeof h);
    h.magic = FIBER_SNAP_MAGIC;
    h.version = FIBER_SNAP_VERSION;
    h.stack_lo = f->stack_lo;
    h.stack_top = f->stack_top;
    h.astack_lo = (uintptr_t)f->astack;
    h.span_lo = lo;
    h.span_len = span;
    h.as_len = as;
    h.fib_size = (uint32_t)sizeof(emscripten_fiber_t);
    unsigned char *o = (unsigned char *)dst;
    memcpy(o, &h, sizeof h);                               o += sizeof h;
    memcpy(o, &f->ef, sizeof f->ef);                       o += sizeof f->ef;
    memcpy(o, (const void *)lo, span);                     o += span;
    memcpy(o, f->astack, as);
    return need;
}

int fiber_snapshot_load(fiber_t fiber, const void *src, size_t len)
{
    fiber_impl *f = as_created(fiber, "fiber_snapshot_load");
    if (!f || !src) return -1;
    if (len < sizeof(FiberSnapHeader) + sizeof(emscripten_fiber_t)) return -2;
    FiberSnapHeader h;
    memcpy(&h, src, sizeof h);
    if (h.magic != FIBER_SNAP_MAGIC || h.version != FIBER_SNAP_VERSION ||
        h.fib_size != sizeof(emscripten_fiber_t) ||
        len != sizeof h + sizeof(emscripten_fiber_t) + h.span_len + h.as_len)
        return -2;
    if (h.stack_lo != f->stack_lo || h.stack_top != f->stack_top ||
        h.astack_lo != (uintptr_t)f->astack)
        return -3;
    if (h.span_lo < h.stack_lo || h.span_lo + h.span_len != h.stack_top ||
        h.as_len > f->astack_size)
        return -4;
    const unsigned char *i = (const unsigned char *)src + sizeof h;
    emscripten_fiber_t ef;
    memcpy(&ef, i, sizeof ef);                             i += sizeof ef;
    if ((uintptr_t)ef.stack_ptr != h.span_lo ||
        (uintptr_t)ef.stack_base != h.stack_top ||
        (uintptr_t)ef.asyncify_data.stack_ptr != h.astack_lo + h.as_len)
        return -4;
    memcpy((void *)(uintptr_t)h.span_lo, i, (size_t)h.span_len); i += h.span_len;
    memcpy(f->astack, i, (size_t)h.as_len);
    f->ef = ef;
    return 0;
}

int fiber_stack_range(fiber_t fiber, uintptr_t *lo, uintptr_t *top)
{
    fiber_impl *f = (fiber_impl *)fiber;
    if (!f || f->magic != FIBER_IMPL_MAGIC || f->is_thread) return -1;
    if (lo)  *lo  = f->stack_lo;
    if (top) *top = f->stack_top;
    return 0;
}

/* Spike diagnostics (not in fiber_compat.h). */
size_t fiber_wasm_asyncify_peak(fiber_t fiber)
{
    fiber_impl *f = (fiber_impl *)fiber;
    return (f && f->magic == FIBER_IMPL_MAGIC) ? f->as_peak : 0;
}
