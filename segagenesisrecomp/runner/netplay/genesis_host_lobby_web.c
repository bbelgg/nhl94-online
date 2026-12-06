/*
 * genesis_host_lobby_web.c -- the browser build's stand-in for
 * genesis_host_lobby.c. In the browser the lobby is the page's (web/app.js):
 * it hands the runner a finished netplay config through GENESIS_NET_* env,
 * so the recomp-ui lobby adapter, its headless selftest and the rematch
 * hand-off are absent. These keep main.c's call sites linkable.
 */
#include "genesis_host_lobby.h"

#include <stddef.h>

int  genesis_host_lobby_init(const GenesisHostLobbyIdentity *id) { (void)id; return -1; }
const RecompLauncherCNetplayCallbacks *genesis_host_lobby_callbacks(void) { return NULL; }
int  genesis_host_lobby_config_from_launch(const RecompLauncherCNetplayLaunch *launch, GenesisNetplayConfig *cfg)
{
    (void)launch; (void)cfg;
    return -1;
}
const char *genesis_host_lobby_host_config(void) { return NULL; }
void genesis_host_lobby_begin_soft_return(RecompLauncherCGameInfo *gi) { (void)gi; }
void genesis_host_lobby_prepare_rematch(void) {}
void genesis_host_lobby_set_runtime_error(const char *code) { (void)code; }
int  genesis_host_lobby_selftest_role(void) { return 0; }
int  genesis_host_lobby_selftest_room(int round, RecompLauncherCNetplayLaunch *out) { (void)round; (void)out; return -1; }
void genesis_host_lobby_selftest_report_room(int round) { (void)round; }
