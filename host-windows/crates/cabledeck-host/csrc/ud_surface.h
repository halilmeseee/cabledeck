/* An encoder's NV12 input surface as DMA-BUFs: ud_ffmpeg.c exports it, ud_gl.c draws into it. */
#ifndef UD_SURFACE_H
#define UD_SURFACE_H

#include <stdint.h>

#define UD_SURFACES 3 /* one being drawn, one ready, one with the encoder */

typedef struct UdPlane {
    int fd, offset, stride; /* the descriptor stays the exporter's */
    uint32_t fourcc;
    uint64_t modifier;
} UdPlane;

typedef struct UdSurface {
    UdPlane y, uv;
} UdSurface;

#endif
