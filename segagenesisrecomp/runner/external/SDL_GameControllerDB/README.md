# SDL_GameControllerDB

Community controller mappings for SDL2, unmodified.

- Source: <https://github.com/mdqinc/SDL_GameControllerDB>
- Pinned commit: `7593c5fe37f730b9a0dba7f60e1cb2d22ee6e4de` (2026-12-03)
- License: zlib (`LICENSE`)

Releases ship `gamecontrollerdb.txt` next to the game executable.
`runner/gamepad.c` loads it at startup (native builds only), so pads whose
GUID SDL's built-in table lacks on that OS still get their real layout.
Pads missing from both get a generic positional mapping instead.

To update: download `gamecontrollerdb.txt` and `LICENSE` from a newer commit
and change the commit above.
