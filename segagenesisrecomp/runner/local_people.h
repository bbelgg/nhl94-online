#ifndef RUNNER_LOCAL_PEOPLE_H
#define RUNNER_LOCAL_PEOPLE_H
/*
 * local_people.h -- the people at this computer (docs/LOCAL_PLAYERS_4_PLAN.md).
 * Presentation and pad reading only: the simulation never asks.
 */
#ifdef __cplusplus
extern "C" {
#endif

#define GENESIS_LOCAL_PEOPLE_MAX 4

/* How many people play at this computer (1..GENESIS_LOCAL_PEOPLE_MAX) and, in
 * person order, the logical player each plays. Online: this seat's player and
 * its extra people (GENESIS_NET_SLOT_PORTS2..4). Offline: GENESIS_LOCAL_PORTS.
 * player may be NULL. A spectator is 1 person with player -1. */
int genesis_local_people(int player[GENESIS_LOCAL_PEOPLE_MAX]);

#ifdef __cplusplus
}
#endif
#endif
