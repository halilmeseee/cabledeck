/*
 * ud_gl.c: turns the compositor's DMA-BUF images into NV12 (Linux).
 *
 * A screen cast in shared memory makes the compositor read every image back itself, on its main
 * thread: ~12 ms at 2800x1752, which also slows down the whole desktop. With a DMA-BUF it only draws,
 * and the conversion and the read-back happen here, on the same GPU: a shader packs NV12 into an RGBA
 * target (2.7 times less data than the RGB image), which is copied into a pixel buffer object.
 *
 * When the encoder runs on that GPU as well (VA-API), the shaders draw straight into its input
 * surfaces instead: no pixel ever leaves video memory.
 *
 * Import, release and read are called on one thread; the context stays current there.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <wayland-client.h>

#include "ud_gl.h"

struct UdGl {
    struct wl_display *wl;
    EGLDisplay dpy;
    EGLContext ctx;
    PFNEGLCREATEIMAGEKHRPROC create_image;
    PFNEGLDESTROYIMAGEKHRPROC destroy_image;
    PFNGLEGLIMAGETARGETTEXTURE2DOESPROC image_target;
    PFNEGLQUERYDMABUFMODIFIERSEXTPROC query_modifiers;
    GLuint program, vao, target, fbo, pbo[UD_GL_SLOTS];
    int width, height, stride;
    int mapped[UD_GL_SLOTS];
    /* Encoder surfaces: a luma and a chroma render target per slot. */
    int surfaces;
    UdGlImage plane[UD_GL_SLOTS][2];
    GLuint plane_fbo[UD_GL_SLOTS][2];
    GLuint draw_y, draw_uv, diff, query;
};

static const char *VERTEX =
    "#version 300 es\n"
    "void main() { vec2 p = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0);\n"
    "  gl_Position = vec4(p, 0.0, 1.0); }\n";

/* BT.709, limited range. */
static const char *CONVERT =
    "#version 300 es\n"
    "precision highp float; precision highp int; precision highp sampler2D;\n"
    "uniform sampler2D img; uniform ivec2 size;\n"
    "out vec4 o;\n"
    "vec3 at(ivec2 p) { return texelFetch(img, min(p, size - 1), 0).rgb; }\n"
    "float luma(ivec2 p) { return dot(at(p), vec3(0.18259, 0.61423, 0.06201)) + 0.06275; }\n"
    "vec2 chroma(ivec2 p) {\n"
    "  vec3 c = (at(p) + at(p + ivec2(1, 0)) + at(p + ivec2(0, 1)) + at(p + ivec2(1, 1))) * 0.25;\n"
    "  return vec2(dot(c, vec3(-0.10064, -0.33857, 0.43922)), dot(c, vec3(0.43922, -0.39894, -0.04027))) + 0.50196; }\n";

/* Each output texel holds four bytes of the NV12 image: rows 0..h are luma, the h/2 rows after them
 * interleaved chroma. */
static const char *PACK =
    "void main() {\n"
    "  ivec2 p = ivec2(gl_FragCoord.xy); int x = p.x * 4;\n"
    "  if (p.y < size.y) o = vec4(luma(ivec2(x, p.y)), luma(ivec2(x + 1, p.y)), luma(ivec2(x + 2, p.y)), luma(ivec2(x + 3, p.y)));\n"
    "  else { int y = (p.y - size.y) * 2; o = vec4(chroma(ivec2(x, y)), chroma(ivec2(x + 2, y))); }\n"
    "}\n";

static const char *DRAW_Y = "void main() { o = vec4(luma(ivec2(gl_FragCoord.xy))); }\n";
static const char *DRAW_UV = "void main() { o = vec4(chroma(ivec2(gl_FragCoord.xy) * 2), 0.0, 1.0); }\n";

/* Keeps a fragment (a 4x1 block of luma, 2x1 of chroma, laid out as in PACK) only where a and b differ. */
static const char *DIFF =
    "#version 300 es\n"
    "precision highp float; precision highp int; precision highp sampler2D;\n"
    "uniform sampler2D ay, auv, by, buv; uniform ivec2 size;\n"
    "out vec4 o;\n"
    "void main() {\n"
    "  ivec2 p = ivec2(gl_FragCoord.xy); bool same = true;\n"
    "  if (p.y < size.y) for (int i = 0; i < 4; i++) { ivec2 q = min(ivec2(p.x * 4 + i, p.y), size - 1); same = same && texelFetch(ay, q, 0).r == texelFetch(by, q, 0).r; }\n"
    "  else for (int i = 0; i < 2; i++) { ivec2 q = min(ivec2(p.x * 2 + i, p.y - size.y), size / 2 - 1); same = same && texelFetch(auv, q, 0).rg == texelFetch(buv, q, 0).rg; }\n"
    "  if (same) discard;\n"
    "  o = vec4(1.0);\n"
    "}\n";

static GLuint shader(GLenum kind, const char *head, const char *source, char *err, int errlen)
{
    GLint ok = 0;
    GLuint s = glCreateShader(kind);
    glShaderSource(s, 2, (const char *[]){head, source}, NULL);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok)
        glGetShaderInfoLog(s, errlen, NULL, err);
    return ok ? s : 0;
}

/* The program is left in use, with `size` set. */
static GLuint program(const char *head, const char *source, int width, int height, char *err, int errlen)
{
    GLuint p, vs, fs;
    GLint ok = 0;

    if (!(vs = shader(GL_VERTEX_SHADER, "", VERTEX, err, errlen)) || !(fs = shader(GL_FRAGMENT_SHADER, head, source, err, errlen)))
        return 0;
    p = glCreateProgram();
    glAttachShader(p, vs);
    glAttachShader(p, fs);
    glLinkProgram(p);
    glDeleteShader(vs);
    glDeleteShader(fs);
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) {
        glGetProgramInfoLog(p, errlen, NULL, err);
        glDeleteProgram(p);
        return 0;
    }
    glUseProgram(p);
    glUniform2i(glGetUniformLocation(p, "size"), width, height);
    return p;
}

void ud_gl_close(UdGl *g)
{
    if (!g)
        return;
    if (g->ctx != EGL_NO_CONTEXT) {
        eglDestroyContext(g->dpy, g->ctx); /* frees its objects */
    }
    if (g->dpy != EGL_NO_DISPLAY)
        eglTerminate(g->dpy);
    if (g->wl)
        wl_display_disconnect(g->wl);
    free(g);
}

void ud_gl_detach(UdGl *g)
{
    eglMakeCurrent(g->dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
}

UdGl *ud_gl_open(char *err, int errlen)
{
    static const EGLint config_attrs[] = {EGL_SURFACE_TYPE, 0, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_NONE};
    static const EGLint context_attrs[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE};
    UdGl *g = calloc(1, sizeof *g);
    const char *what = "out of memory", *ext;
    EGLConfig config = NULL;
    EGLint n = 0;

    if (!g)
        goto fail;
    g->dpy = EGL_NO_DISPLAY;
    g->ctx = EGL_NO_CONTEXT;
    /* The Wayland platform picks the GPU the compositor draws with. */
    what = "Wayland display";
    if (!(g->wl = wl_display_connect(NULL)))
        goto fail;
    what = "EGL display";
    g->dpy = eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, g->wl, NULL);
    if (g->dpy == EGL_NO_DISPLAY || !eglInitialize(g->dpy, NULL, NULL))
        goto fail;
    what = "EGL DMA-BUF import";
    ext = eglQueryString(g->dpy, EGL_EXTENSIONS);
    if (!ext || !strstr(ext, "EGL_EXT_image_dma_buf_import_modifiers") || !strstr(ext, "EGL_KHR_surfaceless_context"))
        goto fail;
    g->create_image = (PFNEGLCREATEIMAGEKHRPROC)eglGetProcAddress("eglCreateImageKHR");
    g->destroy_image = (PFNEGLDESTROYIMAGEKHRPROC)eglGetProcAddress("eglDestroyImageKHR");
    g->image_target = (PFNGLEGLIMAGETARGETTEXTURE2DOESPROC)eglGetProcAddress("glEGLImageTargetTexture2DOES");
    g->query_modifiers = (PFNEGLQUERYDMABUFMODIFIERSEXTPROC)eglGetProcAddress("eglQueryDmaBufModifiersEXT");
    if (!g->create_image || !g->destroy_image || !g->image_target || !g->query_modifiers)
        goto fail;
    what = "EGL context";
    eglBindAPI(EGL_OPENGL_ES_API);
    if (!eglChooseConfig(g->dpy, config_attrs, &config, 1, &n) || n < 1)
        goto fail;
    if ((g->ctx = eglCreateContext(g->dpy, config, EGL_NO_CONTEXT, context_attrs)) == EGL_NO_CONTEXT)
        goto fail;
    return g;

fail:
    snprintf(err, (size_t)errlen, "%s", what);
    ud_gl_close(g);
    return NULL;
}

int ud_gl_modifiers(UdGl *g, uint32_t fourcc, uint64_t *out, int max)
{
    EGLuint64KHR mods[64];
    EGLBoolean external[64];
    EGLint n = 0;
    int count = 0;

    if (!g->query_modifiers(g->dpy, (EGLint)fourcc, 64, mods, external, &n))
        return 0;
    for (int i = 0; i < n && count < max; i++)
        if (!external[i])
            out[count++] = mods[i];
    return count;
}

static int setup(UdGl *g, int width, int height, char *err, int errlen)
{
    /* The packed target is a quarter as wide; its rows are the NV12 rows. */
    int w4 = (width + 3) / 4, rows = height + height / 2;

    if (!eglMakeCurrent(g->dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, g->ctx)) {
        snprintf(err, (size_t)errlen, "eglMakeCurrent");
        return -1;
    }
    if (g->program && g->width == width && g->height == height)
        return 0;
    if (g->program) { /* the buffers of the old size may still be in use */
        snprintf(err, (size_t)errlen, "the screen changed its size");
        return -1;
    }
    if (!(g->program = program(CONVERT, PACK, width, height, err, errlen)))
        return -1;
    glGenVertexArrays(1, &g->vao);
    glGenFramebuffers(1, &g->fbo);
    glGenTextures(1, &g->target);
    glBindTexture(GL_TEXTURE_2D, g->target);
    glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, w4, rows);
    glBindFramebuffer(GL_FRAMEBUFFER, g->fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, g->target, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
        snprintf(err, (size_t)errlen, "GL framebuffer");
        return -1;
    }
    glGenBuffers(UD_GL_SLOTS, g->pbo);
    for (int i = 0; i < UD_GL_SLOTS; i++) {
        glBindBuffer(GL_PIXEL_PACK_BUFFER, g->pbo[i]);
        glBufferData(GL_PIXEL_PACK_BUFFER, (GLsizeiptr)w4 * 4 * rows, NULL, GL_STREAM_READ);
    }
    glBindVertexArray(g->vao);
    glDisable(GL_BLEND);
    glDisable(GL_DITHER);
    g->width = width;
    g->height = height;
    g->stride = w4 * 4;
    return 0;
}

static int import(UdGl *g, const UdDmaBuf *b, UdGlImage *out, char *err, int errlen)
{
    static const EGLint FD[] = {EGL_DMA_BUF_PLANE0_FD_EXT, EGL_DMA_BUF_PLANE1_FD_EXT, EGL_DMA_BUF_PLANE2_FD_EXT, EGL_DMA_BUF_PLANE3_FD_EXT};
    static const EGLint OFFSET[] = {EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGL_DMA_BUF_PLANE1_OFFSET_EXT, EGL_DMA_BUF_PLANE2_OFFSET_EXT, EGL_DMA_BUF_PLANE3_OFFSET_EXT};
    static const EGLint PITCH[] = {EGL_DMA_BUF_PLANE0_PITCH_EXT, EGL_DMA_BUF_PLANE1_PITCH_EXT, EGL_DMA_BUF_PLANE2_PITCH_EXT, EGL_DMA_BUF_PLANE3_PITCH_EXT};
    static const EGLint LO[] = {EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT};
    static const EGLint HI[] = {EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT};
    EGLint a[64];
    int n = 0;
    EGLImageKHR image;

    a[n++] = EGL_WIDTH, a[n++] = b->width;
    a[n++] = EGL_HEIGHT, a[n++] = b->height;
    a[n++] = EGL_LINUX_DRM_FOURCC_EXT, a[n++] = (EGLint)b->fourcc;
    for (int i = 0; i < b->planes && i < 4; i++) {
        a[n++] = FD[i], a[n++] = b->fd[i];
        a[n++] = OFFSET[i], a[n++] = b->offset[i];
        a[n++] = PITCH[i], a[n++] = b->stride[i];
        a[n++] = LO[i], a[n++] = (EGLint)(b->modifier & 0xFFFFFFFF);
        a[n++] = HI[i], a[n++] = (EGLint)(b->modifier >> 32);
    }
    a[n] = EGL_NONE;
    image = g->create_image(g->dpy, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, a);
    if (image == EGL_NO_IMAGE_KHR) {
        snprintf(err, (size_t)errlen, "DMA-BUF import (EGL error 0x%x)", eglGetError());
        return -1;
    }
    glGenTextures(1, &out->texture);
    glBindTexture(GL_TEXTURE_2D, out->texture);
    g->image_target(GL_TEXTURE_2D, (GLeglImageOES)image);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    out->image = image;
    if (glGetError() != GL_NO_ERROR) {
        snprintf(err, (size_t)errlen, "DMA-BUF texture");
        ud_gl_release(g, out);
        return -1;
    }
    return 0;
}

int ud_gl_import(UdGl *g, const UdDmaBuf *b, UdGlImage *out, char *err, int errlen)
{
    return setup(g, b->width & ~1, b->height & ~1, err, errlen) < 0 ? -1 : import(g, b, out, err, errlen);
}

void ud_gl_release(UdGl *g, UdGlImage *image)
{
    if (image->texture)
        glDeleteTextures(1, &image->texture);
    if (image->image)
        g->destroy_image(g->dpy, image->image);
    memset(image, 0, sizeof *image);
}

const uint8_t *ud_gl_read_nv12(UdGl *g, const UdGlImage *image, int slot, int *stride, char *err, int errlen)
{
    const void *p;
    int w4 = g->stride / 4, rows = g->height + g->height / 2;

    glBindBuffer(GL_PIXEL_PACK_BUFFER, g->pbo[slot]);
    if (g->mapped[slot])
        glUnmapBuffer(GL_PIXEL_PACK_BUFFER);
    g->mapped[slot] = 0;
    glBindFramebuffer(GL_FRAMEBUFFER, g->fbo);
    glUseProgram(g->program);
    glViewport(0, 0, w4, rows);
    glBindTexture(GL_TEXTURE_2D, image->texture);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    glReadPixels(0, 0, w4, rows, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    /* Mapping waits for the GPU. */
    p = glMapBufferRange(GL_PIXEL_PACK_BUFFER, 0, (GLsizeiptr)g->stride * rows, GL_MAP_READ_BIT);
    if (!p) {
        snprintf(err, (size_t)errlen, "GL read-back (error 0x%x)", glGetError());
        return NULL;
    }
    g->mapped[slot] = 1;
    *stride = g->stride;
    return p;
}

static void drop_surfaces(UdGl *g)
{
    for (int i = 0; i < UD_GL_SLOTS; i++) {
        glDeleteFramebuffers(2, g->plane_fbo[i]);
        ud_gl_release(g, &g->plane[i][0]);
        ud_gl_release(g, &g->plane[i][1]);
    }
    memset(g->plane_fbo, 0, sizeof g->plane_fbo);
    g->surfaces = 0;
}

static int import_plane(UdGl *g, const UdPlane *p, int width, int height, UdGlImage *image, GLuint fbo, char *err, int errlen)
{
    UdDmaBuf b = {.width = width, .height = height, .planes = 1, .fourcc = p->fourcc, .modifier = p->modifier,
                  .fd = {p->fd}, .offset = {p->offset}, .stride = {p->stride}};

    if (import(g, &b, image, err, errlen) < 0)
        return -1;
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, image->texture, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
        snprintf(err, (size_t)errlen, "encoder surface is not a render target");
        return -1;
    }
    return 0;
}

int ud_gl_set_surfaces(UdGl *g, const UdSurface *surfaces, char *err, int errlen)
{
    if (!g->program) {
        snprintf(err, (size_t)errlen, "no image yet");
        return -1;
    }
    drop_surfaces(g);
    if (!surfaces)
        return 0;
    if (!g->diff) {
        static const char *SAMPLERS[] = {"ay", "auv", "by", "buv"};
        if (!(g->draw_y = program(CONVERT, DRAW_Y, g->width, g->height, err, errlen)) ||
            !(g->draw_uv = program(CONVERT, DRAW_UV, g->width, g->height, err, errlen)) ||
            !(g->diff = program("", DIFF, g->width, g->height, err, errlen)))
            return -1;
        for (int i = 0; i < 4; i++)
            glUniform1i(glGetUniformLocation(g->diff, SAMPLERS[i]), i);
        glGenQueries(1, &g->query);
    }
    for (int i = 0; i < UD_GL_SLOTS; i++) {
        glGenFramebuffers(2, g->plane_fbo[i]);
        if (import_plane(g, &surfaces[i].y, g->width, g->height, &g->plane[i][0], g->plane_fbo[i][0], err, errlen) < 0 ||
            import_plane(g, &surfaces[i].uv, g->width / 2, g->height / 2, &g->plane[i][1], g->plane_fbo[i][1], err, errlen) < 0) {
            drop_surfaces(g);
            return -1;
        }
    }
    g->surfaces = 1;
    return 0;
}

int ud_gl_draw(UdGl *g, const UdGlImage *image, int slot, char *err, int errlen)
{
    glBindTexture(GL_TEXTURE_2D, image->texture);
    for (int i = 0; i < 2; i++) {
        glBindFramebuffer(GL_FRAMEBUFFER, g->plane_fbo[slot][i]);
        glUseProgram(i ? g->draw_uv : g->draw_y);
        glViewport(0, 0, g->width >> i, g->height >> i);
        glDrawArrays(GL_TRIANGLES, 0, 3);
    }
    /* Not every driver makes the encoder wait for a drawing that is still going on. */
    glFinish();
    if (glGetError() != GL_NO_ERROR) {
        snprintf(err, (size_t)errlen, "drawing into the encoder's surface");
        return -1;
    }
    return 0;
}

int ud_gl_same(UdGl *g, int slot_a, int slot_b)
{
    GLuint differs = 1;

    for (int i = 0; i < 4; i++) {
        glActiveTexture(GL_TEXTURE0 + (GLenum)i);
        glBindTexture(GL_TEXTURE_2D, g->plane[i < 2 ? slot_a : slot_b][i & 1].texture);
    }
    glActiveTexture(GL_TEXTURE0);
    glBindFramebuffer(GL_FRAMEBUFFER, g->fbo);
    glUseProgram(g->diff);
    glViewport(0, 0, g->stride / 4, g->height + g->height / 2);
    glBeginQuery(GL_ANY_SAMPLES_PASSED, g->query);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    glEndQuery(GL_ANY_SAMPLES_PASSED);
    glGetQueryObjectuiv(g->query, GL_QUERY_RESULT, &differs);
    return !differs;
}
