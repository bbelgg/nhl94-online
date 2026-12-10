/* Several local people (GENESIS_LOCAL_PLAYERS=2..4): controller assignment in
 * gamepad.c and the human rules in input_map.c, with SDL virtual pads.
 *   - pads go only to persons 0..people-1 whose device includes the gamepad;
 *   - GENESIS_LOCAL_PADS names a pad by its rank at start; a pad that arrives
 *     later or comes back goes to the first eligible person without one, never
 *     to a person whose named pad is present;
 *   - every person counts as human while their device is not NONE (pad or not),
 *     the other input maps never;
 *   - GENESIS_LOCAL_PORTS: defaults 0,1,2,3; a bad field takes its default and
 *     a list with a player twice is refused (defaults);
 *   - without two local people nothing changes (the historical fill order). */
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
static void stop(void){gamepad_shutdown();}
static SDL_JoystickID attach(void)
{
    int idx=SDL_JoystickAttachVirtual(SDL_JOYSTICK_TYPE_GAMECONTROLLER,6,15,0);
    CHECK(idx>=0);
    return SDL_JoystickGetDeviceInstanceID(idx);
}
static void detach(SDL_JoystickID jid)
{
    for(int i=0;i<SDL_NumJoysticks();++i)
        if(SDL_JoystickGetDeviceInstanceID(i)==jid){CHECK(!SDL_JoystickDetachVirtual(i));return;}
    CHECK(0);
}
/* Press the pad's A button (Genesis B on the default map) on the virtual pad
 * `jid`; true when the pad is open (some person holds it). */
static int press(SDL_JoystickID jid,int down)
{
    SDL_Joystick *j=SDL_JoystickFromInstanceID(jid);
    if(!j)return 0;
    CHECK(!SDL_JoystickSetVirtualButton(j,SDL_CONTROLLER_BUTTON_A,down));
    SDL_JoystickUpdate();
    return 1;
}
/* Which person (0..5) the pad `jid` drives; -1 for none. */
static int owner(SDL_JoystickID jid)
{
    int who=-1;
    if(!press(jid,1))return -1;
    for(int p=0;p<INPUT_MAX_PLAYERS;++p)
        if(gamepad_player_mask(p)==input_button_bit(GB_B)){CHECK(who<0);who=p;}
    press(jid,0);
    return who;
}
static void start(const char *pads,int dev0,int dev1)
{
    input_map_init_defaults();
    g_input_map.p[0].device=dev0;g_input_map.p[1].device=dev1;
    input_local_configure(2,pads,NULL);
    gamepad_init_players(INPUT_MAX_PLAYERS);events();
}
/* Four people with the given devices (an input map's default device is
 * gamepad for persons 2..5, keyboard + gamepad for person 0). */
static void start4(int people,const char *pads,int d0,int d1,int d2,int d3)
{
    input_map_init_defaults();
    g_input_map.p[0].device=d0;g_input_map.p[1].device=d1;
    g_input_map.p[2].device=d2;g_input_map.p[3].device=d3;
    input_local_configure(people,pads,NULL);
    gamepad_init_players(INPUT_MAX_PLAYERS);events();
}
/* `n` fresh virtual pads p[0..n-1], none of them open yet (a pad that arrives
 * before the start-up pass would be opened in plug order, as without people). */
static SDL_JoystickID fresh_pads[8];
static void fresh(int n)
{
    for(int i=SDL_NumJoysticks()-1;i>=0;--i)CHECK(!SDL_JoystickDetachVirtual(i));
    events();
    for(int i=0;i<n;++i)fresh_pads[i]=attach();
    events();stop();
}

int main(void)
{
    SDL_SetMainReady();
    SDL_SetHint(SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT,"0x0000/0x0000");
    CHECK(!SDL_Init(SDL_INIT_GAMECONTROLLER|SDL_INIT_EVENTS));

    /* No people, no change: three pads fill players 0,1,2 in plug order. */
    SDL_JoystickID a=attach(),b=attach(),c=attach();events();
    input_map_init_defaults();input_local_configure(1,"1,0","0,2");
    gamepad_init_players(INPUT_MAX_PLAYERS);events();
    CHECK(owner(a)==0&&owner(b)==1&&owner(c)==2);
    CHECK(input_local_players()==1&&!input_player_connected(1)&&input_player_connected(0));
    stop();

    /* Ranks "1,0": person 0 gets the second pad, person 1 the first; the third
     * pad goes to nobody (persons 2..5 never get one). */
    start("1,0",INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    CHECK(owner(a)==1&&owner(b)==0&&owner(c)==-1);
    CHECK(!gamepad_player_connected(2)&&!gamepad_player_connected(3));
    /* Both are human whatever happens to their pads; 2..5 never. */
    CHECK(input_player_connected(0)&&input_player_connected(1));
    for(int p=2;p<INPUT_MAX_PLAYERS;++p)CHECK(!input_player_connected(p));
    /* Person 1's pad leaves: the spare pad (c) takes its place at once. */
    detach(a);events();
    CHECK(owner(c)==1&&owner(b)==0);
    /* No spare left: person 1 is empty but still human; a pad that arrives (or
     * comes back, as a new device) goes to the first eligible person without one. */
    detach(c);events();
    CHECK(!gamepad_player_connected(1)&&input_player_connected(1)&&owner(b)==0);
    SDL_JoystickID f=attach();events();
    CHECK(owner(f)==1&&owner(b)==0);
    detach(f);events();stop();

    /* Ranks "-,0": person 0 has no fixed pad, person 1 names the first pad. With
     * only the second pad present at start (rank 0 = b after a left)... */
    start("-,0",INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    CHECK(owner(b)==1);                  /* the only pad is rank 0: person 1's */
    SDL_JoystickID d=attach();events();
    CHECK(owner(d)==0&&owner(b)==1);     /* arrives later: first eligible without one */
    stop();

    /* A pad never goes to a person whose named pad is present: both name rank 0. */
    start("0,0",INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    CHECK(owner(b)==0&&owner(d)==-1);    /* person 1's named pad (b) is held by person 0 */
    CHECK(!gamepad_player_connected(1));
    /* ...until that named pad is gone: then person 1 is free to take a pad. */
    detach(b);events();
    CHECK(owner(d)==0);                  /* d fills the freed person 0 (first eligible) */
    stop();

    /* Person 1 on the keyboard only: pads go to person 0 alone. */
    start("1,0",INPUT_DEV_BOTH,INPUT_DEV_KEYBOARD);
    CHECK(owner(d)==0);
    SDL_JoystickID e=attach();events();
    CHECK(owner(e)==-1&&!gamepad_player_connected(1));
    CHECK(input_player_connected(1));    /* the keyboard person is human */
    stop();

    /* Person 0 on the keyboard, person 1 on the gamepad: either way round. */
    start("-,-",INPUT_DEV_KEYBOARD,INPUT_DEV_GAMEPAD);
    CHECK(owner(d)==1);
    stop();

    /* Device NONE is not human, and gets no pad. */
    start("-,-",INPUT_DEV_BOTH,INPUT_DEV_NONE);
    CHECK(owner(d)==0&&!input_player_connected(1)&&!gamepad_player_connected(1));
    stop();

    /* Ports / ranks parse: defaults for fields that are missing or "-". */
    input_local_configure(2,"1","2,x");
    CHECK(input_local_pad_rank(0)==1&&input_local_pad_rank(1)==-1);
    CHECK(input_local_port(0)==2&&input_local_port(1)==1);
    input_local_configure(2,"-,3","0,2");
    CHECK(input_local_pad_rank(0)==-1&&input_local_pad_rank(1)==3&&input_local_port(1)==2);
    input_local_configure(1,NULL,NULL);
    CHECK(input_local_players()==1&&input_local_port(0)==0&&input_local_port(1)==1);

    /* ---- four people ---------------------------------------------------------- */
    fresh(5);
    SDL_JoystickID *p=fresh_pads;

    /* Ranks "3,2,1,0": person i has the pad of rank 3-i; the fifth pad (rank 4)
     * goes to nobody. */
    start4(4,"3,2,1,0",INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    CHECK(owner(p[0])==3&&owner(p[1])==2&&owner(p[2])==1&&owner(p[3])==0&&owner(p[4])==-1);
    for(int q=0;q<4;++q)CHECK(input_player_connected(q));
    CHECK(!input_player_connected(4)&&!input_player_connected(5));
    CHECK(!gamepad_player_connected(4)&&!gamepad_player_connected(5));
    /* Person 2's pad leaves: the spare (rank 4 = p[4]) takes its place at once;
     * nobody else moves. */
    detach(p[1]);events();
    CHECK(owner(p[4])==2&&owner(p[0])==3&&owner(p[2])==1&&owner(p[3])==0);
    /* No spare left: person 2 is empty but human. A pad that arrives (or comes
     * back as a new device) goes to the person without one -- the same person. */
    detach(p[4]);events();
    CHECK(!gamepad_player_connected(2)&&input_player_connected(2));
    CHECK(owner(p[0])==3&&owner(p[2])==1&&owner(p[3])==0);
    SDL_JoystickID back=attach();events();
    CHECK(owner(back)==2&&owner(p[0])==3&&owner(p[2])==1&&owner(p[3])==0);
    /* Two leave: the first pad back fills the lower-numbered empty person. */
    detach(p[0]);detach(p[3]);events();
    CHECK(!gamepad_player_connected(3)&&!gamepad_player_connected(0));
    SDL_JoystickID back2=attach();events();
    CHECK(owner(back2)==0);
    stop();

    /* No fixed ranks: pads fill the persons in plug order (device order at start). */
    fresh(4);
    start4(4,NULL,INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    for(int q=0;q<4;++q)CHECK(owner(p[q])==q);
    stop();

    /* One person names rank 0, the others none: the named pad is theirs, and
     * leftovers fill the rest in order. */
    start4(4,"-,-,0,-",INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    CHECK(owner(p[0])==2&&owner(p[1])==0&&owner(p[2])==1&&owner(p[3])==3);
    stop();

    /* Keyboard mixes: persons 0 and 1 on the keyboard, 2 and 3 on pads: the two
     * pads go to 2 and 3, and the keyboard people are human with no pad. */
    start4(4,NULL,INPUT_DEV_KEYBOARD,INPUT_DEV_KEYBOARD,INPUT_DEV_GAMEPAD,INPUT_DEV_GAMEPAD);
    CHECK(owner(p[0])==2&&owner(p[1])==3&&owner(p[2])==-1&&owner(p[3])==-1);
    CHECK(!gamepad_player_connected(0)&&!gamepad_player_connected(1));
    for(int q=0;q<4;++q)CHECK(input_player_connected(q));
    /* A pad that arrives later goes to nobody: every pad person has one. */
    SDL_JoystickID late=attach();events();
    CHECK(owner(late)==-1);
    stop();

    /* Keyboard + pad (BOTH) for person 0 and a NONE in the middle: pads skip
     * the NONE person and it is not human. */
    start4(4,NULL,INPUT_DEV_BOTH,INPUT_DEV_NONE,INPUT_DEV_GAMEPAD,INPUT_DEV_GAMEPAD);
    CHECK(owner(p[0])==0&&owner(p[1])==2&&owner(p[2])==3&&owner(p[3])==-1);
    CHECK(!input_player_connected(1)&&!gamepad_player_connected(1));
    stop();

    /* Three people: the fourth input map is not a person. */
    start4(3,NULL,INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH,INPUT_DEV_BOTH);
    CHECK(owner(p[0])==0&&owner(p[1])==1&&owner(p[2])==2&&owner(p[3])==-1);
    CHECK(input_player_connected(2)&&!input_player_connected(3));
    stop();

    /* Ports and people: defaults, clamping, bad fields, duplicates. */
    input_local_configure(4,NULL,NULL);
    CHECK(input_local_players()==4);
    for(int q=0;q<4;++q)CHECK(input_local_port(q)==q&&input_local_pad_rank(q)==-1);
    input_local_configure(4,"1,0,-,2","0,2,1,3");
    CHECK(input_local_port(0)==0&&input_local_port(1)==2&&input_local_port(2)==1&&input_local_port(3)==3);
    CHECK(input_local_pad_rank(0)==1&&input_local_pad_rank(1)==0&&input_local_pad_rank(2)==-1&&input_local_pad_rank(3)==2);
    input_local_configure(9,NULL,NULL);CHECK(input_local_players()==4);
    input_local_configure(3,NULL,NULL);CHECK(input_local_players()==3);
    input_local_configure(0,NULL,NULL);CHECK(input_local_players()==1);
    input_local_configure(-2,NULL,NULL);CHECK(input_local_players()==1);
    /* A field that is not 0..11 takes its own default (here the person's number)... */
    input_local_configure(4,NULL,"0,x,99,3");
    CHECK(input_local_port(0)==0&&input_local_port(1)==1&&input_local_port(2)==2&&input_local_port(3)==3);
    /* ...and a list that seats one logical player twice is refused: all defaults. */
    input_local_configure(4,NULL,"5,1,5,3");
    CHECK(input_local_port(0)==0&&input_local_port(1)==1&&input_local_port(2)==2&&input_local_port(3)==3);
    input_local_configure(2,NULL,"1,1");
    CHECK(input_local_port(0)==0&&input_local_port(1)==1);
    /* A repeat among people who are not there does not matter. */
    input_local_configure(2,NULL,"4,6,6,6");
    CHECK(input_local_port(0)==4&&input_local_port(1)==6);
    input_local_configure(1,NULL,NULL);
    CHECK(input_local_players()==1&&input_local_port(0)==0);

    SDL_Quit();
    puts("local_pads_test: ok");
    return 0;
}
