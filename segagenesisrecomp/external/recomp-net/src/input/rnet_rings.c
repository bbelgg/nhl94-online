#include "rnet_rings.h"

#include <string.h>

void rnet_ring_clear(RNetInputRing *ring)
{
    if (ring == NULL)
    {
        return;
    }
    memset(ring, 0, sizeof(*ring));
}

void rnet_ring_store(RNetInputRing *ring, const RNetInputSample *sample)
{
    RNetInputSample *dst;
    if ((ring == NULL) || (sample == NULL) || (sample->valid == 0))
    {
        return;
    }
    dst = &ring->slots[sample->tick % RNET_HISTORY_LENGTH];
    {
        int evicts_hi = ring->hi_any && dst->valid && dst->tick == ring->hi_tick && sample->tick < ring->hi_tick;
        *dst = *sample;
        if (!ring->hi_any || sample->tick > ring->hi_tick)
        {
            ring->hi_tick = sample->tick;
            ring->hi_any = 1;
        }
        else if (evicts_hi)
        {
            /* The highest row was replaced by an older one (only ever an
             * epoch reset's residue): find the new highest the slow way. */
            size_t i;
            ring->hi_any = 0;
            for (i = 0; i < RNET_HISTORY_LENGTH; ++i)
                if (ring->slots[i].valid && (!ring->hi_any || ring->slots[i].tick > ring->hi_tick))
                {
                    ring->hi_tick = ring->slots[i].tick;
                    ring->hi_any = 1;
                }
        }
    }
}

int rnet_ring_get(const RNetInputRing *ring, rnet_u32 tick, RNetInputSample *out)
{
    const RNetInputSample *src;
    if ((ring == NULL) || (out == NULL))
    {
        return 0;
    }
    src = &ring->slots[tick % RNET_HISTORY_LENGTH];
    if ((src->valid == 0) || (src->tick != tick))
    {
        return 0;
    }
    *out = *src;
    return 1;
}

rnet_u32 rnet_ring_highest_valid(const RNetInputRing *ring)
{
    if (ring == NULL || !ring->hi_any)
    {
        return 0;
    }
    return ring->hi_tick;
}
