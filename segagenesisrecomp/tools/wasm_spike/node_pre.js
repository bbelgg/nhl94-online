// Pass the probe/runner environment through to getenv() under Node.
Module.preRun = (Module.preRun || []).concat([() => {
  if (typeof process === 'undefined') return;
  for (const k of Object.keys(process.env))
    if (/^(GENESIS_|SDL_|RNET_|NHL94_)/.test(k)) ENV[k] = process.env[k];
}]);
// Node has no browser globals; the SDL2 port's JS touches a few even when no
// window is created (GENESIS_WASM_HEADLESS). Minimal stand-ins.
if (typeof process !== 'undefined' && typeof globalThis.screen === 'undefined')
  globalThis.screen = { width: 1920, height: 1080, availWidth: 1920, availHeight: 1080 };
