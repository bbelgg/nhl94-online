/* Auth mode: a substituted row keeps the seat's previous d-pad and releases
 * the rest -- for the buttons AND for stick_x / stick_y / rx, which a host may
 * use as the pads of extra people at one computer (auth_hold_stick_x_mask,
 * auth_hold_stick_y_mask, auth_hold_rx_mask). The masks are applied through
 * uint8_t: the sticks are signed and 0x80 (Start on an extra pad) must not
 * sign-extend. A change in ANY of those fields alone is a different row, so it
 * makes the reconcile step replay (rb_rows_equal). */
#include "../src/rollback/rnet_rb_driver.c"

static int failed;
#define CHECK(c, msg) do { if (!(c)) { fprintf(stderr, "FAIL: %s\n", msg); failed++; } } while (0)

static void neutral(void *ctx, int slot, RNetRbFrame *out) { (void)ctx; (void)slot; (void)out; }
/* slot 2 = a seat without extra pads; the others keep stick_x / stick_y / rx */
static void sanitize(void *ctx, int slot, RNetRbFrame *f)
{
    (void)ctx;
    if (slot == 2) f->stick_x = f->stick_y = 0, f->rx = 0;
}

typedef struct { int8_t x, y; uint8_t rx; } Extra;

static void run(uint16_t hold, Extra masks, Extra prev_v, Extra want, uint16_t want_b, int slot,
                const char *what)
{
    RNetRbDriver *d = calloc(1, sizeof(*d));
    RNetRbFrame prev, out;
    if (!d) { failed++; return; }
    d->cfg.auth_hold_mask = hold;
    d->cfg.auth_hold_stick_x_mask = (uint8_t)masks.x;
    d->cfg.auth_hold_stick_y_mask = (uint8_t)masks.y;
    d->cfg.auth_hold_rx_mask = masks.rx;
    d->host.neutral_row = neutral;
    d->host.sanitize_row = sanitize;
    rnet_ih_reset(&d->ih, 3);
    memset(&prev, 0, sizeof prev);
    prev.tick = 9u; prev.is_valid = 1u; prev.buttons = 0x00FFu;
    prev.stick_x = prev_v.x; prev.stick_y = prev_v.y; prev.rx = prev_v.rx;
    rnet_ih_put(&d->ih, slot, &prev);
    au_substitute(d, slot, 10u, &out);
    if (out.stick_x != want.x || out.stick_y != want.y || out.rx != want.rx || out.buttons != want_b ||
        !out.is_valid || out.is_predicted || out.tick != 10u)
        { fprintf(stderr, "FAIL: %s: stick_x=%d stick_y=%d rx=%u (want %d %d %u) buttons=%04x (want %04x)\n",
                  what, (int)out.stick_x, (int)out.stick_y, (unsigned)out.rx, (int)want.x, (int)want.y,
                  (unsigned)want.rx, (unsigned)out.buttons, (unsigned)want_b); failed++; }
    free(d);
}

/* ---- a change in one extra pad alone causes a correction ------------------------- */

static int g_loads, g_snaps;
static int h_snap_load(void *c, uint32_t t) { (void)c; (void)t; g_loads++; return 1; }
static int h_snap_save(void *c, uint32_t t) { (void)c; (void)t; g_snaps++; return 1; }
static void h_snap_drop_after(void *c, uint32_t t) { (void)c; (void)t; }
static void h_publish(void *c, uint32_t t, const RNetRbFrame *r, int n, int replay)
    { (void)c; (void)t; (void)r; (void)n; (void)replay; }
static int h_run_tick(void *c, uint32_t t) { (void)c; (void)t; return 1; }
static void h_resim(void *c) { (void)c; }
static uint32_t h_digest(void *c) { (void)c; return 0; }

static void noop_sample(rnet_u32 t, RNetInputSample *o, void *c) { (void)t; (void)c; memset(o, 0, sizeof *o); o->tick = t; o->valid = 1; o->size = 4; }
static void noop_publish(rnet_u32 t, const RNetInputSample *by, int n, void *c) { (void)t; (void)by; (void)n; (void)c; }

/* The authority sealed seat 0's row at tick 10 as `sealed`; this seat (1) ran it
 * as `used`. Returns how many replays the reconcile step started. */
static int reconcile(RNetRbFrame used, RNetRbFrame sealed)
{
    RNetConfig cfg;
    RNetHostVTable vt;
    RNetSession *s;
    RNetRbDriver *d = calloc(1, sizeof(*d));
    int slots = 2, local = 1, rollbacks;
    RNetRbFrame zero;
    if (!d) { failed++; return -1; }
    rnet_config_init_defaults(&cfg);
    cfg.local_slot = 1;
    cfg.slot_count = 2;
    cfg.session_id = 0x41554254u;
    memset(&vt, 0, sizeof vt);
    vt.sample_local = noop_sample;
    vt.publish = noop_publish;
    s = rnet_session_create(&cfg, &vt);
    if (!s) { failed++; free(d); return -1; }
    d->cfg.session = &s;
    d->cfg.slot_count = &slots;
    d->cfg.local_slot = &local;
    d->host.neutral_row = neutral;
    d->host.sanitize_row = NULL;
    d->host.snap_load = h_snap_load;
    d->host.snap_save = h_snap_save;
    d->host.snap_drop_after = h_snap_drop_after;
    d->host.publish = h_publish;
    d->host.run_tick = h_run_tick;
    d->host.resim_begin = h_resim;
    d->host.resim_end = h_resim;
    d->host.digest_master = h_digest;
    rnet_ih_reset(&d->ih, 2);
    used.tick = sealed.tick = 10u; used.is_valid = sealed.is_valid = 1u;
    memset(&zero, 0, sizeof zero);
    zero.tick = 10u; zero.is_valid = 1u;
    rnet_ih_put(&d->ih, 0, &used);
    rnet_ih_put(&d->ih, 1, &zero);          /* this seat's own row: idle, as it ran */
    rnet_session_auth_put_sub(s, 0, 10u, &sealed);
    rnet_session_auth_set_next(s, 11u);     /* tick 10 is sealed: final */
    d->sim = 11u;
    d->au.conf = 10u;
    d->au.authority = 0;
    g_loads = 0;
    au_reconcile(d);
    rollbacks = (int)d->au.rollbacks;
    rnet_session_destroy(s);
    free(d);
    return rollbacks;
}

int main(void)
{
    const Extra none = { 0, 0, 0 };
    /* Default (masks 0): everything is held, as before. */
    run(0, none, (Extra){ (int8_t)0xA5, (int8_t)0x5A, 0xC3 }, (Extra){ (int8_t)0xA5, (int8_t)0x5A, 0xC3 },
        0x00FFu, 1, "no masks: keep all");
    /* The game's masks: d-pad only. A held B/C/Start on an extra pad is released. */
    run(0x000Fu, (Extra){ 0x0F, 0x0F, 0x0F }, (Extra){ (int8_t)0xFF, (int8_t)0xFF, 0xFF },
        (Extra){ 0x0F, 0x0F, 0x0F }, 0x000Fu, 1, "d-pad kept, buttons released (x, y, rx)");
    /* Start alone (0x80) on an extra pad: released, and no sign extension. */
    run(0x000Fu, (Extra){ 0x0F, 0x0F, 0x0F }, (Extra){ (int8_t)0x80, (int8_t)0x80, 0x80 }, none, 0x000Fu, 1,
        "0x80 released (x, y, rx)");
    /* Each mask on its own: the other fields are untouched. */
    run(0x000Fu, (Extra){ 0, 0x0F, 0 }, (Extra){ (int8_t)0xF3, (int8_t)0xF3, 0xF3 },
        (Extra){ (int8_t)0xF3, 0x03, 0xF3 }, 0x000Fu, 1, "stick_y mask only");
    run(0x000Fu, (Extra){ 0, 0, 0x0F }, (Extra){ (int8_t)0xF3, (int8_t)0xF3, 0xF3 },
        (Extra){ (int8_t)0xF3, (int8_t)0xF3, 0x03 }, 0x000Fu, 1, "rx mask only");
    /* Buttons masked, extras untouched (a host that does not use the masks). */
    run(0x000Fu, none, (Extra){ (int8_t)0x80, (int8_t)0x80, 0x80 }, (Extra){ (int8_t)0x80, (int8_t)0x80, 0x80 },
        0x000Fu, 1, "extra masks off: kept");
    /* A seat without extra pads: sanitize clears them whatever the hold. */
    run(0x000Fu, none, (Extra){ 0x7F, 0x7F, 0x7F }, none, 0x000Fu, 2, "no extra pads: zero");

    {
        RNetRbFrame base, d;
        memset(&base, 0, sizeof base);
        base.buttons = 0x0003u; base.stick_x = 0x11; base.stick_y = 0x22; base.rx = 0x33;
        CHECK(rb_rows_equal(&base, &base), "equal rows are equal");
        d = base; d.buttons ^= 0x10; CHECK(!rb_rows_equal(&base, &d), "buttons alone differ");
        d = base; d.stick_x ^= 0x10; CHECK(!rb_rows_equal(&base, &d), "stick_x alone differs");
        d = base; d.stick_y ^= 0x10; CHECK(!rb_rows_equal(&base, &d), "stick_y alone differs");
        d = base; d.rx ^= 0x80;      CHECK(!rb_rows_equal(&base, &d), "rx alone differs (0x80)");

        /* The reconcile step: a sealed row equal to the one that ran = no correction;
         * each field differing alone = one correction. */
        CHECK(reconcile(base, base) == 0, "reconcile: same row, no correction");
        d = base; d.stick_x ^= 0x40; CHECK(reconcile(base, d) == 1, "reconcile: stick_x alone corrects");
        d = base; d.stick_y ^= 0x40; CHECK(reconcile(base, d) == 1, "reconcile: stick_y alone corrects");
        d = base; d.rx ^= 0x80;      CHECK(reconcile(base, d) == 1, "reconcile: rx alone corrects");
        d = base; d.buttons ^= 0x80; CHECK(reconcile(base, d) == 1, "reconcile: buttons alone correct");
    }
    if (!failed) puts("rb_auth_subst_test: substitution masks buttons, stick_x, stick_y and rx; each alone corrects");
    return failed ? 1 : 0;
}
