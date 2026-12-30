/*
 * ud_awake.c: keeps an NVIDIA GPU awake while frames are encoded.
 *
 * The Linux driver does not count NVENC as load: some 20 s into a session it drops the GPU to its idle
 * clocks (P8) although the encoder is half busy, and encoding a 2800x1752 frame then takes 15 ms
 * instead of 5, too long for 120 fps. Fixed clocks need root. Clearing a little video memory per
 * frame is load the driver does count: it settles at P4. Measured on an RTX 4060 Laptop: 16 MB per
 * frame change nothing, 64 MB are enough, 128 MB are no better. A still screen sends no frames, so
 * the GPU still goes to sleep.
 *
 * CUDA is loaded at run time, as FFmpeg does: no build or package dependency.
 */
#include <dlfcn.h>
#include <stddef.h>
#include <stdlib.h>

#include "ud_awake.h"

#define UD_AWAKE_BYTES ((size_t)64 << 20)
#define UD_CU_CTX_SCHED_BLOCKING_SYNC 4

struct UdAwake {
    void *lib, *ctx;
    unsigned long long memory; /* CUdeviceptr */
    int (*push)(void *);
    int (*pop)(void **);
    int (*set)(unsigned long long, unsigned char, size_t, void *);
    int (*query)(void *);
    int (*destroy)(void *);
};

UdAwake *ud_awake_open(void)
{
    UdAwake *a = calloc(1, sizeof *a);
    void *popped;
    int (*init)(unsigned), (*create)(void **, unsigned, int), (*alloc)(unsigned long long *, size_t);

    if (!a)
        return NULL;
    if (!(a->lib = dlopen("libcuda.so.1", RTLD_NOW)))
        goto fail;
    *(void **)&init = dlsym(a->lib, "cuInit");
    *(void **)&create = dlsym(a->lib, "cuCtxCreate_v2");
    *(void **)&alloc = dlsym(a->lib, "cuMemAlloc_v2");
    *(void **)&a->push = dlsym(a->lib, "cuCtxPushCurrent_v2");
    *(void **)&a->pop = dlsym(a->lib, "cuCtxPopCurrent_v2");
    *(void **)&a->set = dlsym(a->lib, "cuMemsetD8Async");
    *(void **)&a->query = dlsym(a->lib, "cuStreamQuery");
    *(void **)&a->destroy = dlsym(a->lib, "cuCtxDestroy_v2");
    if (!init || !create || !alloc || !a->push || !a->pop || !a->set || !a->query || !a->destroy)
        goto fail;
    if (init(0) != 0 || create(&a->ctx, UD_CU_CTX_SCHED_BLOCKING_SYNC, 0) != 0)
        goto fail;
    if (alloc(&a->memory, UD_AWAKE_BYTES) != 0)
        goto fail;
    a->pop(&popped); /* creating it made it current */
    return a;

fail:
    ud_awake_close(a);
    return NULL;
}

void ud_awake_kick(UdAwake *a)
{
    void *popped;

    if (!a || a->push(a->ctx) != 0)
        return;
    if (a->query(NULL) == 0) /* never let work pile up on a busy GPU */
        a->set(a->memory, 0, UD_AWAKE_BYTES, NULL);
    a->pop(&popped);
}

void ud_awake_close(UdAwake *a)
{
    if (!a)
        return;
    if (a->ctx)
        a->destroy(a->ctx); /* frees the memory, too */
    if (a->lib)
        dlclose(a->lib);
    free(a);
}
