/*
 * rnet_rb_auth.inc -- host-authoritative input timing for the rollback driver
 * (wire v7, RNetRbDriverConfig.auth_mode; design: NHL94Recomp
 * docs/HOST_AUTHORITY_PLAN.md). Included by rnet_rb_driver.c, so it sees the
 * driver's internals; everything here runs only when d->au.on.
 *
 * The sim authority (seat 0) SEALS tick T when its own sim reaches T + H: a
 * seat whose row for T has reached it is final as sent, a seat whose row has
 * not is SUBSTITUTED (hold the directions of its last row, buttons released)
 * and the substitution is announced in AUTH_SEAL. Every peer -- authority
 * included -- then simply rolls back to whatever is now known:
 *
 *   row(slot, T) = substitution, if the seal says so          (final)
 *                = the row the seat sent, if we hold it        (final once T is sealed)
 *                = hold-last prediction                        (not final)
 *
 * Each poll compares what was simulated against the best-known rows; the first
 * tick that differs is loaded and replayed to the tip. No episode, no message,
 * no agreement: a late or lost packet costs whoever needed it a deeper replay
 * (or its sender one substituted tick), never a room-wide stall. A peer more
 * than P ticks past its sealed-and-held frontier waits, alone.
 *
 * Time sync: the authority measures, per seat, how many ticks before the seal
 * deadline the seat's rows arrive (its slack, min over a window; wire v8) and
 * reports it in every SEAL. A seat moves the offset it keeps ahead of the
 * authority until its slack is `margin`, and holds that offset with a tick-rate
 * nudge of at most 0.4 % (rnet_rb_driver_rate_ppm), which the host's audio
 * follows; only a gap of more than a few ticks is closed with extra ticks whose
 * sound the host discards (rnet_rb_driver_pace_take). The authority is the
 * clock and never waits. Each seat picks its own input delay; the authority
 * adapts H. See HOST_AUTHORITY_PLAN.md section 3a.
 */

#define AU_RING RB_AU_RING
#define AU_WINDOW 30u     /* authority: ticks per lead window */
#define AU_COOLDOWN 45u   /* client: ticks between pace adjustments */
#define AU_CATCHUP_LAG 32u   /* authority: a seat whose SEAL watermark trails by more is "behind" */
#define AU_CATCHUP_SEALS 2u  /* authority: catch-up SEALs per tick, at most */
#define AU_CATCHUP_AHEAD 96u /* authority: catch-up SEAL ticks in flight past a seat's ack */
#define AU_CATCHUP_REWIND_MS 250u /* ...resent from the ack when it has not moved for this long */
/* authority: the per-tick SEAL repeats at most this many ticks below seal_next.
 * A seat's ack trails what it already holds by its RTT (10-30 ticks over a
 * relay), so starting every SEAL at the slowest ack resent the same window of
 * substitutions every tick -- a full 1.2 KB SEAL at 60/s whenever anyone was
 * substituted. SEALs may arrive late or out of order (the receiver tolerates
 * it: rnet_session.c auth_on_seal); this overlap rides out a lost one or two,
 * and a seat that misses more falls past AU_CATCHUP_LAG and is caught up on
 * its own (above). */
#define AU_SEAL_REDUNDANCY 12u
/* The audio-safe clock (HOST_AUTHORITY_PLAN.md section 3a). One tick is one
 * frame of picture AND of sound, and the host's audio bridge follows a tick
 * rate change of at most +-0.5 %. So the authority never waits and never
 * slows (the room slowdown of the first version is gone: it slowed everybody
 * for the slowest guests and garbled every seat's sound), and a client keeps
 * its offset by a rate nudge of at most AU_RATE_MAX_PPM. Only a gap the rate
 * cannot close is handled otherwise: more than AU_JUMP_TICKS behind -> a burst
 * of extra ticks whose sound the host discards; more than AU_HOLD_TICKS ahead
 * (the authority itself stopped) -> wait. */
#define AU_PIN_EVERY 60u      /* digests are reported for ticks 60k; their state is the snapshot of 60k+1 */
#define AU_REPAIR_MAX 5u      /* authority: repairs per seat per match before it gives up (log only) */
#define AU_REPAIR_QUIET 60u   /* ...and ticks after an acknowledged repair whose reports still predate it */
#define AU_RATE_MAX_PPM 4000         /* 0.4 %: 0.1 % left for the sound card's clock */
#define AU_RATE_PPM_PER_TICK 1500    /* proportional gain on the filtered error */
#define AU_ERR_FILTER 32             /* EMA divisor: about half a second at 60 Hz */
#define AU_JUMP_TICKS 3
#define AU_HOLD_TICKS 6
/* authority: adaptive seal horizon H in [AU_H_MIN, AU_H_MAX]. Raised by one
 * when seats that keep up still lost more than AU_H_RAISE_PERMILLE of their
 * rows to substitution over AU_H_WINDOW ticks; lowered by one after
 * AU_H_QUIET ticks without a single such substitution. AUTH_H sets the start,
 * AUTH_H_ADAPT=0 pins it. */
#define AU_H_MIN 2u
#define AU_H_MAX 6u
#define AU_H_WINDOW 600u
#define AU_H_QUIET 1800u
#define AU_H_RAISE_PERMILLE 5u
#define AU_H_WARMUP 600u
/* Per-seat input delay: picked once from the link, this many ticks in (the
 * menus), retried every AU_DELAY_RETRY ticks while the link has no samples. */
#define AU_DELAY_PICK_TICK 180u
#define AU_DELAY_RETRY 60u
/* Client: the authority is this far past our sim -- further than any peer keeps
 * rows or SEALs for (RNET_HISTORY_LENGTH, RNET_AUTH_RING = 512), less a margin --
 * so the rows we need are gone and we can never catch up. Leave, saying why. */
#define AU_HOPELESS_GAP 480u
#define AU_HOPELESS_TEXT "Your device could not keep up with this match (the game paused or ran " \
                         "too slowly for several seconds), so it fell too far behind to catch up."

static uint32_t au_now_wire(const RNetRbDriver *d) { return rnet_sched_wire_for_sim(d->sim); }

static int au_expected(const RNetRbDriver *d, int slot)
{
    return (rb_expect_mask((RNetRbDriver *)d) >> slot) & 1u;
}

/* Substitute for a seat whose row did not reach the authority in time. */
static void au_substitute(RNetRbDriver *d, int slot, uint32_t tick, RNetRbFrame *out)
{
    RNetRbFrame prev;
    uint16_t keep = d->cfg.auth_hold_mask ? d->cfg.auth_hold_mask : 0xffffu;
    if (tick > 0u && rnet_ih_get(&d->ih, slot, tick - 1u, &prev) && prev.is_valid) {
        *out = prev;
        out->buttons = (uint16_t)(prev.buttons & keep);
        if (d->cfg.auth_hold_stick_x_mask)
            out->stick_x = (int8_t)((uint8_t)prev.stick_x & d->cfg.auth_hold_stick_x_mask);
        if (d->cfg.auth_hold_stick_y_mask)
            out->stick_y = (int8_t)((uint8_t)prev.stick_y & d->cfg.auth_hold_stick_y_mask);
        if (d->cfg.auth_hold_rx_mask)
            out->rx = (uint8_t)(prev.rx & d->cfg.auth_hold_rx_mask);
    } else {
        rb_row_neutral(d, slot, tick, out);
    }
    out->tick = tick;
    out->is_valid = 1u;
    out->is_predicted = 0u;
    rb_row_sanitize(d, slot, out);
}

/*
 * The best-known row for (slot, tick). Returns 1 with *row set; *final is 1
 * when nothing can change it any more. Returns 0 when there is nothing to go
 * on (the caller predicts).
 */
static int au_known_row(RNetRbDriver *d, int slot, uint32_t tick, RNetRbFrame *row, int *final)
{
    RNetSession *s = rb_session(d);
    RNetInputSample sample;
    uint32_t wire = rnet_sched_wire_for_sim(tick);
    int sealed = (rnet_s32)(tick - rnet_session_auth_next(s)) < 0;

    *final = 0;
    if (rnet_session_auth_sub(s, slot, tick, row)) {
        rb_row_sanitize(d, slot, row);
        *final = 1;
        return 1;
    }
    memset(&sample, 0, sizeof(sample));
    if (slot == rb_local_slot(d)) {
        if (rb_local_absent_at(d, tick)) {
            sample.tick = wire;
            sample.valid = 1;
            sample.absent = 1;
            rb_row_from_sample(d, slot, tick, &sample, row);
            rb_row_sanitize(d, slot, row);
            *final = 1;   /* the occupancy table decides, not a seal */
            return 1;
        }
        if (rnet_session_peek_input(s, slot, wire, &sample) && sample.valid) {
            rb_row_from_sample(d, slot, tick, &sample, row);
        } else {
            rb_row_neutral(d, slot, tick, row);
        }
        rb_row_sanitize(d, slot, row);
        /* Our own row can still be substituted (we were late) until sealed. */
        *final = sealed || d->au.authority;
        return 1;
    }
    if (rnet_session_peek_remote_input(s, slot, wire, &sample) && sample.valid) {
        rb_row_from_sample(d, slot, tick, &sample, row);
        rb_row_sanitize(d, slot, row);
        *final = sealed;
        return 1;
    }
    return 0;
}

/* The row to simulate at (slot, tick) right now: known, else predicted from
 * the history (hold-last; the row before must already be in the history). */
static void au_row_for(RNetRbDriver *d, int slot, uint32_t tick, RNetRbFrame *row, int *final)
{
    if (au_known_row(d, slot, tick, row, final))
        return;
    *final = 0;
    if (!rnet_ih_invent_hold_last(&d->ih, slot, tick, row))
        rb_row_neutral(d, slot, tick, row);
    row->tick = tick;
    rb_row_sanitize(d, slot, row);
    row->is_predicted = 1u;
    d->au.predicted++;
}

/* ── authority: seal, leads, digests ─────────────────────────────────── */

/* Test only: RNET_SIM_TICK_COST_US=<us> burns that much CPU per admitted tick
 * (beside the RNET_SIM_* link simulator): a machine too slow for 60 Hz, which
 * SIGSTOP duty cycles cannot fake -- a stopped process catches up after. */
static void au_sim_tick_cost(RNetRbDriver *d)
{
    static int read = 0;
    static uint32_t us = 0u;
    uint32_t t0;
    if (!read) {
        const char *e = getenv("RNET_SIM_TICK_COST_US");
        read = 1;
        us = e ? (uint32_t)strtoul(e, NULL, 10) : 0u;
        if (us > 100000u) us = 100000u;
        if (us)
            rb_log(d, "*** TICK COST SIMULATOR ENGAGED *** +%u us of CPU per tick\n", (unsigned)us);
    }
    if (!us)
        return;
    t0 = rb_now(d);
    while (rb_now(d) - t0 < (us + 999u) / 1000u) {
    }
}

/* authority: a seat "keeps up" while its SEAL watermark is near ours (it is
 * not being caught up after a stall); only those seats steer H. */
static int au_keeping_up(RNetRbDriver *d, RNetSession *s, int k)
{
    uint32_t next = 0u, dt = 0u, dg = 0u;
    if (!rnet_session_auth_peer(s, k, &next, &dt, &dg))
        return 0;
    return (rnet_s32)(d->au.seal_next - next) <= (rnet_s32)AU_CATCHUP_LAG;
}

static void au_adapt_h(RNetRbDriver *d, uint32_t now)
{
    uint32_t h = d->au.H;
    int k, seats = 0, over = 0;
    if (!d->au.h_adapt || now < d->au.h_win_end)
        return;
    /* A raise needs a MAJORITY of the seats that keep up: one bad link must not
     * raise H for the room (a higher H lets every client run less far ahead,
     * which makes everyone's rollbacks for that client deeper). */
    for (k = 0; k < (int)RNET_AUTH_SEATS; ++k) {
        if (!d->au.h_rows_seat[k])
            continue;
        seats++;
        if ((uint64_t)d->au.h_subs_seat[k] * 1000u > (uint64_t)d->au.h_rows_seat[k] * AU_H_RAISE_PERMILLE)
            over++;
    }
    memset(d->au.h_rows_seat, 0, sizeof d->au.h_rows_seat);
    memset(d->au.h_subs_seat, 0, sizeof d->au.h_subs_seat);
    if (now < AU_H_WARMUP) {
        /* Clients are still finding their offset: their lateness is not the link's. */
        d->au.h_rows = d->au.h_subs = 0u;
        d->au.h_win_end = now + AU_WINDOW;
        d->au.h_quiet_from = now;
        return;
    }
    if (seats && over * 2 > seats) {
        if (h < AU_H_MAX)
            h++;
        d->au.h_quiet_from = now;
    } else if (d->au.h_subs) {
        d->au.h_quiet_from = now;
    } else if (now - d->au.h_quiet_from >= AU_H_QUIET && h > AU_H_MIN) {
        h--;
        d->au.h_quiet_from = now;
    }
    if (h != d->au.H) {
        rb_log(d, "AUTH seal horizon H %u -> %u at sim=%u (keeping-up seats: %u of %u rows substituted)\n",
               (unsigned)d->au.H, (unsigned)h, (unsigned)now, (unsigned)d->au.h_subs, (unsigned)d->au.h_rows);
        d->au.H = h;
        d->au.h_changes++;
        if (h > d->au.h_max_seen)
            d->au.h_max_seen = h;
    }
    d->au.h_rows = d->au.h_subs = 0u;
    d->au.h_win_end = now + AU_H_WINDOW;
}

/* Per-seat input delay (wire v8): our own D from our own link, once. A client
 * measures its path to the authority (seat 0); the authority, the median of its
 * guests. RTT <= 29 ms -> 0, <= 44 ms -> 1, <= 124 ms -> 2, else 3. A raise
 * back-fills the rows in between (prepare_local_tip); a lower skips one sample.
 * The RTT measured here includes about a tick of message handling (16-18 ms on
 * a loopback link), so 29 ms is a network round trip of about 10 ms. (Until a
 * row left as soon as it was sampled it also included the frame the row waited
 * for the next pump: 33-36 ms on loopback, and the cutoffs were 45/60/140.)
 * D = 0 (a seat near its authority) saves the seat a tick of input latency and
 * costs the other seats more corrections of it: 4 busy seats on a LAN, D 1 -> 0,
 * re-simulated ticks 2.5 -> 10.5 per second and corrections 150 -> 270 a
 * minute per seat (docs/SMOOTH_PLAY_PLAN.md lever G). */
static void au_pick_delay(RNetRbDriver *d)
{
    RNetSession *s = rb_session(d);
    rnet_u32 rtt = 0u, jit = 0u, n = 0u;
    rnet_u32 v[RNET_AUTH_SEATS];
    int have = 0, k, slots = rb_slot_count(d);
    uint8_t want;

    if (!d->cfg.auth_delay_auto || d->au.delay_picked || d->sim < d->au.delay_pick_at || !s)
        return;
    if (!d->au.authority) {
        have = rnet_session_link_rtt_slot(s, 0, &rtt, &jit, &n) && n >= 20u;
    } else {
        int m = 0, i, j;
        for (k = 0; k < slots && k < (int)RNET_AUTH_SEATS; ++k) {
            rnet_u32 r = 0u, jj = 0u, nn = 0u;
            if (k == rb_local_slot(d) || !au_expected(d, k))
                continue;
            if (rnet_session_link_rtt_slot(s, k, &r, &jj, &nn) && nn >= 20u)
                v[m++] = r;
        }
        for (i = 1; i < m; ++i)
            for (j = i; j > 0 && v[j - 1] > v[j]; --j) {
                rnet_u32 t = v[j]; v[j] = v[j - 1]; v[j - 1] = t;
            }
        if (m) {
            rtt = v[(m - 1) / 2];
            have = 1;
        }
    }
    if (!have) {
        d->au.delay_pick_at = d->sim + AU_DELAY_RETRY;
        return;
    }
    want = rtt <= 29u ? 0u : rtt <= 44u ? 1u : rtt <= 124u ? 2u : 3u;
    d->au.delay_picked = 1;
    rb_log(d, "AUTH input delay: own D=%u (link rtt=%u ms%s)\n", (unsigned)want, (unsigned)rtt,
           d->au.authority ? ", median guest" : " to the authority");
    rnet_session_set_local_delay(s, want);
}

/* ── desync repair (HOST_AUTHORITY_PLAN.md section 5) ─────────────────
 * A client reports the digest of tick 60k once it is confirmed; when it
 * differs, the client's machine has drifted and every later tick will too.
 * The authority sends that client its state at 60k+1 (the snapshot taken
 * before that tick ran) over a targeted transfer that stalls nobody; the
 * client puts it in place and replays its own confirmed rows from there to
 * its tip. Both pin that snapshot when it becomes confirmed, because the
 * snapshot ring is far shorter than a report's round trip plus the transfer.
 * The host keeps what may not cross processes (the game fiber) as its own and
 * refuses when the two fibers do not stand at the same place. */

static uint32_t au_pin_tick(uint32_t conf)
{
    if (conf < 1u)
        return 0u;
    return ((conf - 1u) / AU_PIN_EVERY) * AU_PIN_EVERY + 1u;
}

/* After reconcile: the newest pin point every seat has confirmed. Its ring
 * snapshot is final (no later replay starts before conf). */
static void au_repair_pin(RNetRbDriver *d)
{
    uint32_t t = au_pin_tick(d->au.conf);
    if (!d->host.snap_pin || t == 0u || t == d->au.pin_last || t >= d->sim)
        return;
    d->au.pin_last = t;
    if (!d->host.snap_pin(d->host.ctx, t) && d->au.pin_fail++ == 0u)
        rb_log(d, "AUTH repair: could not pin tick %u (no snapshot of it); a desync there cannot be repaired\n",
               (unsigned)t);
}

static void au_repair_send(RNetRbDriver *d, RNetSession *s, int k, uint32_t t)
{
    const void *data = NULL;
    size_t len = 0;
    uint32_t exec = 0u;
    if (!d->host.snap_export || k < 0 || k >= (int)RNET_AUTH_SEATS)
        return;
    if (d->au.rep_n[k] >= AU_REPAIR_MAX) {
        if (d->au.rep_n[k]++ == AU_REPAIR_MAX)
            rb_log(d, "AUTH repair: seat %d desynced again after %u repairs -- not repairing it any more\n",
                   k, (unsigned)AU_REPAIR_MAX);
        return;
    }
    if (!d->host.snap_export(d->host.ctx, t, &data, &len, &exec)) {
        rb_log(d, "AUTH repair: seat %d needs tick %u, which is no longer pinned here\n", k, (unsigned)t);
        return;
    }
    if (!rnet_session_auth_repair_send(s, k, t, exec, data, (rnet_u32)len)) {
        rb_log(d, "AUTH repair: transfer to seat %d refused by the session\n", k);
        return;
    }
    d->au.rep_state[k] = 1u;
    d->au.rep_tick[k] = t;
    d->au.rep_n[k]++;
    d->au.resyncs++;
    rb_log(d, "AUTH repair: sending seat %d our state at tick %u (%u bytes, repair %u)\n",
           k, (unsigned)t, (unsigned)len, (unsigned)d->au.rep_n[k]);
}

/* Authority: retire acknowledged transfers; a seat that left drops its own. */
static void au_repair_poll(RNetRbDriver *d, RNetSession *s, int slots)
{
    int k;
    for (k = 0; k < slots && k < (int)RNET_AUTH_SEATS; ++k) {
        if (!d->au.rep_state[k])
            continue;
        if (!au_expected(d, k)) {
            rnet_session_auth_repair_cancel(s, k);
            d->au.rep_state[k] = 0u;
            continue;
        }
        if (rnet_session_auth_repair_status(s, k) != 1) {
            /* Delivered: the seat puts it in place on its next admit, at most
             * a few ticks ahead of us. Reports it sent before that are stale. */
            d->au.rep_state[k] = 0u;
            d->au.rep_quiet[k] = d->sim + AU_REPAIR_QUIET;
            rb_log(d, "AUTH repair: seat %d received tick %u (authority sim %u)\n",
                   k, (unsigned)d->au.rep_tick[k], (unsigned)d->sim);
        }
    }
}

static int au_replay_from(RNetRbDriver *d, uint32_t from, int loaded);

/* Client: a repair addressed to us. */
static void au_repair_take(RNetRbDriver *d)
{
    RNetSession *s = rb_session(d);
    rnet_u32 t = 0u, exec = 0u, len = 0u;
    const void *data = NULL;
    int r;
    if (!s || !rnet_session_auth_repair_take(s, &t, &exec, &data, &len))
        return;
    if (!d->host.snap_adopt || t > d->sim || d->sim - t > AU_RING - 8u) {
        d->au.rep_refused++;
        rb_log(d, "AUTH repair: tick %u cannot be used at sim %u (rows kept: %u)\n",
               (unsigned)t, (unsigned)d->sim, (unsigned)(AU_RING - 8u));
        rnet_session_auth_repair_release(s);
        return;
    }
    r = d->host.snap_adopt(d->host.ctx, t, exec, data, (size_t)len);
    rnet_session_auth_repair_release(s);
    if (r == 0) {
        d->au.rep_refused++;
        return;                     /* the live machine is untouched */
    }
    /* r == 1: the authority's state at t; r < 0: our own state at t (theirs
     * did not load). Either way the machine stands at t: run back to the tip. */
    if (au_replay_from(d, t, 1) && r > 0) {
        d->au.resyncs++;
        rb_log(d, "AUTH repair: adopted the authority's state at tick %u, replayed %u ticks to %u\n",
               (unsigned)t, (unsigned)(d->sim - t), (unsigned)d->sim);
    }
}

static void au_authority_pump(RNetRbDriver *d)
{
    RNetSession *s = rb_session(d);
    int slots = rb_slot_count(d);
    int k;
    uint32_t now = d->sim;

    /* Arrival lead per seat: how far past our sim its rows already are. */
    for (k = 0; k < slots && k < (int)RNET_AUTH_SEATS; ++k) {
        uint32_t tip = 0u;
        int32_t lead;
        if (k == rb_local_slot(d) || !au_expected(d, k))
            continue;
        if (!rnet_session_remote_tip(s, k, &tip))
            lead = -127;   /* nothing from this seat yet: unknown */
        else
            lead = (int32_t)(tip - au_now_wire(d));
        if (!d->au.lead_have[k] || lead < d->au.lead_min[k])
            d->au.lead_min[k] = lead;
        d->au.lead_have[k] = 1;
    }
    if (now >= d->au.lead_win_end) {
        /* Wire v8: report SLACK, the ticks a seat's rows arrive before the seal
         * deadline (lead + H), so a client steers without knowing H. -127 stays
         * "nothing from this seat yet". */
        for (k = 0; k < (int)RNET_AUTH_SEATS; ++k) {
            int32_t v = d->au.lead_have[k] ? d->au.lead_min[k] : 0;
            if (v > -127)
                v += (int32_t)d->au.H;
            if (v < -127) v = -127;
            if (v > 127) v = 127;
            d->au.lead_out[k] = (rnet_s8)v;
            d->au.lead_have[k] = 0;
        }
        d->au.lead_win_end = now + AU_WINDOW;
        au_adapt_h(d, now);
        if (now >= d->au.dbg_next) {
            char b[200]; size_t n = 0;
            d->au.dbg_next = now + 300u;
            for (k = 1; k < slots && k < (int)RNET_AUTH_SEATS && n < sizeof b; ++k)
                n += (size_t)snprintf(b + n, sizeof b - n, " %d", (int)d->au.lead_out[k]);
            rb_log(d, "AUTH slack sim=%u seal_next=%u H=%u:%s\n", (unsigned)now, (unsigned)d->au.seal_next,
                   (unsigned)d->au.H, b);
        }
    }

    /* Seal every tick whose deadline has passed. */
    while (d->au.seal_next + d->au.H <= now) {
        uint32_t t = d->au.seal_next;
        for (k = 0; k < slots; ++k) {
            RNetInputSample sample;
            RNetRbFrame sub;
            int keeping;
            if (k == rb_local_slot(d))
                continue;
            keeping = d->au.h_adapt && k < (int)RNET_AUTH_SEATS && au_expected(d, k) &&
                      au_keeping_up(d, s, k);
            if (keeping) {
                d->au.h_rows++;
                d->au.h_rows_seat[k]++;
            }
            memset(&sample, 0, sizeof(sample));
            if (rnet_session_peek_remote_input(s, k, rnet_sched_wire_for_sim(t), &sample) && sample.valid)
                continue;
            au_substitute(d, k, t, &sub);
            rnet_session_auth_put_sub(s, k, t, &sub);
            d->au.subs++;
            if (keeping) {
                d->au.h_subs++;
                d->au.h_subs_seat[k]++;
            }
            if (k < (int)RNET_AUTH_SEATS)
                d->au.subs_seat[k]++;
        }
        d->au.seal_next = t + 1u;
        rnet_session_auth_set_next(s, d->au.seal_next);
    }

    /* One SEAL per tick, from the oldest watermark any seat that is keeping up
     * holds -- plus, for a seat that fell behind (it stalled: hidden tab, GC
     * pause, starved CPU), a catch-up SEAL from ITS watermark. One SEAL from
     * the laggard's watermark for everybody used to be the only one: a SEAL
     * carries at most RNET_AUTH_SUB_MAX substitutions, and a stalled seat is
     * substituted every tick, so that SEAL ended long before the seats that
     * kept up -- they got nothing new and stalled too (one 1.6 s pause froze
     * every guest for good). */
    au_repair_poll(d, s, slots);
    if (d->au.seal_sent_for != now + 1u && d->au.seal_next > 0u) {
        uint32_t from = d->au.seal_next;
        uint32_t lag_next[RNET_AUTH_SEATS];
        int lag_seat[RNET_AUTH_SEATS];
        int lags = 0, sent = 0, i;
        for (k = 0; k < slots && k < (int)RNET_AUTH_SEATS; ++k) {
            uint32_t next = 0u, dt = 0u, dg = 0u;
            int have;
            if (k == rb_local_slot(d) || !au_expected(d, k))
                continue;
            have = rnet_session_auth_peer(s, k, &next, &dt, &dg);
            if (!have)
                next = 0u;
            if (have && (rnet_s32)(d->au.seal_next - next) > (rnet_s32)AU_CATCHUP_LAG) {
                lag_seat[lags] = k;
                lag_next[lags++] = next;
            } else if ((rnet_s32)(next - from) < 0) {
                from = next;
            }
            /* Desync detector: a seat's digest of a tick we hold confirmed. */
            if (have == 2 && dt != d->au.dig_checked[k] && dt < d->au.conf &&
                d->au.dig_tick[dt % AU_RING] == dt) {
                d->au.dig_checked[k] = dt;
                if (d->au.dig[dt % AU_RING] != dg &&
                    !(d->au.rep_state[k] || (rnet_s32)(dt - d->au.rep_quiet[k]) < 0)) {
                    d->desync_count++;
                    rb_log(d, "AUTH DESYNC seat %d tick=%u ours=%08x theirs=%08x\n", k,
                           (unsigned)dt, (unsigned)d->au.dig[dt % AU_RING], (unsigned)dg);
                    au_repair_send(d, s, k, dt + 1u);
                }
            }
        }
        if ((rnet_s32)(d->au.seal_next - from) > (rnet_s32)AU_SEAL_REDUNDANCY)
            from = d->au.seal_next - AU_SEAL_REDUNDANCY;
        rnet_session_auth_send_seal(s, now, from, d->au.lead_out, NULL);
        /* Catch-up SEALs, rotating so every laggard is served; at most
         * AU_CATCHUP_SEALS per tick. Each range is sent ONCE: the seat's cursor
         * moves past what a SEAL covered, at most AU_CATCHUP_AHEAD ticks past
         * its ack, and rewinds to the ack only when that stalls for
         * AU_CATCHUP_REWIND_MS (a lost SEAL shows as a stalled ack; arrival
         * order does not matter). Resending from the ack every tick flooded
         * the uplink: 1.2 KB x 120/s on top of the rows, the browser's send
         * buffer filled and the relay link shed every datagram -- the stall of
         * one guest froze the whole room. Nothing extra while congested. */
        {
            uint32_t ms = rb_now(d);
            int congested = rnet_session_link_congested(s);
            for (i = 0; i < lags && sent < (int)AU_CATCHUP_SEALS; ++i) {
                int j = (i + (int)d->au.catchup_rr) % lags;
                int k2 = lag_seat[j];
                uint32_t ack = lag_next[j], thr = 0u;
                if (d->au.cu_ms[k2] == 0u || ack != d->au.cu_ack[k2]) {
                    d->au.cu_ack[k2] = ack;
                    d->au.cu_ms[k2] = ms ? ms : 1u;
                } else if (ms - d->au.cu_ms[k2] >= AU_CATCHUP_REWIND_MS) {
                    d->au.cu_next[k2] = ack;
                    d->au.cu_ms[k2] = ms ? ms : 1u;
                }
                if ((rnet_s32)(d->au.cu_next[k2] - ack) < 0 ||
                    (rnet_s32)(d->au.cu_next[k2] - d->au.seal_next) > 0)
                    d->au.cu_next[k2] = ack;
                if ((rnet_s32)(d->au.cu_next[k2] - ack) >= (rnet_s32)AU_CATCHUP_AHEAD ||
                    d->au.cu_next[k2] == d->au.seal_next)
                    continue;                       /* enough in flight */
                if (congested) {
                    d->au.catchup_held++;
                    continue;
                }
                if (rnet_session_auth_send_seal(s, now, d->au.cu_next[k2], d->au.lead_out, &thr)) {
                    d->au.cu_next[k2] = thr + 1u;
                    d->au.catchup_seals++;
                    sent++;
                }
            }
        }
        d->au.catchup_rr++;
        d->au.seal_sent_for = now + 1u;
    }
}

/* ── client: time sync, ack ──────────────────────────────────────────── */

static void au_client_pump(RNetRbDriver *d)
{
    RNetSession *s = rb_session(d);
    rnet_s8 lead[RNET_AUTH_SEATS];
    uint32_t asim = 0u;
    int local = rb_local_slot(d);

    if (d->au.ack_sent_for != d->sim + 1u) {
        /* The newest confirmed multiple-of-60 tick we have not reported yet. */
        uint32_t dt = 0xffffffffu, dg = 0u;
        if (d->au.conf > 0u) {
            uint32_t t = ((d->au.conf - 1u) / 60u) * 60u;
            if (t != d->au.dig_sent && d->au.dig_tick[t % AU_RING] == t) {
                dt = t;
                dg = d->au.dig[t % AU_RING];
                d->au.dig_sent = t;
            }
        }
        rnet_session_auth_send_ack(s, dt, dg);
        d->au.ack_sent_for = d->sim + 1u;
    }

    if (local < 0 || local >= (int)RNET_AUTH_SEATS || !rnet_session_auth_info(s, &asim, lead))
        return;
    if (d->sim >= d->au.dbg_next) {
        d->au.dbg_next = d->sim + 300u;
        rb_log(d, "AUTH sync sim=%u conf=%u auth_sim=%u (ours-auth %d) slack=%d target=%d held_seal=%u ahead=%d "
                  "rate=%dppm (min %d max %d) bursts=%u/%u holds=%u\n",
               (unsigned)d->sim, (unsigned)d->au.conf, (unsigned)asim, (int)(d->sim - asim),
               (int)lead[local], (int)d->au.margin,
               (unsigned)rnet_session_auth_next(s), (int)d->au.ahead,
               (int)d->au.rate_ppm, (int)d->au.rate_min, (int)d->au.rate_max,
               (unsigned)d->au.bursts, (unsigned)d->au.burst_ticks, (unsigned)d->au.holds);
    }
    /* Where the authority is now: its sim in the last SEAL, advanced by the
     * time since that SEAL first showed up here. The downlink delay makes this
     * an underestimate; the lead feedback below absorbs it. */
    {
        uint32_t now_ms = rb_now(d);
        if (asim != d->au.asim_seen) {
            d->au.asim_seen = asim;
            d->au.asim_ms = now_ms;
        }
    }
    if (d->sim >= d->au.pace_next) {
        /* Target: our rows reach the authority `margin` ticks before it seals
         * (wire v8 reports that slack directly, whatever H is now). Move the
         * offset we keep ahead of the authority by half the error.
         *
         * Two loops: this one sets the offset, au_pace_gate's rate reaches it.
         * The rate moves at most 0.24 ticks/s, and the slack seen here lags
         * by a lead window and a round trip. Stepping again before the rate
         * got there winds the gap up past AU_HOLD_TICKS, and holds stall the
         * tick (the garble this clock exists to remove; the first 4-seat runs
         * held 300-450 ticks in 3000). So a step waits until the rate has
         * settled on the last offset for a whole lead window, and a lower is
         * one tick at a time: too much lead costs only rollback depth. A raise
         * stays fast (up to 4: a silent catch-up burst), since late rows are
         * substituted. */
        int32_t target = (int32_t)d->au.margin;
        int32_t err;
        if (lead[local] <= -127)
            return;   /* the authority has nothing from us yet */
        err = (int32_t)lead[local] - target;
        if (err > 2 && (d->au.settled_since == 0u ||
                        d->sim - d->au.settled_since < AU_WINDOW + AU_COOLDOWN / 3u))
            return;   /* still converging on the last offset */
        if (err < 0 || err > 2) {
            int32_t step = err < 0 ? (-err + 1) / 2 : -1;
            if (step > 4) step = 4;
            d->au.ahead += step;
            if (d->au.ahead < -8) d->au.ahead = -8;
            if (d->au.ahead > (int32_t)d->au.P - 2) d->au.ahead = (int32_t)d->au.P - 2;
            d->au.pace_total += step;
            d->au.pace_adjusts++;
            d->au.pace_next = d->sim + AU_COOLDOWN;
            d->au.settled_since = 0u;
        }
    }
}

/* Client clock (section 3a): how far our sim is past the estimated authority
 * tick, against the offset we keep. A small error becomes a rate nudge of at
 * most AU_RATE_MAX_PPM, which the host's audio follows; only a gap the rate
 * cannot close in reasonable time is handled with ticks: more than
 * AU_JUMP_TICKS behind -> a burst of extra ticks (the host discards their
 * sound), more than AU_HOLD_TICKS ahead -> wait (the authority stopped). The
 * authority never waits: it is the clock. */
static int au_pace_gate(RNetRbDriver *d)
{
    int32_t est, gap, err, rate;
    uint32_t el;
    if (d->au.authority) {
        d->au.rate_ppm = 0;
        return 0;
    }
    if (!d->au.asim_ms)
        return 0;
    el = rb_now(d) - d->au.asim_ms;
    if (el > 2000u) {
        d->au.rate_ppm = 0;   /* no SEAL for 2 s: do not steer on stale data */
        d->au.err_q8 = 0;
        return 0;
    }
    est = (int32_t)d->au.asim_seen + (int32_t)((el * 60u) / 1000u);
    gap = (int32_t)d->sim - est;
    err = gap - d->au.ahead;          /* > 0: further ahead than we want */
    if (err > AU_HOLD_TICKS) {
        d->au.holds++;
        d->au.rate_ppm = -AU_RATE_MAX_PPM;
        return 1;
    }
    if (err < -AU_JUMP_TICKS) {
        if (d->sim >= d->au.run_next) {
            /* Far behind (a hidden tab, a pause, a raised offset): run the gap
             * as extra ticks; the host pays them out a few per frame and
             * drops their sound. */
            int32_t k = -err;
            int32_t cap = k > 30 ? 20 : 8;
            if (k > cap) k = cap;
            d->au.pace += k;
            d->au.bursts++;
            d->au.burst_ticks += (uint32_t)k;
            d->au.run_next = d->sim + 20u;
            d->au.err_q8 = 0;
        }
        d->au.rate_ppm = AU_RATE_MAX_PPM;
        return 0;
    }
    /* Within the rate's reach: filter (the estimate jitters by a tick with
     * every SEAL's arrival) and steer proportionally. The host's clock skew
     * (set_clock_skew_q8) turns the tick count into its clock's position. */
    d->au.err_q8 += ((err * 256 + d->au.skew_q8) - d->au.err_q8) / AU_ERR_FILTER;
    rate = -(int32_t)(((int64_t)d->au.err_q8 * AU_RATE_PPM_PER_TICK) / 256);
    if (rate > AU_RATE_MAX_PPM) rate = AU_RATE_MAX_PPM;
    if (rate < -AU_RATE_MAX_PPM) rate = -AU_RATE_MAX_PPM;
    d->au.rate_ppm = rate;
    /* Settled: on the offset within a tick, raw and filtered. */
    if (err >= -1 && err <= 1 && d->au.err_q8 >= -384 && d->au.err_q8 <= 384) {
        if (d->au.settled_since == 0u)
            d->au.settled_since = d->sim ? d->sim : 1u;
    } else {
        d->au.settled_since = 0u;
    }
    if (rate < d->au.rate_min) d->au.rate_min = rate;
    if (rate > d->au.rate_max) d->au.rate_max = rate;
    return 0;
}

/* ── corrections ─────────────────────────────────────────────────────── */

/* Re-run [from, sim) on the best-known rows. loaded: the machine already
 * stands at from (a repair put it there); otherwise load the ring snapshot. */
static int au_replay_from(RNetRbDriver *d, uint32_t from, int loaded)
{
    uint32_t t, tip = d->sim;
    int slots = rb_slot_count(d), k;

    if (!loaded && !d->host.snap_load(d->host.ctx, from)) {
        rb_log(d, "AUTH replay: no snapshot at %u (sim %u) -- cannot correct\n",
               (unsigned)from, (unsigned)tip);
        d->au.lost++;
        return 0;
    }
    rb_resim_begin(d);
    for (t = from; t < tip; ++t) {
        for (k = 0; k < slots; ++k) {
            RNetRbFrame row;
            int fin;
            au_row_for(d, k, t, &row, &fin);
            rnet_ih_put(&d->ih, k, &row);
            d->rows[k] = row;
        }
        rb_snap_take(d, t);
        rb_publish(d, t, 1);
        if (!d->host.run_tick(d->host.ctx, t)) {
            rb_resim_end(d);
            rb_log(d, "AUTH replay: host could not run tick %u\n", (unsigned)t);
            d->au.lost++;
            return 0;
        }
        d->au.dig[t % AU_RING] = d->host.digest_master(d->host.ctx);
        d->au.dig_tick[t % AU_RING] = t;
        d->resim_ticks++;
    }
    rb_resim_end(d);
    d->host.snap_drop_after(d->host.ctx, tip - 1u);
    d->au.rollbacks++;
    if (tip - from > d->au.depth_max)
        d->au.depth_max = tip - from;
    if (tip - from > d->au.depth_win_max)
        d->au.depth_win_max = tip - from;
    d->au.depth_sum += tip - from;
    return 1;
}

static int au_replay(RNetRbDriver *d, uint32_t from)
{
    return au_replay_from(d, from, 0);
}

/* Compare what ran against what is now known; replay from the first change;
 * advance the confirmed frontier. */
static void au_reconcile(RNetRbDriver *d)
{
    int slots = rb_slot_count(d), k;
    uint32_t t, lo = d->au.conf, first = d->sim;
    int all_final = 1;

    if (d->sim > AU_RING - 8u && lo < d->sim - (AU_RING - 8u))
        lo = d->sim - (AU_RING - 8u);
    for (t = lo; t < d->sim; ++t) {
        int tick_final = 1;
        for (k = 0; k < slots; ++k) {
            RNetRbFrame known, used;
            int fin = 0;
            if (!au_known_row(d, k, t, &known, &fin)) {
                tick_final = 0;
                continue;
            }
            if (!fin)
                tick_final = 0;
            if (!rnet_ih_get(&d->ih, k, t, &used) || !used.is_valid || !rb_rows_equal(&known, &used)) {
                if (t < first)
                    first = t;
            }
        }
        if (all_final && tick_final)
            d->au.conf = t + 1u;
        else
            all_final = 0;
    }
    if (first < d->sim)
        (void)au_replay(d, first);
    /* Ticks replayed above were run on the rows now known; the frontier for
     * those is settled by the next scan. */
}

/* ── the auth admit path (poll_admit after the common pumps) ─────────── */

static RNetRbAdmit au_poll_admit(RNetRbDriver *d)
{
    RNetSession *s = rb_session(d);
    int slots = rb_slot_count(d), slot;
    const char *hold = NULL;

    if (d->refusal) {
        d->stall_tag = "refused";
        return RNET_RB_ADMIT_STALL;
    }
    if (d->hold_active && d->sim >= d->hold_at) {
        d->stall_tag = "session_hold";
        return RNET_RB_ADMIT_STALL;
    }
    if (rb_gate_pre_admit_hold(d, d->sim, au_now_wire(d), &hold)) {
        d->stall_tag = hold ? hold : "pre_admit_hold";
        return RNET_RB_ADMIT_STALL;
    }

    if (!d->tip_prepared_valid || d->tip_prepared_for != d->sim) {
        rnet_session_prepare_local_tip(s, d->sim);
        d->tip_prepared_for = d->sim;
        d->tip_prepared_valid = 1;
    }

    if (d->au.authority)
        au_authority_pump(d);
    else
        au_repair_take(d);
    au_reconcile(d);
    au_repair_pin(d);
    if (!d->au.authority)
        au_client_pump(d);

    au_pick_delay(d);
    if (au_pace_gate(d)) {
        d->stall_tag = "auth_pace";
        d->au.pace_stalls++;
        return RNET_RB_ADMIT_STALL;
    }
    if (!d->au.authority && !d->au.hopeless) {
        uint32_t asim = 0u;
        if (rnet_session_auth_info(s, &asim, NULL) && (rnet_s32)(asim - d->au.conf) > (rnet_s32)AU_HOPELESS_GAP) {
            d->au.hopeless = 1;
            rb_log(d, "AUTH fell behind beyond recovery: conf=%u sim=%u authority sim=%u (gap %u > %u)\n",
                   (unsigned)d->au.conf, (unsigned)d->sim, (unsigned)asim, (unsigned)(asim - d->au.conf),
                   (unsigned)AU_HOPELESS_GAP);
            rb_refuse(d, AU_HOPELESS_TEXT);
            return RNET_RB_ADMIT_STALL;
        }
    }
    if (!d->au.authority && d->sim - d->au.conf >= d->au.P) {
        d->stall_tag = "auth_pcap";
        d->au.pcap_stalls++;
        return RNET_RB_ADMIT_STALL;
    }

    for (slot = 0; slot < slots; ++slot) {
        RNetRbFrame row;
        int fin;
        au_row_for(d, slot, d->sim, &row, &fin);
        rnet_ih_put(&d->ih, slot, &row);
        d->rows[slot] = row;
    }
    d->stall_tag = NULL;
    rb_snap_take(d, d->sim);
    rb_publish(d, d->sim, 0);
    au_sim_tick_cost(d);
    d->pending_admit = RNET_RB_ADMIT_LIVE;
    return RNET_RB_ADMIT_LIVE;
}

static void au_finish_frame(RNetRbDriver *d)
{
    RNetSession *s = rb_session(d);
    uint32_t master = d->host.digest_master(d->host.ctx);
    if (d->sim == 0u && d->force_boot_fork > 0)
        master ^= 0xa5a5a5a5u;
    d->au.dig[d->sim % AU_RING] = master;
    d->au.dig_tick[d->sim % AU_RING] = d->sim;
    /* The boot-digest gate still compares tick 0 through FRAME_COMMIT; after
     * that the hash chain is replaced by AUTH_ACK digests to the authority. */
    if (d->sim == 0u) {
        rb_hc_note_local(d, 0u, master);
        if (s)
            rnet_session_send_rb_frame_commit(s, 0u, master);
    }
    d->sim++;
    if (s)
        rnet_session_set_sim_tick(s, d->sim);
    rb_send_identity(d);
}

static void au_start(RNetRbDriver *d)
{
    memset(&d->au, 0, sizeof(d->au));
    d->au.on = 1;
    d->au.authority = rb_local_slot(d) == 0;
    d->au.H = (uint32_t)rb_env_int(d, "AUTH_H", 3, 1, 12);
    d->au.margin = (uint32_t)rb_env_int(d, "AUTH_MARGIN", 1, 0, 6);
    d->au.P = (uint32_t)rb_env_int(d, "AUTH_P", 24, 4, (int)(AU_RING / 2u));
    d->au.h_adapt = rb_env_int(d, "AUTH_H_ADAPT", 1, 0, 1);
    d->au.h_max_seen = d->au.H;
    d->au.delay_pick_at = AU_DELAY_PICK_TICK;
    d->au.dig_sent = 0xffffffffu;
    for (int k = 0; k < (int)RNET_AUTH_SEATS; ++k)
        d->au.dig_checked[k] = 0xffffffffu;
    rnet_session_auth_reset(rb_session(d));
    rb_log(d, "AUTH mode: %s, seal horizon H=%u (%s), margin=%u, prediction cap P=%u, own delay %s (wire v%u)\n",
           d->au.authority ? "authority" : "client", (unsigned)d->au.H,
           d->au.h_adapt ? "adaptive" : "pinned", (unsigned)d->au.margin,
           (unsigned)d->au.P, d->cfg.auth_delay_auto ? "auto" : "pinned", (unsigned)RNET_WIRE_VERSION);
}

/* rnet_rb_driver_hud_stats in auth mode. */
static void au_hud_stats(RNetRbDriver *d, RNetRbHudStats *out)
{
    RNetSession *s = rb_session(d);
    int local = rb_local_slot(d);
    out->auth = 1;
    out->authority = d->au.authority;
    out->P = d->au.P;
    out->H = d->au.authority ? d->au.H : 0u;
    out->ahead = d->au.ahead;
    out->rate_ppm = d->au.rate_ppm;
    out->rollbacks = d->au.rollbacks;
    out->depth_win_max = d->au.depth_win_max;
    out->depth_sum = d->au.depth_sum;
    out->resim_ticks = d->resim_ticks;
    out->subs_total = d->au.authority ? d->au.subs : 0u;
    out->holds = d->au.holds;
    out->bursts = d->au.bursts;
    out->burst_ticks = d->au.burst_ticks;
    out->resyncs = d->au.resyncs;
    out->desyncs = d->desync_count;
    if (!s)
        return;
    {
        RNetSessionStats st;
        rnet_session_get_stats(s, &st);
        out->delay = st.delay;
    }
    if (!d->au.authority) {
        rnet_s8 lead[RNET_AUTH_SEATS];
        rnet_u32 n = 0u;
        out->subs_own = rnet_session_auth_own_subs(s);
        (void)rnet_session_link_rtt_slot(s, 0, &out->rtt_ms, &out->jitter_ms, &n);
        if (local >= 0 && local < (int)RNET_AUTH_SEATS && rnet_session_auth_info(s, NULL, lead) &&
            lead[local] > -127)
            out->slack = lead[local];
    } else {
        rnet_u32 v[RNET_AUTH_SEATS], jv[RNET_AUTH_SEATS];
        int m = 0, k, i, j, slots = rb_slot_count(d);
        for (k = 0; k < slots && k < (int)RNET_AUTH_SEATS; ++k) {
            rnet_u32 r = 0u, jj = 0u, nn = 0u;
            if (k == local || !au_expected(d, k))
                continue;
            if (rnet_session_link_rtt_slot(s, k, &r, &jj, &nn)) {
                v[m] = r;
                jv[m++] = jj;
            }
        }
        for (i = 1; i < m; ++i)
            for (j = i; j > 0 && v[j - 1] > v[j]; --j) {
                rnet_u32 t = v[j]; v[j] = v[j - 1]; v[j - 1] = t;
                t = jv[j]; jv[j] = jv[j - 1]; jv[j - 1] = t;
            }
        if (m) {
            out->rtt_ms = v[(m - 1) / 2];
            out->jitter_ms = jv[(m - 1) / 2];
        }
    }
}

static void au_summary(RNetRbDriver *d)
{
    char seats[256] = "";
    size_t n = 0;
    for (int k = 0; k < rb_slot_count(d) && k < (int)RNET_AUTH_SEATS && n < sizeof(seats); ++k)
        n += (size_t)snprintf(seats + n, sizeof(seats) - n, " %u", (unsigned)d->au.subs_seat[k]);
    rb_log(d, "AUTH summary role=%s sim=%u conf=%u rollbacks=%u depth_avg=%.1f depth_max=%u "
              "predicted=%u subs=%u subs_by_seat=[%s ] pcap_stalls=%u pace_stalls=%u ahead=%d pace_adjusts=%u pace_net=%d "
              "lost=%u desyncs=%u resyncs=%u catchup_seals=%u catchup_held=%u H=%u H_max=%u H_changes=%u "
              "rate_min=%d rate_max=%d bursts=%u burst_ticks=%u holds=%u\n",
           d->au.authority ? "authority" : "client", (unsigned)d->sim, (unsigned)d->au.conf,
           (unsigned)d->au.rollbacks,
           d->au.rollbacks ? (double)d->au.depth_sum / (double)d->au.rollbacks : 0.0,
           (unsigned)d->au.depth_max, (unsigned)d->au.predicted, (unsigned)d->au.subs, seats,
           (unsigned)d->au.pcap_stalls, (unsigned)d->au.pace_stalls, (int)d->au.ahead, (unsigned)d->au.pace_adjusts, (int)d->au.pace_total,
           (unsigned)d->au.lost, (unsigned)d->desync_count, (unsigned)d->au.resyncs,
           (unsigned)d->au.catchup_seals, (unsigned)d->au.catchup_held,
           (unsigned)d->au.H, (unsigned)d->au.h_max_seen, (unsigned)d->au.h_changes,
           (int)d->au.rate_min, (int)d->au.rate_max, (unsigned)d->au.bursts, (unsigned)d->au.burst_ticks,
           (unsigned)d->au.holds);
}
