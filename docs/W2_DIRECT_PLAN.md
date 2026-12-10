# W2: direct connections between browsers

Status: **live since 2026-12-09** (page web-7, option "Direct connections (beta)", off by default).
Not yet tested between two real home networks. Roadmap step W2 in [WEB_ROADMAP.md](WEB_ROADMAP.md).

Built 2026-12-09 (uncommitted): recomp-net `rnet_session_start_ext_hub/_ext_peer`, `rnet_dc.c/.js`,
order-tolerant SEAL clock fields, `ext_carrier_test`; runner transports `dc` / `dchub`; lobby signal types
150-152, `match_caps.direct` (Ice cost, promoted to Relay on first relay member), `lobby_update` on a path
change; page `web/direct.js` (option `p2p`, non-trickle offer/answer, ping, relay estimate = guest's + host's
lobby round trip, Start decision), texts, page version web-7, `web/deploy/stun/` (coturn STUN only, not
installed). Verified: two local tabs, 1v1 direct: boot digest agreed, guest D=0, 0 holds over 5400 ticks,
no relay traffic. Not yet verified: two networks (STUN), 3+ seats, Firefox/Safari, a channel dying in play.

## 1. Goal

In a **player-hosted** room, each guest's browser connects straight to the host's browser
(WebRTC DataChannel) instead of going through the relay in Helsinki. Players close to each
other get a short round trip; nobody pays two trips to Finland.

- Server-hosted rooms do not change. Their authority is a Node process with no WebRTC, and
  they are already fair for everyone.
- The relay stays as the fallback. A room that can't connect directly plays exactly as today.
- Out of scope here: desktop cross-play (W4), TURN, phones.

## 2. What exists (checked 2026-12-09)

Engine and recomp-net (`segagenesisrecomp/`, `rn/` = `external/recomp-net/`):

- The browser build has no ICE: `tools/wasm_spike/gen_ninja.py:47` builds recomp-net without
  it. `web/launch_env.js:167` always sets `GENESIS_NET_TRANSPORT=wsrelay`.
- Today the **relay fans out**: the host sends each datagram once, the relay copies it to every
  guest (`rn/src/transport/rnet_transport.c:415`).
- `RNET_TRANSPORT_ICE_HUB` is **not** behind `RNET_ENABLE_ICE`. `rnet_transport_start_ice_hub(t, send, recv, ctx[])`
  (`rnet_transport.c:137`) takes two function pointers and one opaque context per wire slot.
  It sends a copy to each guest, checks guest packets (`hub_packet_from`), forwards guest to
  guest where allowed, and handles late join / seat moves (`hub_add_ctx`, `hub_rebind`).
  The guest side (`RNET_TRANSPORT_ICE`) is one send/recv pair. **This is the part W2 reuses.**
- The session-level entry points (`rnet_session_start_ice_hub_adopt`, `rnet_session_adopt_ice_agent`,
  `rnet_session.c:5142`) need a libjuice agent and are compiled out. W2 needs its own.
- Back-pressure: `rnet_transport_tx_backlog` (`rnet_transport.c:428`) reports only for
  WSRELAY. The catch-up gate (`RNET_CATCHUP_BACKLOG`) and `rnet_session_link_congested`
  would be blind on a DataChannel unless it reports `bufferedAmount`.
- The auth netcode assumes SEALs arrive in order (`rn/src/rollback/rnet_rb_auth.inc:45`, `:552`).
  `AU_SEAL_REDUNDANCY` 12 covers loss, not reordering.
- Datagrams are at most 1200 bytes (`RNET_MAX_PACKET`); SEALs come close to that.

Lobby server (`recomp-net-server`, deployed 5c5f750):

- `signal` op (`src/ws_lobby.rs:6900`): any seated player can send any `type` to one member
  (`to_player_id`) or all. Text cap 4096 bytes. Rate: 60 burst, 60/s per sender, **dropped
  silently** when over. Each client's outbound queue is 64 messages; overflow **closes** the
  connection (`:2635`).
- Spectators may not send types 130..136 (ICE), but may send any other type. New signal types
  for WebRTC must get the same guard.
- `match_caps`: unknown keys pass through untouched and `launch` echoes the full caps to every
  member. A new key needs no server change.
- `path_report` stores `direct` / `relay` / `fail` per seat for 120 s and shows it in seat rows.
- `relay_ticket` is lazy and per seat, minted only for rooms that started as Relay or Server.
- The relay always stamps the sender's own slot and fans host frames to every relay member.
  So a **mixed room** (some guests direct, some via relay) needs server work (section 7).
- `get_turn_credentials` exists (coturn REST credentials). Whether coturn runs on the VPS is
  not known.

Page: no WebRTC code at all. CSP `connect-src 'self' wss://…` (`web/deploy/nhl94-web.nginx:43`)
does not cover RTCPeerConnection in current browsers (to confirm in the spike).

## 3. Design

### Topology: a star around the host

The host's browser is the hub, as it already is the authority. Each guest has one
DataChannel, to the host. The host sends a copy of each datagram to each guest
(`ICE_HUB` transport with JS-backed send/recv). No guest-to-guest links.

Cost: the host uploads N copies instead of one. HOST_AUTHORITY_PLAN section 7 sizes it at
0.5-2 Mbit/s at 12 seats. Fine for 1v1 and 4v4. For 6v6 on a home line it is a real limit,
so the page shows the host's upload need and the per-guest ping before Start.

### All or nothing per room (first version)

A room goes direct only if **every** guest has a working DataChannel at Start. Otherwise the
whole room uses the relay, as today. This is what the desktop ICE mode does, and it needs no
relay change. Mixed rooms come later (section 7).

A DataChannel that dies mid-match is treated like any lost link today: after the drop rule,
the seat becomes CPU. Getting that player back over the relay is part of section 7.

### Signaling

Through the lobby's `signal` op, addressed to one player.

- **Non-trickle:** each side waits for ICE gathering to finish, then sends one message with
  the whole SDP. A DataChannel-only SDP with a few candidates is about 1-1.5 KB, under the
  4096 cap. The host sends 11 messages at most, so the rate limit and the 64-message queue
  are never in play. Gathering takes up to a few seconds; it happens in the waiting room, so
  nobody waits for it.
- New types 150 (offer), 151 (answer), 152 (close), guarded like 130..136 on the server:
  spectators may not send them, and only to or from the room's host.
- The guest offers, the host answers (as in the desktop ICE mode). A guest renegotiates when
  it takes a seat, moves seat, or the host changes.

### STUN

Run STUN on the VPS (coturn with STUN only, UDP 3478) instead of a public STUN server, so
no third party sees players' addresses. No TURN: a player whose network blocks direct
connections uses the relay, which already exists and is the same thing a TURN server would be.

### When to go direct

In the waiting room each guest measures the round trip over its DataChannel and over the
lobby (a proxy for the relay path) and reports `path_report` `direct` or `fail`. A guest
goes direct only if its direct round trip is no worse than the relay one; otherwise it
reports `fail` (a host on another continent stays on the relay).

At Start the host's page decides: if every seated guest is `direct`, it sets
`match_caps.direct = 1` with `set_match_caps` right before `start`. The lobby echoes caps in
`launch`, so every client sees the same decision. Rooms still start as `relay_via:"server"`,
so tickets can be minted (needed for section 7 and as a safety net).

### Engine

- `rnet_session_start_ext_hub(s, send, recv, backlog, ctx[])` and
  `rnet_session_start_ext_peer(s, send, recv, backlog, ctx)`: set the transport to ICE_HUB /
  ICE with the given functions and go to LINKING, as `start_wsrelay` does. No libjuice.
- Add an optional `backlog(ctx)` to the transport so `rnet_transport_tx_backlog` reports the
  DataChannels' `bufferedAmount` (largest of them on the host).
- `rn/src/relay/rnet_dc.c` + a `--js-library` shim: per-channel receive queue filled from
  `onmessage` (same layout as `rnet_relay.c`'s), `send` sheds above a `bufferedAmount` cap
  like the relay's 512 KB, slot -> channel lookup. The page hands the open channels to the
  module through `window.nhl94Boot`.
- `genesis_netplay.c`: new transport `dc` (guest) / `dchub` (host), not behind
  `RNET_ENABLE_ICE`. Wire slot = lobby seat in player-hosted rooms, so channel index = slot.
- No wire change: packets are the same; only the carrier differs.

### Channel settings

Start with `ordered: false, maxRetransmits: 0` (UDP-like). Because SEALs are assumed in
order, the spike tests reordering first. If it matters, the choice is to make SEAL handling
order-tolerant (they are cumulative, so it may be cheap) or use `ordered: true,
maxRetransmits: 0`. Keep datagrams at or under 1200 bytes, and measure loss of the largest
SEALs over a real link.

### Page

- Room option for player-hosted rooms: **Direct connections (beta)**, off at first.
- Seat rows show each guest's path and ping: "direct 18 ms" or "via server 64 ms".
- Privacy line when direct is on: players in the room see each other's IP address.
- Frontpage and host-option texts updated to say when traffic goes through Finland.
- Page version web-7 so old cached pages never meet a direct room half-understanding it.
  An old page never negotiates, so its room simply stays on the relay.

### Capacity

A direct room uses no relay bandwidth. `RELAY_IDLE_RELEASE` (60 s) already stops counting a
relay match with nobody on the relay. Optional: budget `match_caps.direct` rooms as cost 0
at start, so a direct room never makes the server refuse another.

## 4. Steps

| Step | Content | Size |
|---|---|---|
| **D0** Spike | Two tabs plus a second machine, no game: DataChannel through lobby signals, CSP check, round trip, loss, reordering, 1200-byte messages, background-tab behaviour, Chrome/Firefox/Safari. Decide channel settings. | S |
| **D1** Engine | `ext_hub` / `ext_peer` session API, transport `backlog` hook, `rnet_dc.c` + JS shim, `dc`/`dchub` in genesis_netplay.c, gen_ninja.py library flag. recomp-net unit test with a fake in-memory shim (hub, 3 guests, backlog, shed). | M |
| **D2** Lobby | guard for signal types 150-152; optional cost-0 budget for direct rooms. STUN on the VPS. | S |
| **D3** Page | waiting-room negotiation, ping compare, `path_report`, seat badges, Start decision in caps, env to the game, privacy and help texts. | M |
| **D4** Tests | local tabs 1v1 and 4v4 direct; a headless guest with `node-datachannel` in headless/e2e.mjs for scripted runs; a real match between two homes (needs the user and a friend); a guest behind a strict network falls back to the relay. | M |
| **D5** Rollout | deploy with the option off by default, then on by default for player-hosted rooms after real matches. | S |

Order: D0 first (its answers can change D1's channel handling). D1 and D2 can then run
side by side; D3 needs D1; D4 and D5 last.

## 5. Acceptance

- Two browsers on the same network play a 4v4 player-hosted room direct: digest agreed, no
  desync, no holds, and the guest's round trip is the LAN's, not Helsinki's.
- Two homes in one country: guest ping lower than via the relay, match smooth.
- A guest whose direct link fails before Start: the room starts on the relay with no error.
- A direct guest whose link dies mid-match: their seat goes CPU, the rest play on.
- Server-hosted rooms and relay rooms unchanged (existing e2e passes).

## 6. Risks

- **Host upload** at 6v6 on a weak line: shown before Start; the server stays the default.
- **Hidden host tab** stalls everyone, as in today's player-hosted rooms.
- **Strict networks** (some mobile, office, CGNAT): no direct link, so relay. Expected for a
  share of players; fine because of the fallback.
- **Reordering** vs the in-order SEAL assumption: tested in D0.
- **Safari** WebRTC quirks.
- **Testing needs two networks.** One Mac only proves LAN behaviour.

## 7. Later: mixed rooms and mid-match fallback

A room where some guests are direct and some use the relay, and a guest whose channel dies
moving to the relay mid-match. Both need the host to be the only fan-out point:

- Use the v9 input-forwarding model in player-hosted rooms too: guests' INPUT goes to the
  host only, the host sends `INPUT_FWD`. Today `input_fwd` is tied to server-hosted rooms in
  the relay.
- A hybrid transport on the host: one copy to the relay (reaching every relay guest) plus a
  copy per direct guest. Check which guest-to-guest packet types still need forwarding.
- Move a slot between relay and channel during play (`hub_rebind`-like), and fetch a relay
  ticket on demand (tickets are already lazy).
