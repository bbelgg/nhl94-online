// fiber_wasm_asym.js -- JS half of the asymmetric Asyncify game fiber
// (runner/fiber_compat_wasm_asym.inc). W0a spike.
//
// gfib_resume is a PLAIN import: the scheduler calls it like any function and
// its own wasm frames are never unwound. Inside, JS switches the shadow stack
// to the game fiber's, rewinds (or first-calls) the export gfib_entry, and
// when that export returns because the game unwound in gfib_yield, stops the
// unwind and switches the shadow stack back.
//
// gfib_yield is the ONLY async import: Binaryen instruments exactly the
// functions that can reach it (plus, by default, indirect-call sites).
// Emscripten's own Asyncify JS state is not used (Asyncify.state stays
// Normal), so its export wrappers' maybeStopUnwind never fires.
addToLibrary({
  $gfibState: { rewinding: 0 },

  gfib_resume__deps: ['$gfibState', '$stackSave', '$stackRestore',
                      'emscripten_stack_get_base', 'emscripten_stack_get_end',
                      'emscripten_stack_set_limits'],
  gfib_resume: (adata, spSlot, first, lo, top, fib) => {
    var mainSP = stackSave();
    var mainBase = _emscripten_stack_get_base(), mainEnd = _emscripten_stack_get_end();
    _emscripten_stack_set_limits(top, lo);
    stackRestore({{{ makeGetValue('spSlot', 0, '*') }}});
    if (!first) {
      gfibState.rewinding = 1;
      _asyncify_start_rewind(adata);
    }
    _gfib_entry(fib);           // returns only when the game unwound in gfib_yield
    _asyncify_stop_unwind();
    _emscripten_stack_set_limits(mainBase, mainEnd);
    stackRestore(mainSP);
  },

  gfib_yield__async: true,
  gfib_yield__deps: ['$gfibState', '$stackSave'],
  gfib_yield: (adata, spSlot) => {
    if (gfibState.rewinding) {   // resumed: the rewind reached the yield point
      gfibState.rewinding = 0;
      _asyncify_stop_rewind();
      return;
    }
    {{{ makeSetValue('spSlot', 0, 'stackSave()', '*') }}};
    _asyncify_start_unwind(adata);
  },
});
