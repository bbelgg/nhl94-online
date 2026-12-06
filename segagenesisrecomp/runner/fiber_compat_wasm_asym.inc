/*
 * fiber_compat_wasm_asym.inc -- wasm32 backend of fiber_compat, ASYMMETRIC
 * Asyncify coroutine (default on __EMSCRIPTEN__; W0a spike,
 * docs/WASM_FIBER_SPIKE.md). Needs -sASYNCIFY and
 * --js-library runner/fiber_wasm_asym.js.
 *
 * Emscripten's own fibers (fiber_compat_emscripten.inc, -DFIBER_WASM_EMFIBER)
 * are symmetric: every swap unwinds the CURRENT context all the way out to
 * JS and rewinds the other one from its bottom export. For the scheduler
 * that means unwinding and rewinding main() and the whole frame loop twice
 * per scanline (262 times a tick). Here only the game fiber is ever unwound:
 *
 *   scheduler  --plain import call-->  gfib_resume (JS)
 *                                         -> [start_rewind] -> export gfib_entry
 *                                            -> game chain ... -> gfib_yield (async import)
 *                                                                  start_unwind, return
 *                                         <- gfib_entry returns (unwound)
 *              <--returns normally---   stop_unwind
 *
 * The scheduler's frames stay on the real wasm stack below the JS import
 * frame and are never touched. The suspended game fiber is, as before,
 * entirely in linear memory: its shadow stack [sp, stack_top), its Asyncify
 * buffer [astack, adata.cur), and this struct's adata/sp fields. That is
 * what the snapshot copies.
 */
#include <emscripten.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FIBER_IMPL_MAGIC   0x46494252u   /* 'FIBR' */
#define FIBER_SNAP_MAGIC   0x46534E41u   /* 'FSNA' (wasm asym layout) */
#define FIBER_SNAP_VERSION 1u

#ifndef FIBER_ASYNCIFY_BYTES
#  define FIBER_ASYNCIFY_BYTES ((size_t)4u * 1024u * 1024u)
#endif

/* Binaryen Asyncify data header: { current, end } (wasm32: two i32). */
typedef struct asyncify_hdr { void *cur; void *end; } asyncify_hdr;

typedef struct fiber_impl {
    uint32_t       magic;
    int            is_thread;
    asyncify_hdr   adata;        /* must stay first-class: passed to start_(un|re)wind */
    void          *sp;           /* game shadow stack pointer while suspended */
    int            started;      /* 0 = next resume calls entry from the top */
    fiber_entry_fn entry;
    void          *arg;
    unsigned char *cstack;
    size_t         cstack_size;
    unsigned char *astack;
    size_t         astack_size;
    uintptr_t      stack_lo;
    uintptr_t      stack_top;
    size_t         as_peak;
} fiber_impl;

typedef struct FiberSnapHeader {
    uint32_t magic;
    uint32_t version;
    uint64_t stack_lo;
    uint64_t stack_top;
    uint64_t astack_lo;
    uint64_t span_lo;      /* shadow stack [span_lo, stack_top) */
    uint64_t span_len;
    uint64_t as_len;       /* Asyncify bytes [astack_lo, +as_len) */
    uint32_t started;
    uint32_t reserved;
} FiberSnapHeader;

/* runner/fiber_wasm_asym.js */
extern void gfib_resume(asyncify_hdr *adata, void **sp_slot, int first,
                        uintptr_t lo, uintptr_t top, void *fib);
extern void gfib_yield(asyncify_hdr *adata, void **sp_slot);

static fiber_impl *s_thread  = NULL;
static fiber_impl *s_current = NULL;
static uint64_t    s_sw_count;
static size_t      s_peak_shadow, s_peak_async;   /* at suspension, diagnostics */

static FIBER_NORETURN void fiber_fatal(const char *what)
{
    fprintf(stderr, "[fiber] FATAL: %s\n", what);
    fflush(stderr);
    abort();
}

/* Bottom of every game fiber chain; the rewind re-enters here. */
EMSCRIPTEN_KEEPALIVE void gfib_entry(void *p)
{
    fiber_impl *f = (fiber_impl *)p;
    f->entry(f->arg);
    fiber_fatal("fiber entry returned (it is contracted to loop forever)");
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

static void fiber_wasm_init(fiber_impl *f)
{
    f->adata.cur = f->astack;
    f->adata.end = f->astack + f->astack_size;
    f->sp = (void *)f->stack_top;
    f->started = 0;
}

fiber_t fiber_convert_thread(void)
{
    if (s_thread) return (fiber_t)s_thread;
    fiber_impl *f = (fiber_impl *)calloc(1, sizeof *f);
    if (!f) return NULL;
    f->magic = FIBER_IMPL_MAGIC;
    f->is_thread = 1;
    s_thread = f;
    s_current = f;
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
        int first = !to->started;
        to->started = 1;
        s_current = to;
        s_sw_count++;
        gfib_resume(&to->adata, &to->sp, first, to->stack_lo, to->stack_top, to);
        s_current = from;
        size_t as = (size_t)((uintptr_t)to->adata.cur - (uintptr_t)to->astack);
        size_t sh = (size_t)(to->stack_top - (uintptr_t)to->sp);
        if (as > to->as_peak) to->as_peak = as;
        if (as > s_peak_async) s_peak_async = as;
        if (sh > s_peak_shadow) s_peak_shadow = sh;
    } else {
        /* Skipped on rewind (no call in it): the unwind always starts at the
         * bottom of an empty buffer. */
        from->adata.cur = from->astack;
        from->adata.end = from->astack + from->astack_size;
        gfib_yield(&from->adata, &from->sp);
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

static int snap_spans(const fiber_impl *f, uintptr_t *span_lo, size_t *as_len)
{
    uintptr_t sp = (uintptr_t)f->sp;
    uintptr_t ap = (uintptr_t)f->adata.cur;
    if (sp < f->stack_lo || sp > f->stack_top) return -1;
    if (ap < (uintptr_t)f->astack || ap > (uintptr_t)f->astack + f->astack_size) return -1;
    *span_lo = sp;
    *as_len = f->started ? (size_t)(ap - (uintptr_t)f->astack) : 0;
    return 0;
}

size_t fiber_snapshot_bound(fiber_t fiber)
{
    fiber_impl *f = as_created(fiber, "fiber_snapshot_bound");
    uintptr_t lo; size_t as;
    if (!f || snap_spans(f, &lo, &as) != 0) return 0;
    return sizeof(FiberSnapHeader) + (size_t)(f->stack_top - lo) + as;
}

size_t fiber_snapshot_save(fiber_t fiber, void *dst, size_t cap)
{
    fiber_impl *f = as_created(fiber, "fiber_snapshot_save");
    uintptr_t lo; size_t as;
    if (!f || !dst || snap_spans(f, &lo, &as) != 0) return 0;
    size_t span = (size_t)(f->stack_top - lo);
    size_t need = sizeof(FiberSnapHeader) + span + as;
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
    h.started = (uint32_t)f->started;
    unsigned char *o = (unsigned char *)dst;
    memcpy(o, &h, sizeof h);              o += sizeof h;
    memcpy(o, (const void *)lo, span);    o += span;
    memcpy(o, f->astack, as);
    return need;
}

int fiber_snapshot_load(fiber_t fiber, const void *src, size_t len)
{
    fiber_impl *f = as_created(fiber, "fiber_snapshot_load");
    if (!f || !src) return -1;
    if (len < sizeof(FiberSnapHeader)) return -2;
    FiberSnapHeader h;
    memcpy(&h, src, sizeof h);
    if (h.magic != FIBER_SNAP_MAGIC || h.version != FIBER_SNAP_VERSION ||
        len != sizeof h + h.span_len + h.as_len)
        return -2;
    if (h.stack_lo != f->stack_lo || h.stack_top != f->stack_top ||
        h.astack_lo != (uintptr_t)f->astack)
        return -3;
    if (h.span_lo < h.stack_lo || h.span_lo + h.span_len != h.stack_top ||
        h.as_len > f->astack_size)
        return -4;
    const unsigned char *i = (const unsigned char *)src + sizeof h;
    memcpy((void *)(uintptr_t)h.span_lo, i, (size_t)h.span_len);  i += h.span_len;
    memcpy(f->astack, i, (size_t)h.as_len);
    f->sp = (void *)(uintptr_t)h.span_lo;
    f->adata.cur = f->astack + h.as_len;
    f->adata.end = f->astack + f->astack_size;
    f->started = (int)h.started;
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

void fiber_wasm_report(void);
void fiber_wasm_report(void)
{
    fprintf(stderr, "[fiber-wasm] backend=asym switches(resume)=%llu peak at suspension:"
            " shadow stack %zu B, asyncify %zu B\n",
            (unsigned long long)s_sw_count, s_peak_shadow, s_peak_async);
}

size_t fiber_wasm_asyncify_peak(fiber_t fiber)
{
    fiber_impl *f = (fiber_impl *)fiber;
    return (f && f->magic == FIBER_IMPL_MAGIC) ? f->as_peak : 0;
}
