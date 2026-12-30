/*
 * ud_pipewire.c: thin PipeWire wrapper for cabledeck-host (Linux).
 *
 * Like ud_ffmpeg.c, it keeps the build free of bindgen/libclang: the Rust side sees the small API
 * below and only libpipewire's headers are needed.
 *
 * Video: a consumer for a screen-cast node (KWin or xdg-desktop-portal). The newest image is taken,
 *        older ones that were not taken go straight back to the compositor (latest frame wins).
 *        Images arrive as DMA-BUFs, which ud_gl.c turns into NV12 (fast), or in shared memory, which
 *        the encoder reads in place (every compositor can do that).
 * Audio: 48 kHz float stereo, either from a virtual speaker this process provides (Audio/Sink:
 *        what applications play into it arrives here) or from the monitor of the default sink.
 */
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <drm_fourcc.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <spa/param/buffers.h>
#include <spa/param/video/format-utils.h>

#include "ud_gl.h"

static int64_t now_us(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000 + t.tv_nsec / 1000;
}

static pthread_once_t g_once = PTHREAD_ONCE_INIT;
static void init_once(void)
{
    pw_init(NULL, NULL);
}

/* Waits for a signal until `deadline_us`; returns 0 when time is up. Loop lock held. */
static int wait_until(struct pw_thread_loop *loop, int64_t deadline_us)
{
    struct timespec abs;
    int64_t left = deadline_us - now_us();
    if (left <= 0)
        return 0;
    pw_thread_loop_get_time(loop, &abs, left * 1000);
    pw_thread_loop_timed_wait_full(loop, &abs);
    return 1;
}

/* ------------------------------------------------------------------------ */
/* Video                                                                    */
/* ------------------------------------------------------------------------ */

#define UD_FMT_NV12 0
#define UD_FMT_BGR0 1
#define UD_FMT_RGB0 2

typedef struct UdPwImage {
    const uint8_t *data;
    int stride;
    int64_t pts_us; /* CLOCK_MONOTONIC */
} UdPwImage;

#define UD_MAX_IMAGES 16
/* A DMA-BUF of the stream, as this process's GL sees it. */
typedef struct UdImported {
    struct pw_buffer *buffer; /* NULL: gone; the image waits for release on the reader's thread */
    UdGlImage image;
} UdImported;

typedef struct UdPwVideo {
    struct pw_thread_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook hook;
    int width, height, format; /* 0 until negotiated */
    UdGl *gl;                  /* NULL: shared memory only */
    int dmabuf;                /* what was negotiated */
    uint32_t fourcc;
    uint64_t modifier;
    UdImported imported[UD_MAX_IMAGES];

    /* DMA-BUF: a thread of its own converts images, so that the next one is ready while the encoder
     * still works on the last. One slot is being written, one is ready, one is with the encoder. */
    pthread_t worker;
    int worker_started, quit;
    struct pw_buffer *converting;
    struct pw_buffer *source;     /* the last one converted; kept to convert it again for new targets */
    UdSurface surfaces[UD_SURFACES]; /* request of ud_pwv_set_surfaces... */
    int want_surfaces;            /* ...or system memory */
    int retarget, retarget_ok;    /* request pending / its outcome */
    int to_surfaces;              /* what the slots are now */
    struct {
        const uint8_t *data;
        int stride;
        int64_t pts;
    } slot[UD_GL_SLOTS];
    int ready_slot, held_slot; /* -1: none */
    struct pw_buffer *latest;  /* newest frame, not taken yet */
    struct pw_buffer *held;    /* the frame being encoded / shown; kept for re-encoding */
    int64_t latest_pts, held_pts, source_pts;
    int latest_small;          /* `latest`: see small_damage */
    uint64_t received, superseded;
    int ended;
    char error[256];
} UdPwVideo;

static void give_back(UdPwVideo *v, struct pw_buffer **slot)
{
    if (*slot)
        pw_stream_queue_buffer(v->stream, *slot);
    *slot = NULL;
}

/* Little of the image is reported as changed. (No region at all: unknown.) */
static int small_damage(const UdPwVideo *v, struct spa_buffer *b)
{
    struct spa_meta *m = spa_buffer_find_meta(b, SPA_META_VideoDamage);
    struct spa_meta_region *r;
    uint64_t area = 0;

    if (!m)
        return 0;
    spa_meta_for_each(r, m) {
        if (!spa_meta_region_is_valid(r))
            break;
        area += (uint64_t)r->region.size.width * r->region.size.height;
    }
    return area > 0 && area < (uint64_t)v->width * (uint64_t)v->height / 32;
}

static void video_process(void *data)
{
    UdPwVideo *v = data;
    struct pw_buffer *b;
    int fresh = 0;

    while ((b = pw_stream_dequeue_buffer(v->stream)) != NULL) {
        struct spa_data *d = &b->buffer->datas[0];
        struct spa_meta_header *h = spa_buffer_find_meta_data(b->buffer, SPA_META_Header, sizeof(*h));
        int64_t now = now_us(), pts = h ? h->pts / 1000 : 0;

        /* Empty or corrupted buffers only carry metadata. */
        int usable = d->chunk && !(d->chunk->flags & SPA_CHUNK_FLAG_CORRUPTED) &&
                     !(h && (h->flags & SPA_META_HEADER_FLAG_CORRUPTED)) && v->width > 0;
        if (d->type != SPA_DATA_DmaBuf)
            usable = usable && d->data && d->chunk->size > 0 &&
                     (uint64_t)d->chunk->stride * (uint64_t)v->height <= d->maxsize;
        if (!usable) {
            pw_stream_queue_buffer(v->stream, b);
            continue;
        }
        if (v->latest)
            v->superseded++;
        give_back(v, &v->latest);
        v->latest = b;
        v->latest_small = small_damage(v, b->buffer);
        /* Trust the compositor's time only when it is plausible (same clock, recent). */
        v->latest_pts = (pts > now - 1000000 && pts <= now) ? pts : now;
        v->received++;
        fresh = 1;
    }
    if (fresh)
        pw_thread_loop_signal(v->loop, false);
}

static void video_remove_buffer(void *data, struct pw_buffer *b)
{
    UdPwVideo *v = data;
    if (v->latest == b)
        v->latest = NULL;
    if (v->held == b)
        v->held = NULL;
    if (v->converting == b)
        v->converting = NULL;
    if (v->source == b)
        v->source = NULL;
    for (int i = 0; i < UD_MAX_IMAGES; i++)
        if (v->imported[i].buffer == b)
            v->imported[i].buffer = NULL;
}

static uint32_t fourcc_of(enum spa_video_format format)
{
    switch (format) {
    case SPA_VIDEO_FORMAT_BGRA: return DRM_FORMAT_ARGB8888;
    case SPA_VIDEO_FORMAT_RGBx: return DRM_FORMAT_XBGR8888;
    case SPA_VIDEO_FORMAT_RGBA: return DRM_FORMAT_ABGR8888;
    default: return DRM_FORMAT_XRGB8888;
    }
}

static void video_param_changed(void *data, uint32_t id, const struct spa_pod *param)
{
    UdPwVideo *v = data;
    struct spa_video_info_raw info = {0};
    uint8_t buf[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof buf);
    const struct spa_pod *params[3];

    if (id != SPA_PARAM_Format || !param)
        return;
    if (spa_format_video_raw_parse(param, &info) < 0)
        return;
    v->width = (int)info.size.width;
    v->height = (int)info.size.height;
    v->dmabuf = v->gl && spa_pod_find_prop(param, NULL, SPA_FORMAT_VIDEO_modifier) != NULL;
    v->modifier = info.modifier;
    v->fourcc = fourcc_of(info.format);
    v->format = v->dmabuf ? UD_FMT_NV12
                : (info.format == SPA_VIDEO_FORMAT_RGBx || info.format == SPA_VIDEO_FORMAT_RGBA) ? UD_FMT_RGB0 : UD_FMT_BGR0;

    /* We keep up to two buffers (latest + held), the compositor needs two more to render ahead. */
    params[0] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 3, 8),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(
            v->dmabuf ? 1 << SPA_DATA_DmaBuf : (1 << SPA_DATA_MemFd) | (1 << SPA_DATA_MemPtr)));
    params[1] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
        SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header),
        SPA_PARAM_META_size, SPA_POD_Int(sizeof(struct spa_meta_header)));
    params[2] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
        SPA_PARAM_META_type, SPA_POD_Id(SPA_META_VideoDamage),
        SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(sizeof(struct spa_meta_region) * 16,
            sizeof(struct spa_meta_region), sizeof(struct spa_meta_region) * 64));
    pw_stream_update_params(v->stream, params, 3);
    pw_thread_loop_signal(v->loop, false);
}

static void video_state_changed(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error)
{
    UdPwVideo *v = data;
    if (state == PW_STREAM_STATE_ERROR || (state == PW_STREAM_STATE_UNCONNECTED && old != PW_STREAM_STATE_UNCONNECTED)) {
        v->ended = 1;
        snprintf(v->error, sizeof v->error, "%s", error ? error : "screen-cast stream closed");
        pw_thread_loop_signal(v->loop, false);
    }
}

static const struct pw_stream_events video_events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = video_state_changed,
    .param_changed = video_param_changed,
    .remove_buffer = video_remove_buffer,
    .process = video_process,
};

void ud_pwv_close(UdPwVideo *v)
{
    if (!v)
        return;
    if (v->worker_started) {
        pw_thread_loop_lock(v->loop);
        v->quit = 1;
        pw_thread_loop_signal(v->loop, false);
        pw_thread_loop_unlock(v->loop);
        pthread_join(v->worker, NULL);
    }
    if (v->loop)
        pw_thread_loop_stop(v->loop);
    if (v->stream)
        pw_stream_destroy(v->stream);
    if (v->core)
        pw_core_disconnect(v->core);
    if (v->context)
        pw_context_destroy(v->context);
    if (v->loop)
        pw_thread_loop_destroy(v->loop);
    ud_gl_close(v->gl);
    free(v);
}

/* The GL view of buffer `b`, imported on first use. Loop lock held (the descriptors belong to `b`). */
static UdGlImage *imported_image(UdPwVideo *v, struct pw_buffer *b, char *err, int errlen)
{
    UdImported *slot = NULL;
    UdDmaBuf d = {.width = v->width, .height = v->height, .fourcc = v->fourcc, .modifier = v->modifier};

    for (int i = 0; i < UD_MAX_IMAGES; i++) {
        UdImported *s = &v->imported[i];
        if (s->buffer == b)
            return &s->image;
        if (!s->buffer) {
            ud_gl_release(v->gl, &s->image);
            if (!slot)
                slot = s;
        }
    }
    if (!slot) {
        snprintf(err, (size_t)errlen, "too many DMA-BUFs");
        return NULL;
    }
    for (uint32_t i = 0; i < b->buffer->n_datas && i < 4; i++) {
        struct spa_data *s = &b->buffer->datas[i];
        d.fd[i] = (int)s->fd;
        d.offset[i] = (int)s->chunk->offset;
        d.stride[i] = s->chunk->stride;
        d.planes++;
    }
    if (ud_gl_import(v->gl, &d, &slot->image, err, errlen) < 0)
        return NULL;
    slot->buffer = b;
    return &slot->image;
}

/* Turns `b` into NV12 in `slot`. Called and returns with the loop lock held, works without. */
static int convert(UdPwVideo *v, struct pw_buffer *b, int64_t pts, int slot)
{
    UdGlImage *image = imported_image(v, b, v->error, sizeof v->error);
    const uint8_t *nv12 = NULL;
    int stride = 0, ok = 0;

    if (!image)
        return -1;
    /* The image holds its own reference to the memory: the GPU work needs no lock. */
    pw_thread_loop_unlock(v->loop);
    if (v->to_surfaces)
        ok = ud_gl_draw(v->gl, image, slot, v->error, sizeof v->error) == 0;
    else
        ok = (nv12 = ud_gl_read_nv12(v->gl, image, slot, &stride, v->error, sizeof v->error)) != NULL;
    pw_thread_loop_lock(v->loop);
    v->slot[slot].data = nv12;
    v->slot[slot].stride = stride;
    v->slot[slot].pts = pts;
    return ok ? 0 : -1;
}

static int same_picture(UdPwVideo *v, int a, int b)
{
    if (v->to_surfaces)
        return ud_gl_same(v->gl, a, b);
    return v->slot[a].stride == v->slot[b].stride &&
           memcmp(v->slot[a].data, v->slot[b].data, (size_t)v->slot[a].stride * (size_t)((v->height & ~1) * 3 / 2)) == 0;
}

/* Converts the newest image whenever there is one, for the life of the cast. */
static void *convert_loop(void *data)
{
    UdPwVideo *v = data;
    int last = -1; /* slot of the newest finished image: ready or held, so never overwritten */

    pw_thread_loop_lock(v->loop);
    while (!v->quit) {
        int64_t pts;
        int slot = 0, small, same = 0;

        if (v->retarget) {
            /* The reader waits in ud_pwv_set_surfaces: no slot is in use. */
            v->ready_slot = v->held_slot = last = -1;
            v->retarget_ok = ud_gl_set_surfaces(v->gl, v->want_surfaces ? v->surfaces : NULL, v->error, sizeof v->error) == 0;
            v->to_surfaces = v->want_surfaces && v->retarget_ok;
            if (v->source) {
                pts = v->source_pts;
                if (convert(v, v->source, pts, 0) == 0)
                    v->ready_slot = last = 0;
                else
                    v->ended = 1;
            }
            v->retarget = 0;
            pw_thread_loop_signal(v->loop, false);
            continue;
        }
        if (!v->latest || v->ended) {
            pw_thread_loop_wait(v->loop);
            continue;
        }
        while (slot == v->ready_slot || slot == v->held_slot)
            slot++;
        give_back(v, &v->source);
        v->converting = v->latest;
        v->latest = NULL;
        pts = v->latest_pts;
        small = v->latest_small;
        if (convert(v, v->converting, pts, slot) < 0) {
            v->ended = 1;
        } else {
            /* KWin repaints the edge of an output whenever a window on the neighbouring one changes.
             * An image that is still the same is not worth encoding, sending and decoding. */
            if (small && last >= 0) {
                pw_thread_loop_unlock(v->loop);
                same = same_picture(v, slot, last);
                pw_thread_loop_lock(v->loop);
            }
            /* `held_slot` may have moved to the ready slot meanwhile, never to this one. */
            if (!same) {
                if (v->ready_slot >= 0)
                    v->superseded++;
                v->ready_slot = last = slot;
            }
        }
        v->source = v->converting; /* NULL when the stream took it away meanwhile */
        v->source_pts = pts;
        v->converting = NULL;
        if (!same)
            pw_thread_loop_signal(v->loop, false);
    }
    pw_thread_loop_unlock(v->loop);
    for (int i = 0; i < UD_MAX_IMAGES; i++)
        ud_gl_release(v->gl, &v->imported[i].image);
    ud_gl_detach(v->gl);
    return NULL;
}

/* An image nobody took yet. Loop lock held. */
static int have_image(const UdPwVideo *v)
{
    return v->gl ? v->ready_slot >= 0 : v->latest != NULL;
}

/* The formats we take: with `mods`, only as a DMA-BUF in one of those layouts. */
static const struct spa_pod *video_format(struct spa_pod_builder *b, enum spa_video_format format, const uint64_t *mods,
                                          int n_mods, int width, int height, int fps)
{
    struct spa_pod_frame f[2];

    spa_pod_builder_push_object(b, &f[0], SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(b, SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw), 0);
    if (n_mods > 0) {
        spa_pod_builder_add(b, SPA_FORMAT_VIDEO_format, SPA_POD_Id(format), 0);
        spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE);
        spa_pod_builder_push_choice(b, &f[1], SPA_CHOICE_Enum, 0);
        for (int i = -1; i < n_mods; i++) /* the first value is the default */
            spa_pod_builder_long(b, (int64_t)mods[i < 0 ? 0 : i]);
        spa_pod_builder_pop(b, &f[1]);
    } else {
        spa_pod_builder_add(b, SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA), 0);
    }
    spa_pod_builder_add(b,
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&SPA_RECTANGLE((uint32_t)width, (uint32_t)height),
            &SPA_RECTANGLE(16, 16), &SPA_RECTANGLE(8192, 8192)),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
        SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION((uint32_t)fps, 1),
            &SPA_FRACTION(1, 1), &SPA_FRACTION((uint32_t)fps, 1)), 0);
    return spa_pod_builder_pop(b, &f[0]);
}

/* Connects to `node`, on the default PipeWire daemon or on `fd` (portal remote, taken over), and
 * waits until the first image is there. `width` x `height` is only a wish: a shared screen keeps its
 * size, but KWin resizes a virtual output to what its consumer prefers. `dmabuf`: DMA-BUFs only, fails
 * where they do not work. */
int ud_pwv_open(uint32_t node, int fd, int width, int height, int fps, int dmabuf, int timeout_ms, UdPwVideo **out, char *err, int errlen)
{
    UdPwVideo *v = calloc(1, sizeof *v);
    uint8_t buf[8192];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof buf);
    static const enum spa_video_format FORMATS[] = {SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA};
    const struct spa_pod *params[4];
    uint32_t n_params = 0;
    char gl_error[256];
    const char *what = "out of memory";
    int64_t deadline;
    int ok;

    *out = NULL;
    pthread_once(&g_once, init_once);
    if (!v)
        goto fail;
    if (dmabuf) {
        what = gl_error;
        if (!(v->gl = ud_gl_open(gl_error, sizeof gl_error)))
            goto fail;
    }
    what = "PipeWire context";
    v->loop = pw_thread_loop_new("cabledeck-video", NULL);
    if (!v->loop || !(v->context = pw_context_new(pw_thread_loop_get_loop(v->loop), NULL, 0)))
        goto fail;
    what = "PipeWire connection (is pipewire running?)";
    v->core = fd >= 0 ? pw_context_connect_fd(v->context, fd, NULL, 0) : pw_context_connect(v->context, NULL, 0);
    fd = -1; /* owned by the core from here on, also on failure */
    if (!v->core)
        goto fail;
    what = "PipeWire stream";
    v->ready_slot = v->held_slot = -1;
    v->stream = pw_stream_new(v->core, "cabledeck-screen",
        pw_properties_new(PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen", NULL));
    if (!v->stream)
        goto fail;
    pw_stream_add_listener(v->stream, &v->hook, &video_events, v);

    if (v->gl) {
        what = "no DMA-BUF layout";
        for (int i = 0; i < 4; i++) {
            uint64_t mods[32];
            int n = ud_gl_modifiers(v->gl, fourcc_of(FORMATS[i]), mods, 32);
            if (n > 0)
                params[n_params++] = video_format(&b, FORMATS[i], mods, n, width, height, fps);
        }
        if (n_params == 0)
            goto fail;
    } else {
        params[n_params++] = video_format(&b, SPA_VIDEO_FORMAT_BGRx, NULL, 0, width, height, fps);
    }

    what = "PipeWire thread";
    if (pw_thread_loop_start(v->loop) < 0)
        goto fail;
    what = "conversion thread";
    if (v->gl) {
        if (pthread_create(&v->worker, NULL, convert_loop, v) != 0)
            goto fail;
        v->worker_started = 1;
    }
    pw_thread_loop_lock(v->loop);
    what = "screen-cast node connection";
    ok = pw_stream_connect(v->stream, PW_DIRECTION_INPUT, node, PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                           params, n_params) >= 0;
    deadline = now_us() + (int64_t)timeout_ms * 1000;
    while (ok && !have_image(v) && !v->ended && wait_until(v->loop, deadline))
        ;
    if (ok && !have_image(v)) {
        what = v->ended ? v->error : v->width ? "no image arrived from the compositor" : "no common video format";
        ok = 0;
    }
    if (!ok)
        snprintf(err, (size_t)errlen, "%s", what);
    pw_thread_loop_unlock(v->loop);
    if (!ok) {
        ud_pwv_close(v);
        return -1;
    }
    *out = v;
    return 0;

fail:
    snprintf(err, (size_t)errlen, "%s", what);
    ud_pwv_close(v);
    return -1;
}

void ud_pwv_info(UdPwVideo *v, int *w, int *h, int *format, uint64_t *received, uint64_t *superseded)
{
    pw_thread_loop_lock(v->loop);
    *w = v->width;
    *h = v->height;
    *format = v->format;
    *received = v->received;
    *superseded = v->superseded;
    pw_thread_loop_unlock(v->loop);
}

/* Waits up to `timeout_ms` for a frame newer than the held one and makes it the held one.
 * 1 = new frame, 0 = nothing new, -1 = the stream ended (reason in `err`). */
int ud_pwv_acquire(UdPwVideo *v, int timeout_ms, int64_t *pts_us, char *err, int errlen)
{
    int64_t deadline = now_us() + (int64_t)timeout_ms * 1000;
    int ret = 0;

    pw_thread_loop_lock(v->loop);
    while (!have_image(v) && !v->ended && wait_until(v->loop, deadline))
        ;
    if (v->gl && v->ready_slot >= 0) {
        v->held_slot = v->ready_slot; /* the slot held until now is free again */
        v->ready_slot = -1;
        v->held_pts = *pts_us = v->slot[v->held_slot].pts;
        ret = 1;
    } else if (!v->gl && v->latest) {
        give_back(v, &v->held);
        v->held = v->latest;
        v->held_pts = v->latest_pts;
        v->latest = NULL;
        *pts_us = v->held_pts;
        ret = 1;
    } else if (v->ended) {
        snprintf(err, (size_t)errlen, "%s", v->error);
        ret = -1;
    }
    pw_thread_loop_unlock(v->loop);
    return ret;
}

/* From now on images are drawn into `surfaces` (UD_SURFACES of them, an encoder's) instead of system
 * memory; NULL: system memory again. The newest image is converted anew, so acquire returns it once
 * more. Call it on the reader's thread, while no image is in use. Fails (and stays with system memory)
 * when the encoder's GPU is not the compositor's, or the cast has no DMA-BUFs. */
int ud_pwv_set_surfaces(UdPwVideo *v, const UdSurface *surfaces, char *err, int errlen)
{
    int64_t deadline = now_us() + 2000000;
    int ok;

    if (!v->gl) {
        snprintf(err, (size_t)errlen, "the images are in shared memory");
        return surfaces ? -1 : 0;
    }
    pw_thread_loop_lock(v->loop);
    if (!surfaces && !v->to_surfaces) {
        pw_thread_loop_unlock(v->loop);
        return 0;
    }
    v->want_surfaces = surfaces != NULL;
    if (surfaces)
        memcpy(v->surfaces, surfaces, sizeof v->surfaces);
    v->retarget = 1;
    pw_thread_loop_signal(v->loop, false);
    while (v->retarget && wait_until(v->loop, deadline))
        ;
    ok = !v->retarget && v->retarget_ok;
    if (!ok)
        snprintf(err, (size_t)errlen, "%s", v->retarget ? "timeout" : v->error);
    pw_thread_loop_unlock(v->loop);
    return ok ? 0 : -1;
}

/* The surface with the image acquired last; -1: it is in system memory (ud_pwv_lock). Reader's thread. */
int ud_pwv_surface(UdPwVideo *v)
{
    return v->gl && v->to_surfaces ? v->held_slot : -1;
}

/* Pins the held image: the compositor cannot take its memory away until ud_pwv_unlock, which must
 * follow when this returns 1. 0 = no image (nothing is locked). */
int ud_pwv_lock(UdPwVideo *v, UdPwImage *img)
{
    struct spa_data *d;
    if (v->gl) { /* our own copy, and only acquire (same thread) gives it away: nothing to lock */
        if (v->held_slot < 0 || v->to_surfaces)
            return 0;
        img->data = v->slot[v->held_slot].data;
        img->stride = v->slot[v->held_slot].stride;
        img->pts_us = v->held_pts;
        return 1;
    }
    pw_thread_loop_lock(v->loop);
    if (!v->held) {
        pw_thread_loop_unlock(v->loop);
        return 0;
    }
    d = &v->held->buffer->datas[0];
    img->data = SPA_PTROFF(d->data, d->chunk->offset % d->maxsize, const uint8_t);
    img->stride = d->chunk->stride;
    img->pts_us = v->held_pts;
    return 1;
}

void ud_pwv_unlock(UdPwVideo *v)
{
    if (!v->gl)
        pw_thread_loop_unlock(v->loop);
}

/* ------------------------------------------------------------------------ */
/* Audio                                                                    */
/* ------------------------------------------------------------------------ */

#define UD_RATE 48000
#define UD_CHANNELS 2
/* 200 ms; the reader takes data every 10 ms. */
#define UD_PENDING_MAX (UD_RATE / 5 * UD_CHANNELS)

typedef struct UdPwAudio {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    float pending[UD_PENDING_MAX];
    int count;         /* samples (all channels) in `pending` */
    int64_t start_us;  /* capture time of pending[0] */
    uint64_t overruns;
    int ready, ended;
    char error[256];
} UdPwAudio;

static void audio_process(void *data)
{
    UdPwAudio *a = data;
    struct pw_buffer *b;

    while ((b = pw_stream_dequeue_buffer(a->stream)) != NULL) {
        struct spa_data *d = &b->buffer->datas[0];
        if (d->data && d->chunk && d->chunk->size > 0 && d->chunk->offset <= d->maxsize) {
            uint32_t bytes = SPA_MIN(d->chunk->size, d->maxsize - d->chunk->offset);
            int n = (int)(bytes / sizeof(float));
            const float *src = SPA_PTROFF(d->data, d->chunk->offset, const float);
            n -= n % UD_CHANNELS;
            if (n > UD_PENDING_MAX) {
                src += n - UD_PENDING_MAX;
                n = UD_PENDING_MAX;
            }
            if (a->count + n > UD_PENDING_MAX) { /* the reader stalled: old audio is worthless */
                a->count = 0;
                a->overruns++;
            }
            if (a->count == 0)
                a->start_us = now_us() - (int64_t)(n / UD_CHANNELS) * 1000000 / UD_RATE;
            memcpy(a->pending + a->count, src, (size_t)n * sizeof(float));
            a->count += n;
        }
        pw_stream_queue_buffer(a->stream, b);
    }
    if (a->count)
        pw_thread_loop_signal(a->loop, false);
}

static void audio_state_changed(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error)
{
    UdPwAudio *a = data;
    (void)old;
    if (state == PW_STREAM_STATE_PAUSED || state == PW_STREAM_STATE_STREAMING)
        a->ready = 1;
    if (state == PW_STREAM_STATE_ERROR || (state == PW_STREAM_STATE_UNCONNECTED && a->ready)) {
        a->ended = 1;
        snprintf(a->error, sizeof a->error, "%s", error ? error : "audio stream closed");
    }
    pw_thread_loop_signal(a->loop, false);
}

static const struct pw_stream_events audio_events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = audio_state_changed,
    .process = audio_process,
};

void ud_pwa_close(UdPwAudio *a)
{
    if (!a)
        return;
    if (a->loop)
        pw_thread_loop_stop(a->loop);
    if (a->stream)
        pw_stream_destroy(a->stream);
    if (a->loop)
        pw_thread_loop_destroy(a->loop);
    free(a);
}

/* `sink_name` != NULL: provide a virtual speaker of that name. NULL: capture what the default
 * output plays. */
int ud_pwa_open(const char *sink_name, const char *description, UdPwAudio **out, char *err, int errlen)
{
    UdPwAudio *a = calloc(1, sizeof *a);
    struct pw_properties *props;
    uint8_t buf[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof buf);
    const struct spa_pod *params[1];
    enum pw_stream_flags flags = PW_STREAM_FLAG_MAP_BUFFERS;
    int64_t deadline;
    int ok;

    *out = NULL;
    pthread_once(&g_once, init_once);
    if (!a || !(a->loop = pw_thread_loop_new("cabledeck-audio", NULL)))
        goto fail;
    /* 480 / 48000: one 10 ms Opus frame per cycle. */
    if (sink_name) {
        props = pw_properties_new(PW_KEY_MEDIA_CLASS, "Audio/Sink", PW_KEY_NODE_NAME, sink_name,
            PW_KEY_NODE_DESCRIPTION, description, PW_KEY_NODE_VIRTUAL, "true", PW_KEY_NODE_LATENCY, "480/48000", NULL);
    } else {
        props = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Music",
            PW_KEY_STREAM_CAPTURE_SINK, "true", PW_KEY_NODE_LATENCY, "480/48000", NULL);
        flags |= PW_STREAM_FLAG_AUTOCONNECT;
    }
    a->stream = pw_stream_new_simple(pw_thread_loop_get_loop(a->loop), "cabledeck-audio", props, &audio_events, a);
    if (!a->stream || pw_thread_loop_start(a->loop) < 0)
        goto fail;
    params[0] = spa_format_audio_raw_build(&b, SPA_PARAM_EnumFormat,
        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = UD_RATE, .channels = UD_CHANNELS,
                                 .position = {SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR}));
    pw_thread_loop_lock(a->loop);
    ok = pw_stream_connect(a->stream, PW_DIRECTION_INPUT, PW_ID_ANY, flags, params, 1) >= 0;
    deadline = now_us() + 3000000;
    while (ok && !a->ready && !a->ended && wait_until(a->loop, deadline))
        ;
    ok = ok && a->ready && !a->ended;
    if (!ok)
        snprintf(err, (size_t)errlen, "%s", a->ended ? a->error : "PipeWire audio stream did not start");
    pw_thread_loop_unlock(a->loop);
    if (!ok) {
        ud_pwa_close(a);
        return -1;
    }
    *out = a;
    return 0;

fail:
    snprintf(err, (size_t)errlen, "PipeWire audio (is pipewire running?)");
    ud_pwa_close(a);
    return -1;
}

/* Waits up to `timeout_ms` for audio and moves it to `dst` (room for UD_PENDING_MAX samples).
 * Returns the number of samples (all channels), 0 when it is silent, -1 when the stream ended. */
int ud_pwa_read(UdPwAudio *a, float *dst, int timeout_ms, int64_t *start_us, uint64_t *overruns, char *err, int errlen)
{
    int64_t deadline = now_us() + (int64_t)timeout_ms * 1000;
    int n;

    pw_thread_loop_lock(a->loop);
    while (!a->count && !a->ended && wait_until(a->loop, deadline))
        ;
    n = a->count;
    memcpy(dst, a->pending, (size_t)n * sizeof(float));
    *start_us = a->start_us;
    *overruns = a->overruns;
    a->count = 0;
    if (n == 0 && a->ended) {
        snprintf(err, (size_t)errlen, "%s", a->error);
        n = -1;
    }
    pw_thread_loop_unlock(a->loop);
    return n;
}
