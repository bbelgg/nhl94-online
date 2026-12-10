/* Browser WebRTC DataChannel links (see include/recomp_net/dc.h). The queues
 * live on the JS side (rnet_dc.js); this file is the thin C face. Non-browser
 * builds get stubs that always fail. */
#include "recomp_net/dc.h"
#include "recomp_net/config.h"
#include "protocol/rnet_protocol.h"

#include <string.h>

#if defined(__EMSCRIPTEN__)

#include <emscripten.h>

typedef struct RNetDcLink
{
    int slot;
    int used;
} RNetDcLink;

static RNetDcLink g_links[RNET_HUB_MAX_PEERS];

/* rnet_dc.js */
extern int rnet_dc_js_open(int *slots, int cap, int rx_cap);
extern int rnet_dc_js_state(int slot);
extern int rnet_dc_js_send(int slot, const void *buf, int len, int tx_cap);
extern int rnet_dc_js_recv(int slot, void *buf, int cap);
extern int rnet_dc_js_backlog(int slot);
extern void rnet_dc_js_close(void);

int rnet_dc_open(int *slots, int cap)
{
    int found[RNET_HUB_MAX_PEERS];
    int n, i, out = 0;

    memset(g_links, 0, sizeof(g_links));
    n = rnet_dc_js_open(found, RNET_HUB_MAX_PEERS, (int)RNET_DC_RX_CAP);
    if (n < 0)
        return -1;
    for (i = 0; i < n; ++i)
    {
        int slot = found[i];
        if (slot < 0 || slot >= RNET_HUB_MAX_PEERS)
            continue;
        g_links[slot].slot = slot;
        g_links[slot].used = 1;
        if (slots != NULL && out < cap)
            slots[out] = slot;
        out++;
    }
    return out;
}

void *rnet_dc_link(int slot)
{
    if (slot < 0 || slot >= RNET_HUB_MAX_PEERS || !g_links[slot].used)
        return NULL;
    return &g_links[slot];
}

int rnet_dc_state(int slot)
{
    if (rnet_dc_link(slot) == NULL)
        return -1;
    return rnet_dc_js_state(slot);
}

int rnet_dc_send(void *link, const rnet_u8 *buf, size_t len)
{
    RNetDcLink *l = (RNetDcLink *)link;
    if (l == NULL || buf == NULL || len == 0u || len > RNET_MAX_PACKET)
        return -1;
    return rnet_dc_js_send(l->slot, buf, (int)len, (int)RNET_DC_TX_CAP) > 0 ? (int)len : 0;
}

int rnet_dc_recv(void *link, rnet_u8 *buf, size_t cap, size_t *out_len)
{
    RNetDcLink *l = (RNetDcLink *)link;
    int n;
    if (out_len != NULL)
        *out_len = 0u;
    if (l == NULL || buf == NULL || out_len == NULL)
        return -1;
    n = rnet_dc_js_recv(l->slot, buf, (int)(cap > 0x7fffffffu ? 0x7fffffff : cap));
    if (n <= 0)
        return 1;
    *out_len = (size_t)n;
    return 0;
}

size_t rnet_dc_backlog(void *link)
{
    RNetDcLink *l = (RNetDcLink *)link;
    int n;
    if (l == NULL)
        return 0u;
    n = rnet_dc_js_backlog(l->slot);
    return n > 0 ? (size_t)n : 0u;
}

void rnet_dc_close(void)
{
    rnet_dc_js_close();
    memset(g_links, 0, sizeof(g_links));
}

#else /* not a browser: no DataChannels */

int rnet_dc_open(int *slots, int cap)
{
    (void)slots;
    (void)cap;
    return -1;
}

void *rnet_dc_link(int slot)
{
    (void)slot;
    return NULL;
}

int rnet_dc_state(int slot)
{
    (void)slot;
    return -1;
}

int rnet_dc_send(void *link, const rnet_u8 *buf, size_t len)
{
    (void)link;
    (void)buf;
    (void)len;
    return -1;
}

int rnet_dc_recv(void *link, rnet_u8 *buf, size_t cap, size_t *out_len)
{
    (void)link;
    (void)buf;
    (void)cap;
    if (out_len != NULL)
        *out_len = 0u;
    return -1;
}

size_t rnet_dc_backlog(void *link)
{
    (void)link;
    return 0u;
}

void rnet_dc_close(void) {}

#endif
