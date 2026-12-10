// rnet_dc.js -- JS half of recomp-net's browser DataChannel links
// (include/recomp_net/dc.h, src/relay/rnet_dc.c). Link with --js-library.
//
// The page puts the open channels in globalThis.nhl94Boot.direct.channels,
// { "<wire slot>": RTCDataChannel }. Each binary message is one datagram and
// is queued here (per slot, capped by bytes like rnet_relay.c's queue); C
// polls rnet_dc_js_recv between frames. Strings (the page's ping/pong before
// the hand-off) are ignored. A closed or errored channel is silence.
addToLibrary({
  $rnetDc: {
    links: {},      // slot -> { ch, q: [Uint8Array], head, bytes, closed, rx, dropped, onmsg, onclose }
    MAX: 1200,      // RNET_MAX_PACKET
  },

  rnet_dc_js_open__deps: ['$rnetDc'],
  rnet_dc_js_open: (slotsPtr, cap, rxCap) => {
    rnetDc.links = {};
    const boot = globalThis.nhl94Boot;
    const chans = boot && boot.direct && boot.direct.channels;
    if (!chans || typeof chans !== 'object') return -1;
    const slots = Object.keys(chans).map((k) => +k)
      .filter((k) => Number.isInteger(k) && k >= 0 && k < cap && chans[k]).sort((a, b) => a - b);
    for (const slot of slots) {
      const ch = chans[slot];
      try { ch.binaryType = 'arraybuffer'; } catch (e) { continue; }
      const L = { ch, q: [], head: 0, bytes: 0, closed: ch.readyState === 'closed' || ch.readyState === 'closing',
                  rx: 0, dropped: 0 };
      L.onmsg = (ev) => {
        const d = ev.data;
        // Strings and anything not an ArrayBuffer (a Blob delivered before
        // binaryType was set) are not datagrams.
        if (!(d instanceof ArrayBuffer)) return;
        const n = d.byteLength;
        if (n < 1 || n > rnetDc.MAX) { L.dropped++; return; }
        if (L.bytes + 2 + n > rxCap) { L.dropped++; return; }
        L.q.push(new Uint8Array(d));
        L.bytes += 2 + n;
        L.rx++;
      };
      L.onclose = () => { L.closed = true; };
      ch.addEventListener('message', L.onmsg);
      ch.addEventListener('close', L.onclose);
      ch.addEventListener('error', L.onclose);
      rnetDc.links[slot] = L;
    }
    const out = Object.keys(rnetDc.links).map((k) => +k).sort((a, b) => a - b);
    for (let i = 0; i < out.length && i < cap; i++) HEAP32[(slotsPtr >> 2) + i] = out[i];
    return out.length;
  },

  rnet_dc_js_state__deps: ['$rnetDc'],
  rnet_dc_js_state: (slot) => {
    const L = rnetDc.links[slot];
    if (!L) return -1;
    if (L.closed || L.ch.readyState === 'closed' || L.ch.readyState === 'closing') return -1;
    return L.ch.readyState === 'open' ? 1 : 0;
  },

  // 1 sent, 0 shed or not open (a lost datagram), never throws.
  rnet_dc_js_send__deps: ['$rnetDc'],
  rnet_dc_js_send: (slot, ptr, len, txCap) => {
    const L = rnetDc.links[slot];
    if (!L || L.closed || L.ch.readyState !== 'open') return 0;
    try {
      if (L.ch.bufferedAmount > txCap) { L.dropped++; return 0; }
      // send() copies synchronously, so a view of the wasm heap is safe.
      L.ch.send(HEAPU8.subarray(ptr, ptr + len));
      return 1;
    } catch (e) {
      return 0;
    }
  },

  // Length of the datagram copied to buf, 0 when none waits (or closed).
  rnet_dc_js_recv__deps: ['$rnetDc'],
  rnet_dc_js_recv: (slot, ptr, cap) => {
    const L = rnetDc.links[slot];
    if (!L) return 0;
    while (L.head < L.q.length) {
      const m = L.q[L.head];
      L.q[L.head++] = null;
      L.bytes -= 2 + m.length;
      if (L.head === L.q.length) { L.q.length = 0; L.head = 0; }
      if (m.length > cap) { L.dropped++; continue; }
      HEAPU8.set(m, ptr);
      return m.length;
    }
    return 0;
  },

  rnet_dc_js_backlog__deps: ['$rnetDc'],
  rnet_dc_js_backlog: (slot) => {
    const L = rnetDc.links[slot];
    if (!L || L.closed || L.ch.readyState !== 'open') return 0;
    return L.ch.bufferedAmount | 0;
  },

  rnet_dc_js_close__deps: ['$rnetDc'],
  rnet_dc_js_close: () => {
    for (const k in rnetDc.links) {
      const L = rnetDc.links[k];
      try {
        L.ch.removeEventListener('message', L.onmsg);
        L.ch.removeEventListener('close', L.onclose);
        L.ch.removeEventListener('error', L.onclose);
      } catch (e) { /* ignore */ }
    }
    rnetDc.links = {};
  },
});
