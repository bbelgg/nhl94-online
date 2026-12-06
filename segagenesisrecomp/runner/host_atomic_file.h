#ifndef GENESIS_HOST_ATOMIC_FILE_H
#define GENESIS_HOST_ATOMIC_FILE_H
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
/* UTF-8 path; exclusive same-directory temporary, commit then atomic replace.
 * Failure preserves the prior destination. Concurrent independent writers
 * have disjoint temporaries. NULL data is permitted only for zero bytes. */
int genesis_atomic_file_store(const char *, const void *, size_t);
/* fsync(fd), except in the browser: Emscripten's fsync is an ASYNC import
 * (on an IDBFS mount it runs syncfs and unwinds the caller through Asyncify),
 * which would tear the host loop's coroutine. There it only asks the page to
 * persist (Module.nhl94Persist, a non-blocking FS.syncfs) and returns 0. */
int genesis_host_fsync(int fd);
#ifdef __cplusplus
}
#endif
#endif
