/* An unmapped pad-like joystick (no SDL controller mapping for its GUID, as
 * happens with generic HID pads on macOS/Linux) is still detected: gamepad.c
 * gives it a generic mapping. Mapped pads keep P1; non-pads stay ignored. */
#define SDL_MAIN_HANDLED 1
#include <SDL2/SDL.h>
#include "gamepad.h"
#include "input_map.h"
#include <stdio.h>
#include <stdlib.h>
#define CHECK(c) do{if(!(c)){fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#c,SDL_GetError());exit(1);}}while(0)
static void events(void)
{
    SDL_Event e;SDL_JoystickUpdate();
    while(SDL_PollEvent(&e))gamepad_handle_event(&e);
}
static int attach(SDL_JoystickType type,int axes,int buttons,int hats,const char *name)
{
    SDL_VirtualJoystickDesc d;SDL_zero(d);
    d.version=SDL_VIRTUAL_JOYSTICK_DESC_VERSION;d.type=(Uint16)type;
    d.naxes=(Uint16)axes;d.nbuttons=(Uint16)buttons;d.nhats=(Uint16)hats;
    d.vendor_id=0;d.product_id=0;d.name=name;
    return SDL_JoystickAttachVirtualEx(&d);
}
int main(void)
{
    SDL_SetMainReady();
    SDL_SetHint(SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT,"0x0000/0x0000");
    CHECK(!SDL_Init(SDL_INIT_GAMECONTROLLER|SDL_INIT_EVENTS));
    input_map_init_defaults();
    gamepad_init_players(4);events();
    CHECK(!gamepad_player_connected(0));

    /* A wheel is never a player, mapped or not. */
    int wheel=attach(SDL_JOYSTICK_TYPE_WHEEL,3,8,0,"Test Wheel");CHECK(wheel>=0);events();
    CHECK(!gamepad_player_connected(0));

    /* A generic 12-button HID pad with a hat: detected after plug-in. */
    int pad=attach(SDL_JOYSTICK_TYPE_UNKNOWN,4,12,1,"Generic USB Pad");CHECK(pad>=0);events();
    CHECK(gamepad_player_connected(0));
    int idx=-1;
    for(int i=0;i<SDL_NumJoysticks();++i)if(SDL_JoystickGetDeviceInstanceID(i)==SDL_JoystickGetDeviceInstanceID(pad))idx=i;
    CHECK(idx>=0&&SDL_IsGameController(idx));
    char *m=SDL_GameControllerMappingForDeviceIndex(idx);CHECK(m);
    CHECK(SDL_strstr(m,"start:b9")&&SDL_strstr(m,"back:b8")&&SDL_strstr(m,"dpup:h0.1")&&SDL_strstr(m,"leftx:a0"));
    SDL_free(m);

    /* Unplug, then re-init with it attached: the initial scan finds it too. */
    gamepad_shutdown();gamepad_init_players(4);events();
    CHECK(gamepad_player_connected(0));
    CHECK(!SDL_JoystickDetachVirtual(idx));events();
    CHECK(!gamepad_player_connected(0));

    /* A two-button pad with only a hat still gets a Start button. */
    int tiny=attach(SDL_JOYSTICK_TYPE_UNKNOWN,0,2,1,"Tiny Pad");CHECK(tiny>=0);events();
    CHECK(gamepad_player_connected(0));
    for(int i=0;i<SDL_NumJoysticks();++i)if(SDL_JoystickGetDeviceInstanceID(i)==SDL_JoystickGetDeviceInstanceID(tiny))idx=i;
    m=SDL_GameControllerMappingForDeviceIndex(idx);CHECK(m&&SDL_strstr(m,"a:b0")&&SDL_strstr(m,"start:b1"));
    SDL_free(m);

    gamepad_shutdown();SDL_Quit();
    puts("gamepad_fallback_test: ok");
    return 0;
}
