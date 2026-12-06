#include "host_atomic_file.h"
#include <recomp_persistence/atomic_file.h>
int genesis_atomic_file_store(const char *path, const void *data, size_t size) {
    return recomp_atomic_file_store(path, data, size);
}

/* Durability point for files the runner writes itself (runtime_evidence.c).
 * On the web Emscripten's fsync is an async import on IDBFS: it unwinds
 * through the caller and tears the host coroutine (docs/WASM_FIBER_SPIKE.md),
 * so the page persists in the background instead. The web build compiles the
 * persistence core with -Dfsync=genesis_host_fsync for the same reason. */
#if defined(__EMSCRIPTEN__)
#include <emscripten.h>
int genesis_host_fsync(int fd)
{
    (void)fd;
    EM_ASM({ if (Module['nhl94Persist']) setTimeout(Module['nhl94Persist'], 0); });
    return 0;
}
#elif defined(_WIN32)
#include <io.h>
int genesis_host_fsync(int fd){return _commit(fd);}
#else
#include <unistd.h>
int genesis_host_fsync(int fd){return fsync(fd);}
#endif
