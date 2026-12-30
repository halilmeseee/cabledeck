/*
 * ud_ffmpeg.c — thin FFmpeg wrapper for cabledeck-host.
 *
 * The Rust side only sees the small API below, so no bindgen/libclang is
 * needed to build the host: just FFmpeg's headers and import libraries.
 *
 * Video:
 *   - QSV  : hevc_qsv, zero-copy. The QSV frame pool lives on the *same*
 *            ID3D11Device (Intel iGPU) as the capture; each frame is mapped
 *            to its D3D11 texture and the caller copies NV12 into it.
 *   - NVENC: hevc_nvenc. Captured on the NVIDIA GPU: D3D11 textures on the capture
 *            device (zero-copy). Captured elsewhere (Optimus): system-memory NV12
 *            frames, and no D3D11 device is created on the NVIDIA GPU by us.
 *   - AMF  : hevc_amf / h264_amf (AMD), system-memory NV12 frames.
 *   - x264 : libx264 (H.264, software), system-memory NV12 frames. Last resort
 *            when no hardware HEVC encoder works; the client must accept h264.
 *   Linux (ud_venc_submit_image: an NV12 or packed 32-bit RGB image in system memory):
 *   - NVENC: h264_nvenc / hevc_nvenc take either as it is (the GPU converts RGB to 4:2:0),
 *            so the captured buffer is uploaded without a copy or conversion on the CPU.
 *   - VAAPI: hevc_vaapi / h264_vaapi (Intel / AMD). The capture draws straight into the encoder's
 *            surfaces (ud_venc_surfaces); images in system memory are uploaded, RGB after libswscale.
 *   - x264 : NV12; RGB through libswscale.
 * Audio:
 *   - libopus, 48 kHz, float interleaved, low-delay.
 */
#ifdef _WIN32
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#endif

#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/channel_layout.h>
#include <libavutil/error.h>
#include <libavutil/hwcontext.h>
#ifdef _WIN32
#include <libavutil/hwcontext_d3d11va.h>
#endif
#include <libavutil/log.h>
#include <libavutil/opt.h>
#ifndef _WIN32
#include <libavutil/hwcontext_drm.h>
#include <libswscale/swscale.h>
#include "ud_awake.h"
#include "ud_surface.h"
#endif

#define UD_BACKEND_QSV 0
#define UD_BACKEND_NVENC 1
#define UD_BACKEND_AMF 2
#define UD_BACKEND_X264 3
#define UD_BACKEND_NVENC_H264 4
#define UD_BACKEND_VAAPI_H264 5
#define UD_BACKEND_VAAPI 6
#define UD_BACKEND_QSV_H264 7
#define UD_BACKEND_AMF_H264 8

/* Input pixel formats (`src_format`). */
#define UD_FMT_NV12 0
#define UD_FMT_BGR0 1
#define UD_FMT_RGB0 2

static int is_nvenc(int backend)
{
    return backend == UD_BACKEND_NVENC || backend == UD_BACKEND_NVENC_H264;
}

static int is_qsv(int backend)
{
    return backend == UD_BACKEND_QSV || backend == UD_BACKEND_QSV_H264;
}

static int is_amf(int backend)
{
    return backend == UD_BACKEND_AMF || backend == UD_BACKEND_AMF_H264;
}

static int is_vaapi(int backend)
{
    return backend == UD_BACKEND_VAAPI || backend == UD_BACKEND_VAAPI_H264;
}

static const char *backend_name(int backend)
{
    switch (backend) {
    case UD_BACKEND_QSV: return "hevc_qsv";
    case UD_BACKEND_NVENC: return "hevc_nvenc";
    case UD_BACKEND_AMF: return "hevc_amf";
    case UD_BACKEND_X264: return "libx264";
    case UD_BACKEND_NVENC_H264: return "h264_nvenc";
    case UD_BACKEND_VAAPI_H264: return "h264_vaapi";
    case UD_BACKEND_VAAPI: return "hevc_vaapi";
    case UD_BACKEND_QSV_H264: return "h264_qsv";
    case UD_BACKEND_AMF_H264: return "h264_amf";
    default: return NULL;
    }
}

#ifdef _WIN32
/* hwcontext_qsv.h needs the oneVPL headers, which FFmpeg's dev packages do
 * not ship. Only the stable prefix of AVQSVFramesContext is needed here. */
typedef struct UdQsvFramesPrefix {
    void *surfaces;
    int nb_surfaces;
    int frame_type;
} UdQsvFramesPrefix;
#define UD_MFX_MEMTYPE_VIDEO_MEMORY_DECODER_TARGET 0x0010
#define UD_MFX_MEMTYPE_VIDEO_MEMORY_ENCODER_TARGET 0x1000
#endif

/* Pixels per second: 2800x1752 at 75 Hz. */
#define UD_H264_TWO_PASS_MAX 370000000

typedef struct UdPacket {
    const uint8_t *data;
    int size;
    int64_t pts;
    int keyframe;
} UdPacket;

typedef struct UdVideoEncoder {
    int backend;
    AVCodecContext *ctx;
    AVBufferRef *d3d_device;
    AVBufferRef *qsv_device;
    AVBufferRef *frames;
    AVFrame *frame;  /* QSV: pool frame being filled; NVENC: reusable NV12 frame */
    AVFrame *mapped; /* QSV: D3D11 view of `frame` while it is written */
    AVPacket *pkt;
    int frame_pending;
    int src_format;       /* UD_FMT_*: what the caller feeds */
    AVBufferRef *va_device;
    struct SwsContext *sws;
    AVFrame *rgb;         /* borrowed view of the caller's image */
#ifndef _WIN32
    UdAwake *awake;       /* NVENC */
    AVFrame *surface[UD_SURFACES], *exported[UD_SURFACES]; /* VAAPI: ud_venc_surfaces */
#endif
} UdVideoEncoder;

typedef struct UdAudioEncoder {
    AVCodecContext *ctx;
    AVFrame *frame;
    AVPacket *pkt;
    int channels;
} UdAudioEncoder;

static void set_err(char *err, int errlen, const char *what, int code)
{
    char buf[AV_ERROR_MAX_STRING_SIZE] = {0};
    if (!err || errlen <= 0)
        return;
    if (code)
        av_strerror(code, buf, sizeof buf);
    snprintf(err, (size_t)errlen, "%s%s%s", what, code ? ": " : "", code ? buf : "");
}

void ud_ff_init(int verbose)
{
    av_log_set_level(verbose ? AV_LOG_VERBOSE : AV_LOG_WARNING);
}

const char *ud_ff_version(void)
{
    return av_version_info();
}

void ud_ff_strerror(int code, char *buf, int len)
{
    av_strerror(code, buf, (size_t)len);
}

int ud_venc_available(int backend)
{
    const char *name = backend_name(backend);
    return name && avcodec_find_encoder_by_name(name) != NULL;
}

/* ------------------------------------------------------------------------ */
/* Video                                                                    */
/* ------------------------------------------------------------------------ */

void ud_venc_close(UdVideoEncoder *e)
{
    if (!e)
        return;
    av_frame_free(&e->mapped);
    av_frame_free(&e->frame);
    av_frame_free(&e->rgb);
#ifndef _WIN32
    sws_free_context(&e->sws);
    ud_awake_close(e->awake);
    for (int i = 0; i < UD_SURFACES; i++) {
        av_frame_free(&e->exported[i]);
        av_frame_free(&e->surface[i]);
    }
#endif
    av_packet_free(&e->pkt);
    avcodec_free_context(&e->ctx);
    av_buffer_unref(&e->frames);
    av_buffer_unref(&e->qsv_device);
    av_buffer_unref(&e->d3d_device);
    av_buffer_unref(&e->va_device);
    av_free(e);
}

#ifdef _WIN32
static int setup_d3d11_device(UdVideoEncoder *e, ID3D11Device *device, char *err, int errlen)
{
    AVHWDeviceContext *dc;
    AVD3D11VADeviceContext *d3d;
    int ret;

    e->d3d_device = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
    if (!e->d3d_device) {
        set_err(err, errlen, "av_hwdevice_ctx_alloc(D3D11VA)", AVERROR(ENOMEM));
        return AVERROR(ENOMEM);
    }
    dc = (AVHWDeviceContext *)e->d3d_device->data;
    d3d = (AVD3D11VADeviceContext *)dc->hwctx;
    ID3D11Device_AddRef(device); /* FFmpeg releases it on uninit */
    d3d->device = device;
    if ((ret = av_hwdevice_ctx_init(e->d3d_device)) < 0) {
        set_err(err, errlen, "av_hwdevice_ctx_init(D3D11VA)", ret);
        return ret;
    }
    return 0;
}

/* NVENC on the capture GPU: NV12 textures, one per frame, recycled by the pool. */
static int setup_nvenc_d3d11_frames(UdVideoEncoder *e, ID3D11Device *device, int w, int h, char *err, int errlen)
{
    AVHWFramesContext *fc;
    int ret;

    if ((ret = setup_d3d11_device(e, device, err, errlen)) < 0)
        return ret;
    e->frames = av_hwframe_ctx_alloc(e->d3d_device);
    if (!e->frames) {
        set_err(err, errlen, "av_hwframe_ctx_alloc(D3D11)", AVERROR(ENOMEM));
        return AVERROR(ENOMEM);
    }
    fc = (AVHWFramesContext *)e->frames->data;
    fc->format = AV_PIX_FMT_D3D11;
    fc->sw_format = AV_PIX_FMT_NV12;
    fc->width = w;
    fc->height = h;
    ((AVD3D11VAFramesContext *)fc->hwctx)->BindFlags = D3D11_BIND_RENDER_TARGET;
    if ((ret = av_hwframe_ctx_init(e->frames)) < 0)
        set_err(err, errlen, "av_hwframe_ctx_init(D3D11)", ret);
    return ret;
}

static int setup_qsv_frames(UdVideoEncoder *e, ID3D11Device *device, int w, int h, char *err, int errlen)
{
    AVHWFramesContext *fc;
    int ret;

    if ((ret = setup_d3d11_device(e, device, err, errlen)) < 0)
        return ret;
    /* QSV session on the same Intel adapter/device as the capture. */
    if ((ret = av_hwdevice_ctx_create_derived(&e->qsv_device, AV_HWDEVICE_TYPE_QSV, e->d3d_device, 0)) < 0) {
        set_err(err, errlen, "derive QSV device from D3D11: no Intel media runtime (oneVPL / Media SDK) "
                             "accepted the capture device; update the Intel graphics driver", ret);
        return ret;
    }
    e->frames = av_hwframe_ctx_alloc(e->qsv_device);
    if (!e->frames) {
        set_err(err, errlen, "av_hwframe_ctx_alloc(QSV)", AVERROR(ENOMEM));
        return AVERROR(ENOMEM);
    }
    fc = (AVHWFramesContext *)e->frames->data;
    fc->format = AV_PIX_FMT_QSV;
    fc->sw_format = AV_PIX_FMT_NV12;
    fc->width = w;
    fc->height = h;
    fc->initial_pool_size = 8;
    /* -> D3D11_BIND_DECODER | D3D11_BIND_VIDEO_ENCODER texture array; filled with CopySubresourceRegion. */
    ((UdQsvFramesPrefix *)fc->hwctx)->frame_type =
        UD_MFX_MEMTYPE_VIDEO_MEMORY_DECODER_TARGET | UD_MFX_MEMTYPE_VIDEO_MEMORY_ENCODER_TARGET;
    if ((ret = av_hwframe_ctx_init(e->frames)) < 0) {
        set_err(err, errlen, "av_hwframe_ctx_init(QSV)", ret);
        return ret;
    }
    return 0;
}

#else
static int setup_vaapi_frames(UdVideoEncoder *e, const char *node, int w, int h, char *err, int errlen)
{
    AVHWFramesContext *fc;
    int ret;

    if ((ret = av_hwdevice_ctx_create(&e->va_device, AV_HWDEVICE_TYPE_VAAPI, node, NULL, 0)) < 0) {
        set_err(err, errlen, "av_hwdevice_ctx_create(VAAPI)", ret);
        return ret;
    }
    e->frames = av_hwframe_ctx_alloc(e->va_device);
    if (!e->frames) {
        set_err(err, errlen, "av_hwframe_ctx_alloc(VAAPI)", AVERROR(ENOMEM));
        return AVERROR(ENOMEM);
    }
    fc = (AVHWFramesContext *)e->frames->data;
    fc->format = AV_PIX_FMT_VAAPI;
    fc->sw_format = AV_PIX_FMT_NV12;
    fc->width = w;
    fc->height = h;
    fc->initial_pool_size = 8;
    if ((ret = av_hwframe_ctx_init(e->frames)) < 0)
        set_err(err, errlen, "av_hwframe_ctx_init(VAAPI)", ret);
    return ret;
}
#endif

static int open_codec(UdVideoEncoder *e, int w, int h, int fps, int kbps, int low_power, char *err, int errlen)
{
    const char *name = backend_name(e->backend);
    const AVCodec *codec = name ? avcodec_find_encoder_by_name(name) : NULL;
    AVCodecContext *c;
    AVDictionary *opts = NULL;
    int ret;

    if (!codec) {
        snprintf(err, (size_t)errlen, "this FFmpeg build has no %s encoder", name ? name : "?");
        return AVERROR_ENCODER_NOT_FOUND;
    }
    avcodec_free_context(&e->ctx);
    c = e->ctx = avcodec_alloc_context3(codec);
    if (!c) {
        set_err(err, errlen, "avcodec_alloc_context3", AVERROR(ENOMEM));
        return AVERROR(ENOMEM);
    }

    c->width = w;
    c->height = h;
    c->time_base = (AVRational){1, 1000000}; /* pts = timestamp_us */
    c->framerate = (AVRational){fps, 1};
    c->bit_rate = (int64_t)kbps * 1000;
    c->rc_max_rate = c->bit_rate;
    /* ~167 ms of VBV. With only ~4 frames (old value) a forced mid-stream IDR of a busy
     * 2800x1752 desktop does not fit; the QSV BRC then skips the frame and FFmpeg fails
     * with "Invalid FrameType:0" (AVERROR_INVALIDDATA), which used to end the session on
     * every keyframe request. Reproduced with ffmpeg.exe: 3.1 Mbit fails, >= 4.7 Mbit passes.
     * Now: 100 ms of VBV (tighter burst cap during heavy motion, smaller send-queue spikes),
     * floored at 1 bit/pixel so a full-screen IDR still fits (2800x1752 -> 4.9 Mbit). */
    {
        int64_t vbv = c->bit_rate / 10;
        int64_t idr_floor = (int64_t)w * h;
        c->rc_buffer_size = (int)(vbv > idr_floor ? vbv : idr_floor);
    }
    /* The link is lossless and ordered, and the client asks for an IDR when it needs one
     * (request_keyframe), so a periodic IDR only adds a bitrate / latency spike: once a minute. */
    c->gop_size = fps * 60;
    c->max_b_frames = 0;                              /* PROTOCOL §3.1: no B-frames */
    c->color_range = AVCOL_RANGE_MPEG;
    c->colorspace = AVCOL_SPC_BT709;
    c->color_primaries = AVCOL_PRI_BT709;
    c->color_trc = AVCOL_TRC_BT709;
    if (strncmp(name, "hevc", 4) == 0) {
#ifdef AV_PROFILE_HEVC_MAIN
        c->profile = AV_PROFILE_HEVC_MAIN;
#else
        c->profile = FF_PROFILE_HEVC_MAIN;
#endif
    }
    /* No AV_CODEC_FLAG_GLOBAL_HEADER: VPS/SPS/PPS stay in-band on every IDR. */

    if (is_qsv(e->backend)) {
        if (e->frames) {
            c->pix_fmt = AV_PIX_FMT_QSV;
            c->hw_frames_ctx = av_buffer_ref(e->frames);
        } else { /* own session, system-memory input */
            c->pix_fmt = AV_PIX_FMT_NV12;
            c->hw_device_ctx = av_buffer_ref(e->qsv_device);
        }
        av_dict_set(&opts, "preset", "veryfast", 0);
        av_dict_set(&opts, "async_depth", "1", 0);
        av_dict_set(&opts, "low_power", low_power ? "1" : "0", 0);
        av_dict_set(&opts, "forced_idr", "1", 0);
        av_dict_set(&opts, "scenario", "remotegaming", 0);
        av_dict_set(&opts, "adaptive_i", "0", 0);
        av_dict_set(&opts, "adaptive_b", "0", 0);
    } else if (is_amf(e->backend)) {
        /* Unknown keys stay in `opts` and are ignored by avcodec_open2 (older AMF builds). */
        c->pix_fmt = AV_PIX_FMT_NV12;
        av_dict_set(&opts, "usage", "ultralowlatency", 0);
        av_dict_set(&opts, "quality", "speed", 0);
        av_dict_set(&opts, "rc", "cbr", 0);
        av_dict_set(&opts, "header_insertion_mode", "idr", 0);
        av_dict_set(&opts, "forced_idr", "1", 0);
    } else if (e->backend == UD_BACKEND_X264) {
        c->pix_fmt = AV_PIX_FMT_NV12;
        av_dict_set(&opts, "preset", "ultrafast", 0);
        av_dict_set(&opts, "tune", "zerolatency", 0);
        av_dict_set(&opts, "forced-idr", "1", 0);
        /* SPS/PPS repeated on every IDR (PROTOCOL §3.1); no scene-cut I-frames. */
        av_dict_set(&opts, "x264-params", "repeat-headers=1:scenecut=0", 0);
    } else if (is_vaapi(e->backend)) {
        c->pix_fmt = AV_PIX_FMT_VAAPI;
        c->hw_frames_ctx = av_buffer_ref(e->frames);
        av_dict_set(&opts, "async_depth", "1", 0);
        av_dict_set(&opts, "low_power", low_power ? "1" : "0", 0);
        /* VBR capped at the target, not CBR: that pads a still image up to the full bit rate. */
        av_dict_set(&opts, "rc_mode", "VBR", 0);
        /* Intel's fixed-function H.264 encoder runs every frame twice under rate control: ~85 fps at
         * 2800x1752. With a fixed quantizer it is one pass (~155 fps). HEVC needs no such trick. */
        if (e->backend == UD_BACKEND_VAAPI_H264 && low_power && (int64_t)w * h * fps > UD_H264_TWO_PASS_MAX) {
            av_dict_set(&opts, "rc_mode", "CQP", 0);
            av_dict_set(&opts, "qp", "26", 0);
        }
    } else {
        c->pix_fmt = e->src_format == UD_FMT_BGR0   ? AV_PIX_FMT_BGR0
                     : e->src_format == UD_FMT_RGB0 ? AV_PIX_FMT_RGB0
                                                    : AV_PIX_FMT_NV12;
#ifdef _WIN32
        if (e->frames) { /* zero-copy from the capture device */
            c->pix_fmt = AV_PIX_FMT_D3D11;
            c->hw_frames_ctx = av_buffer_ref(e->frames);
        }
#endif
        av_dict_set(&opts, "preset", "p1", 0);
        av_dict_set(&opts, "tune", "ull", 0);
        av_dict_set(&opts, "zerolatency", "1", 0);
        /* VBR capped at the target (rc_max_rate, same VBV). In CBR the driver fills H.264 up to the
         * target with filler NAL units, even with cbr_padding off: 47 Mbit/s for a still image. */
        av_dict_set(&opts, "rc", "vbr", 0);
        av_dict_set(&opts, "delay", "0", 0);
        av_dict_set(&opts, "rc-lookahead", "0", 0);
        av_dict_set(&opts, "forced-idr", "1", 0);
        av_dict_set(&opts, "no-scenecut", "1", 0);
    }

    ret = avcodec_open2(c, codec, &opts);
    av_dict_free(&opts);
    if (ret < 0) {
        char what[64];
        snprintf(what, sizeof what, "avcodec_open2(%s)", name);
        set_err(err, errlen, what, ret);
    }
    return ret;
}

/* The system-memory input frame. */
static int alloc_nv12(UdVideoEncoder *e, int w, int h, char *err, int errlen)
{
    int ret;
    e->frame->format = AV_PIX_FMT_NV12;
    e->frame->width = w;
    e->frame->height = h;
    if ((ret = av_frame_get_buffer(e->frame, 0)) < 0)
        set_err(err, errlen, "av_frame_get_buffer(NV12)", ret);
    return ret;
}

/* `device`: the capture ID3D11Device (QSV zero-copy; NULL: own QSV session), the DRM render node
 * path (VAAPI), else unused.
 * `src_format`: UD_FMT_*; Windows always feeds NV12. */
int ud_venc_open(int backend, void *device, int src_format, int w, int h, int fps, int kbps,
                 UdVideoEncoder **out, char *err, int errlen)
{
    UdVideoEncoder *e;
    int ret;

    *out = NULL;
    if (err && errlen > 0)
        err[0] = 0;
    if (w <= 0 || h <= 0 || fps <= 0 || kbps <= 0) {
        set_err(err, errlen, "invalid encoder parameters", AVERROR(EINVAL));
        return AVERROR(EINVAL);
    }
    e = av_mallocz(sizeof *e);
    if (!e) {
        set_err(err, errlen, "av_mallocz", AVERROR(ENOMEM));
        return AVERROR(ENOMEM);
    }
    e->backend = backend;
    e->src_format = src_format;
    e->pkt = av_packet_alloc();
    e->frame = av_frame_alloc();
    e->mapped = av_frame_alloc();
    e->rgb = av_frame_alloc();
    if (!e->pkt || !e->frame || !e->mapped || !e->rgb) {
        ret = AVERROR(ENOMEM);
        set_err(err, errlen, "alloc", ret);
        goto fail;
    }

#ifdef _WIN32
    if (is_qsv(backend)) {
        if (device) {
            if ((ret = setup_qsv_frames(e, (ID3D11Device *)device, w, h, err, errlen)) < 0)
                goto fail;
        } else if ((ret = av_hwdevice_ctx_create(&e->qsv_device, AV_HWDEVICE_TYPE_QSV, "hw", NULL, 0)) < 0) {
            /* `-init_hw_device qsv=hw`: a session of its own, not tied to the capture device. */
            set_err(err, errlen, "av_hwdevice_ctx_create(QSV hw): no Intel media runtime; "
                                 "update the Intel graphics driver", ret);
            goto fail;
        }
        /* VDEnc (low_power) is the fastest path on Gen12+; fall back to VME. */
        ret = open_codec(e, w, h, fps, kbps, 1, err, errlen);
        if (ret < 0)
            ret = open_codec(e, w, h, fps, kbps, 0, err, errlen);
        if (ret < 0)
            goto fail;
        if (!device && (ret = alloc_nv12(e, w, h, err, errlen)) < 0)
            goto fail;
    } else
#else
    if (is_vaapi(backend)) {
        if ((ret = setup_vaapi_frames(e, (const char *)device, w, h, err, errlen)) < 0)
            goto fail;
        /* Recent Intel GPUs only have the low-power entry point, AMD only the normal one. */
        ret = open_codec(e, w, h, fps, kbps, 1, err, errlen);
        if (ret < 0)
            ret = open_codec(e, w, h, fps, kbps, 0, err, errlen);
        if (ret < 0)
            goto fail;
    } else
#endif
    if (is_nvenc(backend) || is_amf(backend) || backend == UD_BACKEND_X264) {
#ifdef _WIN32
        if (is_nvenc(backend) && device &&
            (ret = setup_nvenc_d3d11_frames(e, (ID3D11Device *)device, w, h, err, errlen)) < 0)
            goto fail;
#endif
        if ((ret = open_codec(e, w, h, fps, kbps, 0, err, errlen)) < 0)
            goto fail;
        /* System-memory input; zero-copy takes a pool texture per frame. */
        if (!e->frames && (ret = alloc_nv12(e, w, h, err, errlen)) < 0)
            goto fail;
#ifndef _WIN32
        if (is_nvenc(backend))
            e->awake = ud_awake_open();
#endif
    } else {
        ret = AVERROR(EINVAL);
        set_err(err, errlen, "unknown backend", ret);
        goto fail;
    }
    *out = e;
    return 0;

fail:
    ud_venc_close(e);
    return ret;
}

#ifdef _WIN32
/* QSV / NVENC zero-copy: returns the D3D11 texture + array slice backing the next input frame. */
int ud_venc_hw_begin_frame(UdVideoEncoder *e, void **texture, int *subresource)
{
    int ret;
    if (!e->frames)
        return AVERROR(EINVAL);
    av_frame_unref(e->mapped);
    av_frame_unref(e->frame);
    if ((ret = av_hwframe_get_buffer(e->frames, e->frame, 0)) < 0)
        return ret;
    if (!is_qsv(e->backend)) {
        *texture = e->frame->data[0];
        *subresource = (int)(intptr_t)e->frame->data[1];
        e->frame_pending = 1;
        return 0;
    }
    e->mapped->format = AV_PIX_FMT_D3D11;
    if ((ret = av_hwframe_map(e->mapped, e->frame, AV_HWFRAME_MAP_WRITE | AV_HWFRAME_MAP_OVERWRITE)) < 0) {
        av_frame_unref(e->frame);
        return ret;
    }
    *texture = e->mapped->data[0];
    *subresource = (int)(intptr_t)e->mapped->data[1];
    e->frame_pending = 1;
    return 0;
}

#else
/* VAAPI: UD_SURFACES input surfaces to draw into, for ud_venc_submit_surface. They live as long as `e`. */
int ud_venc_surfaces(UdVideoEncoder *e, UdSurface *out)
{
    int ret;

    if (!is_vaapi(e->backend))
        return AVERROR(ENOSYS);
    for (int i = 0; i < UD_SURFACES; i++) {
        const AVDRMFrameDescriptor *d;
        UdPlane *planes[2] = {&out[i].y, &out[i].uv};

        if (!(e->surface[i] = av_frame_alloc()) || !(e->exported[i] = av_frame_alloc()))
            return AVERROR(ENOMEM);
        if ((ret = av_hwframe_get_buffer(e->frames, e->surface[i], 0)) < 0)
            return ret;
        e->surface[i]->colorspace = AVCOL_SPC_BT709;
        e->surface[i]->color_range = AVCOL_RANGE_MPEG;
        e->exported[i]->format = AV_PIX_FMT_DRM_PRIME;
        if ((ret = av_hwframe_map(e->exported[i], e->surface[i], AV_HWFRAME_MAP_WRITE)) < 0)
            return ret;
        d = (const AVDRMFrameDescriptor *)e->exported[i]->data[0];
        if (d->nb_layers != 2 || d->layers[0].nb_planes != 1 || d->layers[1].nb_planes != 1)
            return AVERROR(ENOSYS); /* compressed, or not split into luma and chroma */
        for (int k = 0; k < 2; k++) {
            const AVDRMPlaneDescriptor *p = &d->layers[k].planes[0];
            planes[k]->fd = d->objects[p->object_index].fd;
            planes[k]->modifier = d->objects[p->object_index].format_modifier;
            planes[k]->offset = (int)p->offset;
            planes[k]->stride = (int)p->pitch;
            planes[k]->fourcc = d->layers[k].format;
        }
    }
    return 0;
}

/* Encodes surface `i`; it must not be drawn into until the packet was received. */
int ud_venc_submit_surface(UdVideoEncoder *e, int i, int64_t pts_us, int force_idr)
{
    if (i < 0 || i >= UD_SURFACES || !e->surface[i])
        return AVERROR(EINVAL);
    e->surface[i]->pts = pts_us;
    e->surface[i]->pict_type = force_idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    return avcodec_send_frame(e->ctx, e->surface[i]);
}

static void keep_caller_memory(void *opaque, uint8_t *data)
{
    (void)opaque;
    (void)data;
}

/* Encodes one image (format given at open; NV12: the chroma rows follow the luma rows) without copying
 * it first: it is uploaded straight from `data`, RGB for the others than NVENC is converted to NV12. `data` must stay valid during this call
 * only: every backend here has consumed its input when avcodec_send_frame returns. */
int ud_venc_submit_image(UdVideoEncoder *e, const uint8_t *data, int stride, int64_t pts_us, int force_idr)
{
    AVFrame *f = e->rgb, *in = f, *up = NULL;
    int nv12 = e->src_format == UD_FMT_NV12;
    int ret;

    av_frame_unref(f);
    f->format = nv12 ? AV_PIX_FMT_NV12 : e->src_format == UD_FMT_RGB0 ? AV_PIX_FMT_RGB0 : AV_PIX_FMT_BGR0;
    f->width = e->ctx->width;
    f->height = e->ctx->height;
    f->data[0] = (uint8_t *)data;
    f->linesize[0] = stride;
    if (nv12) {
        f->data[1] = f->data[0] + (size_t)stride * (size_t)f->height;
        f->linesize[1] = stride;
        f->colorspace = AVCOL_SPC_BT709;
        f->color_range = AVCOL_RANGE_MPEG;
        f->color_primaries = AVCOL_PRI_BT709;
        f->color_trc = AVCOL_TRC_BT709;
    }
    /* A frame without a buffer reference would be deep-copied by avcodec_send_frame. */
    f->buf[0] = av_buffer_create((uint8_t *)data, (size_t)stride * (size_t)(nv12 ? f->height * 3 / 2 : f->height), keep_caller_memory, NULL,
                                 AV_BUFFER_FLAG_READONLY);
    if (!f->buf[0])
        return AVERROR(ENOMEM);
    if (!nv12 && !is_nvenc(e->backend)) {
        if (!e->sws) {
            if (!(e->sws = sws_alloc_context()))
                return AVERROR(ENOMEM);
            e->sws->flags = SWS_FAST_BILINEAR;
            e->sws->threads = 4;
        }
        if (!e->frame->buf[0]) { /* VAAPI: the NV12 staging frame */
            e->frame->format = AV_PIX_FMT_NV12;
            e->frame->width = f->width;
            e->frame->height = f->height;
            if ((ret = av_frame_get_buffer(e->frame, 0)) < 0)
                return ret;
        }
        if ((ret = av_frame_make_writable(e->frame)) < 0)
            return ret;
        f->colorspace = AVCOL_SPC_RGB;
        f->color_range = AVCOL_RANGE_JPEG;
        e->frame->colorspace = AVCOL_SPC_BT709;
        e->frame->color_range = AVCOL_RANGE_MPEG;
        f->color_primaries = e->frame->color_primaries = AVCOL_PRI_BT709;
        f->color_trc = e->frame->color_trc = AVCOL_TRC_BT709;
        if ((ret = sws_scale_frame(e->sws, e->frame, f)) < 0)
            return ret;
        in = e->frame;
    }
    if (is_vaapi(e->backend)) {
        if (!(up = av_frame_alloc()))
            return AVERROR(ENOMEM);
        if ((ret = av_hwframe_get_buffer(e->frames, up, 0)) < 0 || (ret = av_hwframe_transfer_data(up, in, 0)) < 0) {
            av_frame_free(&up);
            return ret;
        }
        up->colorspace = AVCOL_SPC_BT709;
        up->color_range = AVCOL_RANGE_MPEG;
        in = up;
    }
    in->pts = pts_us;
    in->pict_type = force_idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    ret = avcodec_send_frame(e->ctx, in);
    av_frame_free(&up);
    av_frame_unref(f);
    return ret;
}
#endif

/* NVENC / AMF / x264: returns writable NV12 planes in system memory. */
int ud_venc_sw_begin_frame(UdVideoEncoder *e, uint8_t **y, int *y_stride, uint8_t **uv, int *uv_stride)
{
    int ret;
    if (e->frames || e->src_format != UD_FMT_NV12)
        return AVERROR(EINVAL);
    if ((ret = av_frame_make_writable(e->frame)) < 0)
        return ret;
    *y = e->frame->data[0];
    *y_stride = e->frame->linesize[0];
    *uv = e->frame->data[1];
    *uv_stride = e->frame->linesize[1];
    e->frame_pending = 1;
    return 0;
}

int ud_venc_submit(UdVideoEncoder *e, int64_t pts_us, int force_idr)
{
    int ret;
    if (!e->frame_pending)
        return AVERROR(EINVAL);
    e->frame_pending = 0;
    av_frame_unref(e->mapped); /* QSV: end the D3D11 write mapping */
    e->frame->pts = pts_us;
    e->frame->pict_type = force_idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    ret = avcodec_send_frame(e->ctx, e->frame);
    if (e->frames)
        av_frame_unref(e->frame); /* the encoder holds its own reference */
    return ret;
}

/* 0 = packet returned (valid until the next call), 1 = needs more input, <0 = error. */
int ud_venc_receive(UdVideoEncoder *e, UdPacket *out)
{
    int ret;
    av_packet_unref(e->pkt);
    ret = avcodec_receive_packet(e->ctx, e->pkt);
    if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF)
        return 1;
    if (ret < 0)
        return ret;
    out->data = e->pkt->data;
    out->size = e->pkt->size;
    out->pts = e->pkt->pts;
    out->keyframe = (e->pkt->flags & AV_PKT_FLAG_KEY) != 0;
#ifndef _WIN32
    ud_awake_kick(e->awake);
#endif
    return 0;
}

/* ------------------------------------------------------------------------ */
/* Audio (Opus)                                                             */
/* ------------------------------------------------------------------------ */

void ud_aenc_close(UdAudioEncoder *e)
{
    if (!e)
        return;
    av_frame_free(&e->frame);
    av_packet_free(&e->pkt);
    avcodec_free_context(&e->ctx);
    av_free(e);
}

int ud_aenc_open(int sample_rate, int channels, int bitrate, int frame_ms,
                 UdAudioEncoder **out, int *frame_size, char *err, int errlen)
{
    const AVCodec *codec = avcodec_find_encoder_by_name("libopus");
    UdAudioEncoder *e;
    AVDictionary *opts = NULL;
    char dur[16];
    int ret;

    *out = NULL;
    if (err && errlen > 0)
        err[0] = 0;
    if (!codec) {
        snprintf(err, (size_t)errlen, "this FFmpeg build has no libopus encoder");
        return AVERROR_ENCODER_NOT_FOUND;
    }
    e = av_mallocz(sizeof *e);
    if (!e)
        return AVERROR(ENOMEM);
    e->channels = channels;
    e->ctx = avcodec_alloc_context3(codec);
    e->frame = av_frame_alloc();
    e->pkt = av_packet_alloc();
    if (!e->ctx || !e->frame || !e->pkt) {
        ret = AVERROR(ENOMEM);
        set_err(err, errlen, "alloc", ret);
        goto fail;
    }
    e->ctx->sample_rate = sample_rate;
    av_channel_layout_default(&e->ctx->ch_layout, channels);
    e->ctx->sample_fmt = AV_SAMPLE_FMT_FLT;
    e->ctx->bit_rate = bitrate;
    e->ctx->time_base = (AVRational){1, sample_rate};
    snprintf(dur, sizeof dur, "%d", frame_ms);
    av_dict_set(&opts, "application", "lowdelay", 0);
    av_dict_set(&opts, "frame_duration", dur, 0);
    ret = avcodec_open2(e->ctx, codec, &opts);
    av_dict_free(&opts);
    if (ret < 0) {
        set_err(err, errlen, "avcodec_open2(libopus)", ret);
        goto fail;
    }
    e->frame->nb_samples = e->ctx->frame_size;
    e->frame->format = AV_SAMPLE_FMT_FLT;
    e->frame->sample_rate = sample_rate;
    if ((ret = av_channel_layout_copy(&e->frame->ch_layout, &e->ctx->ch_layout)) < 0 ||
        (ret = av_frame_get_buffer(e->frame, 0)) < 0) {
        set_err(err, errlen, "audio frame alloc", ret);
        goto fail;
    }
    *frame_size = e->ctx->frame_size;
    *out = e;
    return 0;

fail:
    ud_aenc_close(e);
    return ret;
}

int ud_aenc_submit(UdAudioEncoder *e, const float *interleaved, int nb_samples, int64_t pts)
{
    int ret;
    if (nb_samples != e->frame->nb_samples)
        return AVERROR(EINVAL);
    if ((ret = av_frame_make_writable(e->frame)) < 0)
        return ret;
    memcpy(e->frame->data[0], interleaved, (size_t)nb_samples * (size_t)e->channels * sizeof(float));
    e->frame->pts = pts;
    return avcodec_send_frame(e->ctx, e->frame);
}

int ud_aenc_receive(UdAudioEncoder *e, UdPacket *out)
{
    int ret;
    av_packet_unref(e->pkt);
    ret = avcodec_receive_packet(e->ctx, e->pkt);
    if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF)
        return 1;
    if (ret < 0)
        return ret;
    out->data = e->pkt->data;
    out->size = e->pkt->size;
    out->pts = e->pkt->pts;
    out->keyframe = 0;
    return 0;
}
