/* Relay link (see include/recomp_net/relay.h). Two backends: plain sockets
 * (desktop, ws:// only) and the browser's WebSocket (Emscripten). */
#include "recomp_net/relay.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define RELAY_RX_CAP (256u * 1024u)
#define RELAY_TX_CAP (512u * 1024u)
#define RELAY_MSG_MAX 2048u

typedef struct RelayCommon
{
    RNetRelayState state;
    char error[96];
    rnet_u64 sent;
    rnet_u64 recvd;
    rnet_u64 dropped;
} RelayCommon;

static void relay_fail(RelayCommon *c, const char *why)
{
    if (c->state != RNET_RELAY_CLOSED)
    {
        c->state = RNET_RELAY_CLOSED;
        snprintf(c->error, sizeof(c->error), "%s", why);
        fprintf(stderr, "rnet: relay link closed: %s\n", why);
        fflush(stderr);
    }
}

#if defined(__EMSCRIPTEN__)
/* ── browser: the page's WebSocket ─────────────────────────────────────── */
#include <emscripten/websocket.h>

struct RNetRelay
{
    RelayCommon c;
    EMSCRIPTEN_WEBSOCKET_T ws;
    /* Received messages, each stored as <u16 len><src u8><datagram>. */
    rnet_u8 *q;
    size_t q_head, q_tail; /* linear; compacted when the reader catches up */
    void (*rx_fn)(void *);
    void *rx_arg;
};

static EM_BOOL relay_on_open(int type, const EmscriptenWebSocketOpenEvent *e, void *user)
{
    RNetRelay *r = (RNetRelay *)user;
    (void)type;
    (void)e;
    if (r->c.state == RNET_RELAY_CONNECTING)
        r->c.state = RNET_RELAY_OPEN;
    return EM_TRUE;
}

static EM_BOOL relay_on_message(int type, const EmscriptenWebSocketMessageEvent *e, void *user)
{
    RNetRelay *r = (RNetRelay *)user;
    size_t n;
    (void)type;
    if (e->isText || e->numBytes < 2u || e->numBytes > RELAY_MSG_MAX)
        return EM_TRUE;
    n = (size_t)e->numBytes;
    if (r->q_head == r->q_tail)
        r->q_head = r->q_tail = 0u;
    if (r->q_tail + 2u + n > RELAY_RX_CAP && r->q_head > 0u)
    {
        memmove(r->q, r->q + r->q_head, r->q_tail - r->q_head);
        r->q_tail -= r->q_head;
        r->q_head = 0u;
    }
    if (r->q_tail + 2u + n > RELAY_RX_CAP)
    {
        r->c.dropped++;
        return EM_TRUE;
    }
    r->q[r->q_tail] = (rnet_u8)(n & 0xffu);
    r->q[r->q_tail + 1u] = (rnet_u8)(n >> 8);
    memcpy(r->q + r->q_tail + 2u, e->data, n);
    r->q_tail += 2u + n;
    if (r->rx_fn != NULL)
        r->rx_fn(r->rx_arg);
    return EM_TRUE;
}

static EM_BOOL relay_on_close(int type, const EmscriptenWebSocketCloseEvent *e, void *user)
{
    RNetRelay *r = (RNetRelay *)user;
    char why[96];
    (void)type;
    snprintf(why, sizeof(why), "closed by the relay (code %u)", (unsigned)e->code);
    relay_fail(&r->c, why);
    return EM_TRUE;
}

static EM_BOOL relay_on_error(int type, const EmscriptenWebSocketErrorEvent *e, void *user)
{
    (void)type;
    (void)e;
    relay_fail(&((RNetRelay *)user)->c, "websocket error");
    return EM_TRUE;
}

RNetRelay *rnet_relay_open(const char *url)
{
    EmscriptenWebSocketCreateAttributes attr;
    RNetRelay *r;
    if (url == NULL || !emscripten_websocket_is_supported())
        return NULL;
    r = (RNetRelay *)calloc(1u, sizeof(*r));
    if (r == NULL)
        return NULL;
    r->q = (rnet_u8 *)malloc(RELAY_RX_CAP);
    if (r->q == NULL)
    {
        free(r);
        return NULL;
    }
    emscripten_websocket_init_create_attributes(&attr);
    attr.url = url;
    attr.protocols = NULL;
    attr.createOnMainThread = EM_TRUE;
    r->ws = emscripten_websocket_new(&attr);
    if (r->ws <= 0)
    {
        free(r->q);
        free(r);
        return NULL;
    }
    emscripten_websocket_set_onopen_callback(r->ws, r, relay_on_open);
    emscripten_websocket_set_onmessage_callback(r->ws, r, relay_on_message);
    emscripten_websocket_set_onclose_callback(r->ws, r, relay_on_close);
    emscripten_websocket_set_onerror_callback(r->ws, r, relay_on_error);
    r->c.state = RNET_RELAY_CONNECTING;
    return r;
}

void rnet_relay_close(RNetRelay *r)
{
    if (r == NULL)
        return;
    emscripten_websocket_set_onclose_callback(r->ws, NULL, NULL);
    emscripten_websocket_set_onerror_callback(r->ws, NULL, NULL);
    emscripten_websocket_set_onmessage_callback(r->ws, NULL, NULL);
    emscripten_websocket_close(r->ws, 1000, "bye");
    emscripten_websocket_delete(r->ws);
    free(r->q);
    free(r);
}

void rnet_relay_pump(RNetRelay *r)
{
    (void)r; /* the browser moves the bytes; callbacks fill the queue */
}

int rnet_relay_set_rx_notify(RNetRelay *r, void (*fn)(void *), void *arg)
{
    if (r == NULL)
        return -1;
    r->rx_fn = fn;
    r->rx_arg = arg;
    return 0;
}

int rnet_relay_send(RNetRelay *r, const void *buf, size_t len)
{
    size_t buffered = 0u;
    if (r == NULL || r->c.state != RNET_RELAY_OPEN || len == 0u || len > RELAY_MSG_MAX)
    {
        if (r != NULL)
            r->c.dropped++;
        return -1;
    }
    /* A stalled socket queues without bound in the browser: shed instead. */
    if (emscripten_websocket_get_buffered_amount(r->ws, &buffered) == EMSCRIPTEN_RESULT_SUCCESS &&
        buffered > RELAY_TX_CAP)
    {
        r->c.dropped++;
        return -1;
    }
    if (emscripten_websocket_send_binary(r->ws, (void *)buf, (uint32_t)len) != EMSCRIPTEN_RESULT_SUCCESS)
    {
        r->c.dropped++;
        return -1;
    }
    r->c.sent++;
    return 0;
}

int rnet_relay_recv(RNetRelay *r, int *src_slot, void *buf, size_t cap)
{
    size_t n;
    if (r == NULL)
        return -1;
    if (r->q_head == r->q_tail)
        return r->c.state == RNET_RELAY_CLOSED ? -1 : 0;
    n = (size_t)r->q[r->q_head] | ((size_t)r->q[r->q_head + 1u] << 8);
    if (src_slot != NULL)
        *src_slot = (int)r->q[r->q_head + 2u];
    if (n - 1u > cap)
    {
        r->q_head += 2u + n;
        r->c.dropped++;
        return 0;
    }
    memcpy(buf, r->q + r->q_head + 3u, n - 1u);
    r->q_head += 2u + n;
    r->c.recvd++;
    return (int)(n - 1u);
}

size_t rnet_relay_backlog(const RNetRelay *r)
{
    size_t buffered = 0u;
    if (r == NULL || r->c.state != RNET_RELAY_OPEN)
        return 0u;
    if (emscripten_websocket_get_buffered_amount(r->ws, &buffered) != EMSCRIPTEN_RESULT_SUCCESS)
        return 0u;
    return buffered;
}

#else
/* ── desktop: a TCP socket speaking RFC 6455 (client side, ws:// only) ─── */
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET relay_sock;
#define RELAY_BAD INVALID_SOCKET
#define relay_closesock closesocket
static int relay_wouldblock(void)
{
    int e = WSAGetLastError();
    return e == WSAEWOULDBLOCK || e == WSAEINPROGRESS || e == WSAEALREADY;
}
#else
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <sys/socket.h>
#include <unistd.h>
typedef int relay_sock;
#define RELAY_BAD (-1)
#define relay_closesock close
static int relay_wouldblock(void)
{
    return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINPROGRESS || errno == EINTR;
}
#endif

#include "platform/rnet_platform.h"

enum { PH_CONNECT = 0, PH_HANDSHAKE = 1, PH_OPEN = 2 };

struct RNetRelay
{
    RelayCommon c;
    relay_sock fd;
    int phase;
    rnet_u8 *rx;
    size_t rx_len;
    rnet_u8 *tx;
    size_t tx_head, tx_len; /* pending bytes are tx[tx_head .. tx_len) */
    rnet_u32 mask_rng;
    char request[1024];
};

static int relay_parse_url(const char *url, char *host, size_t host_cap, unsigned *port,
                           char *path, size_t path_cap)
{
    const char *p, *slash, *colon;
    size_t hl;
    if (strncmp(url, "ws://", 5) != 0)
        return -1; /* wss needs TLS: the browser build has it, this one does not */
    p = url + 5;
    slash = strchr(p, '/');
    if (slash == NULL)
        slash = p + strlen(p);
    colon = memchr(p, ':', (size_t)(slash - p));
    hl = (size_t)((colon ? colon : slash) - p);
    if (hl == 0u || hl >= host_cap)
        return -1;
    memcpy(host, p, hl);
    host[hl] = '\0';
    *port = colon ? (unsigned)strtoul(colon + 1, NULL, 10) : 80u;
    if (*port == 0u || *port > 65535u)
        return -1;
    snprintf(path, path_cap, "%s", *slash ? slash : "/");
    return 0;
}

static int relay_set_nonblock(relay_sock fd)
{
#ifdef _WIN32
    u_long on = 1;
    return ioctlsocket(fd, FIONBIO, &on) == 0 ? 0 : -1;
#else
    int fl = fcntl(fd, F_GETFL, 0);
    return (fl >= 0 && fcntl(fd, F_SETFL, fl | O_NONBLOCK) == 0) ? 0 : -1;
#endif
}

RNetRelay *rnet_relay_open(const char *url)
{
    char host[256], path[768];
    unsigned port = 0u;
    struct sockaddr_in addr;
    RNetRelay *r;
    rnet_u8 key[16];
    char key_b64[32];
    static const char b64[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    int i, o = 0, one = 1;

    if (url == NULL || relay_parse_url(url, host, sizeof host, &port, path, sizeof path) != 0)
    {
        fprintf(stderr, "rnet: relay URL must be ws://host:port/path (got %s)\n", url ? url : "(null)");
        return NULL;
    }
    rnet_os_startup();
    if (rnet_os_resolve_sockaddr(host, (rnet_u16)port, &addr) != 0)
    {
        fprintf(stderr, "rnet: relay host %s does not resolve\n", host);
        return NULL;
    }
    r = (RNetRelay *)calloc(1u, sizeof(*r));
    if (r == NULL)
        return NULL;
    r->rx = (rnet_u8 *)malloc(RELAY_RX_CAP);
    r->tx = (rnet_u8 *)malloc(RELAY_TX_CAP);
    r->fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (r->rx == NULL || r->tx == NULL || r->fd == RELAY_BAD || relay_set_nonblock(r->fd) != 0)
    {
        if (r->fd != RELAY_BAD)
            relay_closesock(r->fd);
        free(r->rx);
        free(r->tx);
        free(r);
        return NULL;
    }
    (void)setsockopt(r->fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, sizeof one);
    if (connect(r->fd, (const struct sockaddr *)&addr, sizeof addr) != 0 && !relay_wouldblock())
    {
        relay_closesock(r->fd);
        free(r->rx);
        free(r->tx);
        free(r);
        fprintf(stderr, "rnet: relay connect to %s:%u failed\n", host, port);
        return NULL;
    }
    (void)rnet_os_random_bytes(key, sizeof key);
    (void)rnet_os_random_bytes(&r->mask_rng, sizeof r->mask_rng);
    if (r->mask_rng == 0u)
        r->mask_rng = 0x9e3779b9u;
    for (i = 0; i < 16; i += 3)
    {
        rnet_u32 v = (rnet_u32)key[i] << 16;
        if (i + 1 < 16) v |= (rnet_u32)key[i + 1] << 8;
        if (i + 2 < 16) v |= key[i + 2];
        key_b64[o++] = b64[(v >> 18) & 63];
        key_b64[o++] = b64[(v >> 12) & 63];
        key_b64[o++] = (i + 1 < 16) ? b64[(v >> 6) & 63] : '=';
        key_b64[o++] = (i + 2 < 16) ? b64[v & 63] : '=';
    }
    key_b64[o] = '\0';
    snprintf(r->request, sizeof r->request,
             "GET %s HTTP/1.1\r\nHost: %s:%u\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
             "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n",
             path, host, port, key_b64);
    r->phase = PH_CONNECT;
    r->c.state = RNET_RELAY_CONNECTING;
    return r;
}

void rnet_relay_close(RNetRelay *r)
{
    if (r == NULL)
        return;
    if (r->fd != RELAY_BAD)
    {
        if (r->phase == PH_OPEN)
        {
            /* Best effort close frame (masked, empty). */
            rnet_u8 f[6] = {0x88u, 0x80u, 0, 0, 0, 0};
            (void)send(r->fd, (const char *)f, sizeof f, 0);
        }
        relay_closesock(r->fd);
    }
    free(r->rx);
    free(r->tx);
    free(r);
}

static void relay_flush(RNetRelay *r)
{
    while (r->tx_head < r->tx_len)
    {
        long n = (long)send(r->fd, (const char *)r->tx + r->tx_head, (int)(r->tx_len - r->tx_head),
#ifdef MSG_NOSIGNAL
                            MSG_NOSIGNAL
#else
                            0
#endif
        );
        if (n <= 0)
        {
            if (n < 0 && !relay_wouldblock())
                relay_fail(&r->c, "send failed");
            return;
        }
        r->tx_head += (size_t)n;
    }
    r->tx_head = r->tx_len = 0u;
}

static int relay_queue_frame(RNetRelay *r, int opcode, const rnet_u8 *p, size_t len)
{
    size_t need = 2u + 4u + len + (len >= 126u ? 2u : 0u);
    rnet_u8 *f;
    rnet_u32 m;
    size_t i, h = 0u;
    if (r->tx_head > 0u && r->tx_len + need > RELAY_TX_CAP)
    {
        memmove(r->tx, r->tx + r->tx_head, r->tx_len - r->tx_head);
        r->tx_len -= r->tx_head;
        r->tx_head = 0u;
    }
    if (r->tx_len + need > RELAY_TX_CAP || len > 0xffffu)
        return -1;
    f = r->tx + r->tx_len;
    f[h++] = (rnet_u8)(0x80u | (unsigned)opcode);
    if (len < 126u)
        f[h++] = (rnet_u8)(0x80u | len);
    else
    {
        f[h++] = 0x80u | 126u;
        f[h++] = (rnet_u8)(len >> 8);
        f[h++] = (rnet_u8)(len & 0xffu);
    }
    m = r->mask_rng;
    m ^= m << 13;
    m ^= m >> 17;
    m ^= m << 5;
    r->mask_rng = m;
    memcpy(f + h, &m, 4u);
    for (i = 0u; i < len; ++i)
        f[h + 4u + i] = p[i] ^ f[h + (i & 3u)];
    r->tx_len += h + 4u + len;
    return 0;
}

static void relay_read(RNetRelay *r)
{
    for (;;)
    {
        long n;
        if (r->rx_len >= RELAY_RX_CAP)
            return; /* the reader drains it; TCP pushes back meanwhile */
        n = (long)recv(r->fd, (char *)r->rx + r->rx_len, (int)(RELAY_RX_CAP - r->rx_len), 0);
        if (n == 0)
        {
            relay_fail(&r->c, "the relay closed the connection");
            return;
        }
        if (n < 0)
        {
            if (!relay_wouldblock())
                relay_fail(&r->c, "recv failed");
            return;
        }
        r->rx_len += (size_t)n;
    }
}

int rnet_relay_set_rx_notify(RNetRelay *r, void (*fn)(void *), void *arg)
{
    (void)r;
    (void)fn;
    (void)arg;
    return -1; /* polled: the host reads it in its own frame */
}

void rnet_relay_pump(RNetRelay *r)
{
    if (r == NULL || r->c.state == RNET_RELAY_CLOSED)
        return;
    if (r->phase == PH_CONNECT)
    {
#ifdef _WIN32
        fd_set w, e;
        struct timeval tv = {0, 0};
        FD_ZERO(&w);
        FD_ZERO(&e);
        FD_SET(r->fd, &w);
        FD_SET(r->fd, &e);
        if (select(0, NULL, &w, &e, &tv) <= 0)
            return;
        if (FD_ISSET(r->fd, &e))
        {
            relay_fail(&r->c, "connect failed");
            return;
        }
#else
        struct pollfd pfd;
        int err = 0;
        socklen_t el = sizeof err;
        pfd.fd = r->fd;
        pfd.events = POLLOUT;
        pfd.revents = 0;
        if (poll(&pfd, 1, 0) <= 0)
            return;
        if (getsockopt(r->fd, SOL_SOCKET, SO_ERROR, &err, &el) != 0 || err != 0)
        {
            relay_fail(&r->c, "connect failed");
            return;
        }
#endif
        memcpy(r->tx, r->request, strlen(r->request));
        r->tx_head = 0u;
        r->tx_len = strlen(r->request);
        r->phase = PH_HANDSHAKE;
    }
    relay_flush(r);
    relay_read(r);
    if (r->phase == PH_HANDSHAKE && r->c.state != RNET_RELAY_CLOSED)
    {
        size_t i;
        for (i = 3u; i < r->rx_len; ++i)
        {
            if (r->rx[i - 3] == '\r' && r->rx[i - 2] == '\n' && r->rx[i - 1] == '\r' && r->rx[i] == '\n')
            {
                if (r->rx_len < 12u || memcmp(r->rx + 9, "101", 3) != 0)
                {
                    char line[64];
                    size_t l = 0u;
                    while (l < sizeof line - 1u && l < r->rx_len && r->rx[l] != '\r')
                    {
                        line[l] = (char)r->rx[l];
                        l++;
                    }
                    line[l] = '\0';
                    relay_fail(&r->c, line[0] ? line : "handshake refused");
                    return;
                }
                memmove(r->rx, r->rx + i + 1u, r->rx_len - (i + 1u));
                r->rx_len -= i + 1u;
                r->phase = PH_OPEN;
                r->c.state = RNET_RELAY_OPEN;
                break;
            }
        }
    }
}

int rnet_relay_send(RNetRelay *r, const void *buf, size_t len)
{
    if (r == NULL || r->c.state != RNET_RELAY_OPEN || len == 0u || len > RELAY_MSG_MAX ||
        relay_queue_frame(r, 2, (const rnet_u8 *)buf, len) != 0)
    {
        if (r != NULL)
            r->c.dropped++;
        return -1;
    }
    r->c.sent++;
    relay_flush(r);
    return 0;
}

int rnet_relay_recv(RNetRelay *r, int *src_slot, void *buf, size_t cap)
{
    if (r == NULL)
        return -1;
    while (r->phase == PH_OPEN)
    {
        size_t h = 2u, plen;
        int opcode;
        if (r->rx_len < 2u)
            break;
        opcode = r->rx[0] & 0x0f;
        plen = r->rx[1] & 0x7fu;
        if (plen == 126u)
        {
            if (r->rx_len < 4u)
                break;
            plen = ((size_t)r->rx[2] << 8) | r->rx[3];
            h = 4u;
        }
        else if (plen == 127u)
        {
            relay_fail(&r->c, "oversized frame");
            r->rx_len = 0u;
            break;
        }
        if (r->rx[1] & 0x80u)
            h += 4u; /* a server must not mask; tolerate it and skip the key */
        if (r->rx_len < h + plen)
            break;
        {
            const rnet_u8 *p = r->rx + h;
            int got = 0;
            if (opcode == 2 && plen >= 2u)
            {
                if (src_slot != NULL)
                    *src_slot = p[0];
                if (plen - 1u <= cap)
                {
                    memcpy(buf, p + 1, plen - 1u);
                    got = (int)(plen - 1u);
                    r->c.recvd++;
                }
                else
                    r->c.dropped++;
            }
            else if (opcode == 9)
                (void)relay_queue_frame(r, 10, p, plen);
            else if (opcode == 8)
                relay_fail(&r->c, "closed by the relay");
            memmove(r->rx, r->rx + h + plen, r->rx_len - (h + plen));
            r->rx_len -= h + plen;
            if (got > 0)
                return got;
        }
    }
    if (r->c.state == RNET_RELAY_CLOSED && r->rx_len == 0u)
        return -1;
    return 0;
}
#endif

#if !defined(__EMSCRIPTEN__)
size_t rnet_relay_backlog(const RNetRelay *r)
{
    return r ? r->tx_len - r->tx_head : 0u;
}
#endif

RNetRelayState rnet_relay_state(const RNetRelay *r)
{
    return r ? r->c.state : RNET_RELAY_CLOSED;
}

const char *rnet_relay_error(const RNetRelay *r)
{
    return r ? r->c.error : "no relay";
}

void rnet_relay_stats(const RNetRelay *r, rnet_u64 *sent, rnet_u64 *recvd, rnet_u64 *dropped)
{
    if (sent) *sent = r ? r->c.sent : 0u;
    if (recvd) *recvd = r ? r->c.recvd : 0u;
    if (dropped) *dropped = r ? r->c.dropped : 0u;
}
