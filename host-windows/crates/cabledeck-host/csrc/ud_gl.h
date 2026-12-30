/* DMA-BUF images to NV12, in system memory or in an encoder's surfaces; see ud_gl.c. */
#ifndef UD_GL_H
#define UD_GL_H

#include <stdint.h>

#include "ud_surface.h"

typedef struct UdGl UdGl;

typedef struct UdDmaBuf {
    int width, height, planes;
    uint32_t fourcc;
    uint64_t modifier;
    int fd[4], offset[4], stride[4];
} UdDmaBuf;

typedef struct UdGlImage {
    void *image; /* EGLImageKHR */
    unsigned texture;
} UdGlImage;

#define UD_GL_SLOTS UD_SURFACES

/* On the compositor's GPU. NULL: not possible here (reason in `err`). */
UdGl *ud_gl_open(char *err, int errlen);
void ud_gl_close(UdGl *g);
/* Layouts of `fourcc` this GPU can read; returns how many. */
int ud_gl_modifiers(UdGl *g, uint32_t fourcc, uint64_t *out, int max);
/* The image keeps its own reference to the buffers; the file descriptors stay the caller's. */
int ud_gl_import(UdGl *g, const UdDmaBuf *b, UdGlImage *out, char *err, int errlen);
void ud_gl_release(UdGl *g, UdGlImage *image);
/* NV12 of `image`: luma rows, then height / 2 chroma rows with the same stride. Readable on any thread
 * until the next call for the same `slot`; NULL on failure. */
const uint8_t *ud_gl_read_nv12(UdGl *g, const UdGlImage *image, int slot, int *stride, char *err, int errlen);
/* The surfaces ud_gl_draw writes to, one per slot (NULL: forget them). After the first import. */
int ud_gl_set_surfaces(UdGl *g, const UdSurface *surfaces, char *err, int errlen);
/* Converts `image` into the surface of `slot`; done when it returns. */
int ud_gl_draw(UdGl *g, const UdGlImage *image, int slot, char *err, int errlen);
/* Whether two surfaces hold the same picture (compared on the GPU). */
int ud_gl_same(UdGl *g, int slot_a, int slot_b);
/* Lets go of the calling thread, so that ud_gl_close may run on another one. */
void ud_gl_detach(UdGl *g);

#endif
