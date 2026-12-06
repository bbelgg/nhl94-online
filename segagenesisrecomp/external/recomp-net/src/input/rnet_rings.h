#ifndef RNET_RINGS_H
#define RNET_RINGS_H

#include "recomp_net/input.h"
#include "recomp_net/types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct RNetInputRing
{
    RNetInputSample slots[RNET_HISTORY_LENGTH];
    /* rnet_ring_highest_valid without a scan: kept exact by rnet_ring_store
     * (zeroed by rnet_ring_clear / memset = "nothing held"). */
    rnet_u32 hi_tick;
    int hi_any;
} RNetInputRing;

void rnet_ring_clear(RNetInputRing *ring);
void rnet_ring_store(RNetInputRing *ring, const RNetInputSample *sample);
int rnet_ring_get(const RNetInputRing *ring, rnet_u32 tick, RNetInputSample *out);
rnet_u32 rnet_ring_highest_valid(const RNetInputRing *ring);

#ifdef __cplusplus
}
#endif

#endif /* RNET_RINGS_H */
