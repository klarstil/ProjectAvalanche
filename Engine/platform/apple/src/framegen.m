// Project Avalanche tvOS patch (HDR/EDR + MetalFX, PR-3 S-01); shared Apple platform bridge for tvOS and macOS.
//
// The MetalFX bridge (MTLFXFrameInterpolator / MTLFXTemporalScaler). The Rust side (`render/framegen.rs`) calls these
// C entry points with raw Metal object pointers obtained through `wgpu-hal`'s `as_hal` accessors (T56): the device,
// command queue/command buffer, and the textures of the frame. Every entry point is gated on runtime availability and
// a nil scaler/interpolator is returned when the device does not support MetalFX, so the game keeps its SDR path on
// older systems. The tvOS Simulator SDK has no MetalFX framework: `__has_include` compiles the bridge as unsupported
// no-ops there, and the device SDK weak-links MetalFX (project.yml.tmpl).

#import <Metal/Metal.h>
#if __has_include(<MetalFX/MetalFX.h>)
#import <MetalFX/MetalFX.h>
#define AVALANCHE_HAVE_METALFX 1
#else
#define AVALANCHE_HAVE_METALFX 0
#endif

// MetalFX frame interpolation arrived on macOS 26.0 and tvOS 27.2; the macOS 27.0-only content properties and matrices
// are used by the interpolator. Keep one availability predicate per platform.
#if defined(TARGET_OS_OSX) && TARGET_OS_OSX
#define AVALANCHE_METALFX_AVAILABLE @available(macOS 27.0, *)
#define AVALANCHE_METAL4FX_AVAILABLE @available(macOS 27.0, *)
#define AVALANCHE_METAL_CAPTURE_AVAILABLE @available(macOS 10.15, *)
#else
#define AVALANCHE_METALFX_AVAILABLE @available(tvOS 27.2, *)
#define AVALANCHE_METAL4FX_AVAILABLE @available(tvOS 27.2, *)
#define AVALANCHE_METAL_CAPTURE_AVAILABLE @available(tvOS 13.0, *)
#endif

// The per-stage GPU durations of the raw MetalFX command buffers (0 real/temporal, 1 interpolator, 2 spatial).
#define AVALANCHE_FX_STAGES 3

typedef struct AvalancheMetalFxSupport {
    int temporal_scaler;
    int frame_interpolator;
    int metal4_fx;
} AvalancheMetalFxSupport;

#if AVALANCHE_HAVE_METALFX

#include <stdint.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <simd/simd.h>

static _Atomic uint64_t avalanche_scaler_gpu_count = 0;
static _Atomic uint64_t avalanche_scaler_gpu_sum_ns = 0;
static _Atomic uint64_t avalanche_scaler_gpu_max_ns = 0;
static _Atomic uint64_t avalanche_frame_gpu_count = 0;
static _Atomic uint64_t avalanche_frame_gpu_sum_ns = 0;
static _Atomic uint64_t avalanche_frame_gpu_max_ns = 0;

static _Atomic uint64_t avalanche_stage_gpu_count[AVALANCHE_FX_STAGES] = {0};
static _Atomic uint64_t avalanche_stage_gpu_sum_ns[AVALANCHE_FX_STAGES] = {0};
static _Atomic uint64_t avalanche_stage_gpu_max_ns[AVALANCHE_FX_STAGES] = {0};

static int avalanche_profiling(void) {
    static _Atomic int state = -1;
    int current = atomic_load(&state);
    if (current < 0) {
        const char *profile = getenv("SSX_FRAMEGEN_PROFILE");
        const char *tsv = getenv("SSX_FRAMEGEN_TSV");
        int on = (profile != NULL && profile[0] != '\0') || (tsv != NULL && tsv[0] != '\0');
        atomic_store(&state, on ? 1 : 0);
        return on;
    }
    return current > 0;
}

static void avalanche_note_stage_ns(int stage, uint64_t ns) {
    if (stage < 0 || stage >= AVALANCHE_FX_STAGES) {
        return;
    }
    atomic_fetch_add(&avalanche_stage_gpu_count[stage], 1);
    atomic_fetch_add(&avalanche_stage_gpu_sum_ns[stage], ns);
    uint64_t previous = atomic_load(&avalanche_stage_gpu_max_ns[stage]);
    while (ns > previous && !atomic_compare_exchange_weak(&avalanche_stage_gpu_max_ns[stage], &previous, ns)) {
    }
}

void avalanche_framegen_take_stage_gpu_stats(uint64_t *counts,
                                             uint64_t *sums,
                                             uint64_t *maxes) {
    for (int i = 0; i < AVALANCHE_FX_STAGES; i++) {
        if (counts != NULL) {
            counts[i] = atomic_exchange(&avalanche_stage_gpu_count[i], 0);
        }
        if (sums != NULL) {
            sums[i] = atomic_exchange(&avalanche_stage_gpu_sum_ns[i], 0);
        }
        if (maxes != NULL) {
            maxes[i] = atomic_exchange(&avalanche_stage_gpu_max_ns[i], 0);
        }
    }
}

// An optional `MTLCaptureManager` hook: `SSX_METAL_CAPTURE=<path>` captures `SSX_METAL_CAPTURE_FRAMES` frames
// (default 10) starting at `SSX_METAL_CAPTURE_FRAME` (default 120) to a `.gputrace` document.
static void avalanche_capture_tick(id<MTLDevice> device) {
    static int initialized = 0;
    static int enabled = 0;
    static int start = 120;
    static int frames = 10;
    static int frame = 0;
    static NSURL *url = nil;
    if (!initialized) {
        initialized = 1;
        const char *path = getenv("SSX_METAL_CAPTURE");
        if (path != NULL && path[0] != '\0') {
            enabled = 1;
            NSString *string = [NSString stringWithUTF8String:path];
            url = [NSURL fileURLWithPath:string];
            const char *s = getenv("SSX_METAL_CAPTURE_FRAME");
            if (s != NULL && s[0] != '\0') {
                start = atoi(s);
            }
            const char *n = getenv("SSX_METAL_CAPTURE_FRAMES");
            if (n != NULL && n[0] != '\0') {
                frames = atoi(n);
            }
        }
    }
    if (!enabled) {
        return;
    }
    frame++;
    if (AVALANCHE_METAL_CAPTURE_AVAILABLE) {
        MTLCaptureManager *manager = [MTLCaptureManager sharedCaptureManager];
        if (frame == start) {
            [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
            MTLCaptureDescriptor *descriptor = [[MTLCaptureDescriptor alloc] init];
            descriptor.captureObject = device;
            descriptor.destination = MTLCaptureDestinationGPUTraceDocument;
            descriptor.outputURL = url;
            NSError *error = nil;
            if ([manager startCaptureWithDescriptor:descriptor error:&error]) {
                NSLog(@"[Project Avalanche] Metal capture started at frame %d -> %@", frame, url.path);
            } else {
                NSLog(@"[Project Avalanche] Metal capture failed at frame %d: %@", frame, error);
                enabled = 0;
            }
        } else if (frame >= start + frames && manager.isCapturing) {
            [manager stopCapture];
            NSLog(@"[Project Avalanche] Metal capture stopped at frame %d", frame);
            enabled = 0;
        }
    }
}

static void avalanche_note_gpu_sample(_Atomic uint64_t *count,
                                      _Atomic uint64_t *sum_ns,
                                      _Atomic uint64_t *max_ns,
                                      uint64_t ns) {
    atomic_fetch_add(count, 1);
    atomic_fetch_add(sum_ns, ns);
    uint64_t previous = atomic_load(max_ns);
    while (ns > previous && !atomic_compare_exchange_weak(max_ns, &previous, ns)) {
    }
}

static void avalanche_take_gpu_stats(_Atomic uint64_t *count,
                                     _Atomic uint64_t *sum_ns,
                                     _Atomic uint64_t *max_ns,
                                     uint64_t *out_count,
                                     uint64_t *out_sum_ns,
                                     uint64_t *out_max_ns) {
    if (out_count != NULL) {
        *out_count = atomic_exchange(count, 0);
    }
    if (out_sum_ns != NULL) {
        *out_sum_ns = atomic_exchange(sum_ns, 0);
    }
    if (out_max_ns != NULL) {
        *out_max_ns = atomic_exchange(max_ns, 0);
    }
}

void avalanche_framegen_temporal_scaler_take_gpu_stats(uint64_t *count,
                                                       uint64_t *sum_ns,
                                                       uint64_t *max_ns) {
    avalanche_take_gpu_stats(&avalanche_scaler_gpu_count,
                             &avalanche_scaler_gpu_sum_ns,
                             &avalanche_scaler_gpu_max_ns,
                             count,
                             sum_ns,
                             max_ns);
}

void avalanche_framegen_frame_take_gpu_stats(uint64_t *count,
                                             uint64_t *sum_ns,
                                             uint64_t *max_ns) {
    avalanche_take_gpu_stats(&avalanche_frame_gpu_count,
                             &avalanche_frame_gpu_sum_ns,
                             &avalanche_frame_gpu_max_ns,
                             count,
                             sum_ns,
                             max_ns);
}

static void avalanche_note_scaler_gpu_ns(uint64_t ns) {
    avalanche_note_gpu_sample(&avalanche_scaler_gpu_count,
                              &avalanche_scaler_gpu_sum_ns,
                              &avalanche_scaler_gpu_max_ns,
                              ns);
}

static void avalanche_note_frame_gpu_ns(uint64_t ns) {
    avalanche_note_gpu_sample(&avalanche_frame_gpu_count,
                              &avalanche_frame_gpu_sum_ns,
                              &avalanche_frame_gpu_max_ns,
                              ns);
}

AvalancheMetalFxSupport avalanche_framegen_supports(void *device) {
    AvalancheMetalFxSupport out = {0, 0, 0};
    if (device == NULL) {
        return out;
    }
    id<MTLDevice> dev = (__bridge id<MTLDevice>)device;
    if (AVALANCHE_METALFX_AVAILABLE) {
        out.temporal_scaler = [MTLFXTemporalScalerDescriptor supportsDevice:dev] ? 1 : 0;
        out.frame_interpolator = [MTLFXFrameInterpolatorDescriptor supportsDevice:dev] ? 1 : 0;
        if (AVALANCHE_METAL4FX_AVAILABLE) {
            out.metal4_fx = [MTLFXTemporalScalerDescriptor supportsMetal4FX:dev] &&
                                    [MTLFXFrameInterpolatorDescriptor supportsMetal4FX:dev]
                                ? 1
                                : 0;
        }
    }
    return out;
}

void *avalanche_framegen_temporal_scaler_create(void *device,
                                                int input_width,
                                                int input_height,
                                                int output_width,
                                                int output_height,
                                                int color_format,
                                                int depth_format,
                                                int motion_format) {
    if (device == NULL) {
        return NULL;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLDevice> dev = (__bridge id<MTLDevice>)device;
        MTLFXTemporalScalerDescriptor *desc = [[MTLFXTemporalScalerDescriptor alloc] init];
        desc.colorTextureFormat = (MTLPixelFormat)color_format;
        desc.depthTextureFormat = (MTLPixelFormat)depth_format;
        desc.motionTextureFormat = (MTLPixelFormat)motion_format;
        desc.outputTextureFormat = (MTLPixelFormat)color_format;
        desc.inputWidth = (NSUInteger)input_width;
        desc.inputHeight = (NSUInteger)input_height;
        desc.outputWidth = (NSUInteger)output_width;
        desc.outputHeight = (NSUInteger)output_height;
        desc.inputContentPropertiesEnabled = YES;
        desc.inputContentMinScale = 1.0f;
        desc.inputContentMaxScale = 1.0f;
        id<MTLFXTemporalScaler> scaler = [desc newTemporalScalerWithDevice:dev];
        if (scaler == nil) {
            return NULL;
        }
        scaler.inputContentWidth = (NSUInteger)input_width;
        scaler.inputContentHeight = (NSUInteger)input_height;
        scaler.depthReversed = YES;
        return (__bridge_retained void *)scaler;
    }
    return NULL;
}

void avalanche_framegen_temporal_scaler_destroy(void *scaler) {
    if (scaler != NULL) {
        id<MTLFXTemporalScaler> s = (__bridge_transfer id<MTLFXTemporalScaler>)scaler;
        (void)s;
    }
}

void avalanche_framegen_temporal_scaler_set_content(void *scaler, int width, int height) {
    if (scaler == NULL) {
        return;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLFXTemporalScaler> s = (__bridge id<MTLFXTemporalScaler>)scaler;
        s.inputContentWidth = (NSUInteger)width;
        s.inputContentHeight = (NSUInteger)height;
    }
}

void avalanche_framegen_temporal_scaler_encode(void *scaler,
                                               void *command_buffer,
                                               void *color,
                                               void *depth,
                                               void *motion,
                                               void *output,
                                               float jitter_x,
                                               float jitter_y,
                                               int reset,
                                               float motion_scale_x,
                                               float motion_scale_y) {
    if (scaler == NULL || command_buffer == NULL) {
        return;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLFXTemporalScaler> s = (__bridge id<MTLFXTemporalScaler>)scaler;
        id<MTLCommandBuffer> cb = (__bridge id<MTLCommandBuffer>)command_buffer;
        s.colorTexture = (__bridge id<MTLTexture>)color;
        s.depthTexture = (__bridge id<MTLTexture>)depth;
        s.motionTexture = (__bridge id<MTLTexture>)motion;
        s.outputTexture = (__bridge id<MTLTexture>)output;
        s.jitterOffsetX = jitter_x;
        s.jitterOffsetY = jitter_y;
        s.motionVectorScaleX = motion_scale_x;
        s.motionVectorScaleY = motion_scale_y;
        s.reset = reset != 0 ? YES : NO;
        s.depthReversed = YES;
        [s encodeToCommandBuffer:cb];
    }
}

void avalanche_framegen_temporal_scaler_submit(void *queue,
                                               void *scaler,
                                               void *color,
                                               void *depth,
                                               void *motion,
                                               void *output,
                                               float jitter_x,
                                               float jitter_y,
                                               int reset,
                                               float motion_scale_x,
                                               float motion_scale_y) {
    if (queue == NULL || scaler == NULL) {
        return;
    }
    id<MTLCommandQueue> q = (__bridge id<MTLCommandQueue>)queue;
    @autoreleasepool {
        avalanche_capture_tick(q.device);
        id<MTLCommandBuffer> cb = [q commandBuffer];
        if (cb == nil) {
            return;
        }
        cb.label = @"ssx_framegen_temporal";
        avalanche_framegen_temporal_scaler_encode(scaler,
                                                  (__bridge void *)cb,
                                                  color,
                                                  depth,
                                                  motion,
                                                  output,
                                                  jitter_x,
                                                  jitter_y,
                                                  reset,
                                                  motion_scale_x,
                                                  motion_scale_y);
        [cb addCompletedHandler:^(id<MTLCommandBuffer> buffer) {
          CFTimeInterval start = buffer.GPUStartTime;
          CFTimeInterval end = buffer.GPUEndTime;
          if (start > 0.0 && end >= start) {
              avalanche_note_scaler_gpu_ns((uint64_t)((end - start) * 1e9));
          }
        }];
        [cb commit];
    }
}

void avalanche_framegen_temporal_scaler_usage(void *scaler,
                                              unsigned long long *color,
                                              unsigned long long *depth,
                                              unsigned long long *motion,
                                              unsigned long long *output) {
    if (color != NULL) {
        *color = 0;
    }
    if (depth != NULL) {
        *depth = 0;
    }
    if (motion != NULL) {
        *motion = 0;
    }
    if (output != NULL) {
        *output = 0;
    }
    if (scaler == NULL) {
        return;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLFXTemporalScaler> s = (__bridge id<MTLFXTemporalScaler>)scaler;
        if (color != NULL) {
            *color = (unsigned long long)s.colorTextureUsage;
        }
        if (depth != NULL) {
            *depth = (unsigned long long)s.depthTextureUsage;
        }
        if (motion != NULL) {
            *motion = (unsigned long long)s.motionTextureUsage;
        }
        if (output != NULL) {
            *output = (unsigned long long)s.outputTextureUsage;
        }
    }
}

void *avalanche_framegen_interpolator_create(void *device,
                                             int input_width,
                                             int input_height,
                                             int output_width,
                                             int output_height,
                                             int color_format,
                                             int output_format,
                                             int depth_format,
                                             int motion_format,
                                             int ui_format,
                                             int requires_prev_color) {
    if (device == NULL) {
        return NULL;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLDevice> dev = (__bridge id<MTLDevice>)device;
        MTLFXFrameInterpolatorDescriptor *desc = [[MTLFXFrameInterpolatorDescriptor alloc] init];
        desc.colorTextureFormat = (MTLPixelFormat)color_format;
        desc.outputTextureFormat = (MTLPixelFormat)output_format;
        [desc setUITextureFormat:(MTLPixelFormat)ui_format];
        desc.requiresPrevColorTexture = requires_prev_color != 0 ? YES : NO;
        desc.inputWidth = (NSUInteger)input_width;
        desc.inputHeight = (NSUInteger)input_height;
        desc.outputWidth = (NSUInteger)output_width;
        desc.outputHeight = (NSUInteger)output_height;
        desc.depthTextureFormat = (MTLPixelFormat)depth_format;
        desc.motionTextureFormat = (MTLPixelFormat)motion_format;
        id<MTLFXFrameInterpolator> interp = [desc newFrameInterpolatorWithDevice:dev];
        if (interp == nil) {
            return NULL;
        }
        interp.depthReversed = YES;
        interp.worldToViewMatrix = matrix_identity_float4x4;
        interp.viewToClipMatrix = matrix_identity_float4x4;
        return (__bridge_retained void *)interp;
    }
    return NULL;
}

void *avalanche_framegen_spatial_scaler_create(void *device,
                                               int input_width,
                                               int input_height,
                                               int output_width,
                                               int output_height,
                                               int color_format,
                                               int output_format) {
    if (device == NULL) {
        return NULL;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLDevice> dev = (__bridge id<MTLDevice>)device;
        MTLFXSpatialScalerDescriptor *desc = [[MTLFXSpatialScalerDescriptor alloc] init];
        desc.colorTextureFormat = (MTLPixelFormat)color_format;
        desc.outputTextureFormat = (MTLPixelFormat)output_format;
        desc.inputWidth = (NSUInteger)input_width;
        desc.inputHeight = (NSUInteger)input_height;
        desc.outputWidth = (NSUInteger)output_width;
        desc.outputHeight = (NSUInteger)output_height;
        desc.colorProcessingMode = MTLFXSpatialScalerColorProcessingModeLinear;
        id<MTLFXSpatialScaler> scaler = [desc newSpatialScalerWithDevice:dev];
        if (scaler == nil) {
            return NULL;
        }
        scaler.inputContentWidth = (NSUInteger)input_width;
        scaler.inputContentHeight = (NSUInteger)input_height;
        return (__bridge_retained void *)scaler;
    }
    return NULL;
}

void avalanche_framegen_spatial_scaler_destroy(void *scaler) {
    if (scaler != NULL) {
        id<MTLFXSpatialScaler> s = (__bridge_transfer id<MTLFXSpatialScaler>)scaler;
        (void)s;
    }
}

void avalanche_framegen_interpolator_destroy(void *interp) {
    if (interp != NULL) {
        id<MTLFXFrameInterpolator> i = (__bridge_transfer id<MTLFXFrameInterpolator>)interp;
        (void)i;
    }
}

void avalanche_framegen_interpolator_encode(void *interp,
                                            void *command_buffer,
                                            void *color,
                                            void *prev_color,
                                            void *depth,
                                            void *motion,
                                            void *ui,
                                            void *output,
                                            float delta_time,
                                            float near_plane,
                                            float far_plane,
                                            float fov_degrees,
                                            float aspect,
                                            float jitter_x,
                                            float jitter_y,
                                            int reset_history,
                                            int ui_composited,
                                            float motion_scale_x,
                                            float motion_scale_y) {
    if (interp == NULL || command_buffer == NULL) {
        return;
    }
    if (AVALANCHE_METALFX_AVAILABLE) {
        id<MTLFXFrameInterpolator> i = (__bridge id<MTLFXFrameInterpolator>)interp;
        id<MTLCommandBuffer> cb = (__bridge id<MTLCommandBuffer>)command_buffer;
        i.colorTexture = (__bridge id<MTLTexture>)color;
        i.prevColorTexture = prev_color != NULL ? (__bridge id<MTLTexture>)prev_color : nil;
        i.depthTexture = (__bridge id<MTLTexture>)depth;
        i.motionTexture = (__bridge id<MTLTexture>)motion;
        [i setUITexture:(ui != NULL ? (__bridge id<MTLTexture>)ui : nil)];
        i.outputTexture = (__bridge id<MTLTexture>)output;
        i.deltaTime = delta_time;
        i.nearPlane = near_plane;
        i.farPlane = far_plane;
        i.fieldOfView = fov_degrees;
        i.aspectRatio = aspect;
        i.jitterOffsetX = jitter_x;
        i.jitterOffsetY = jitter_y;
        i.motionVectorScaleX = motion_scale_x;
        i.motionVectorScaleY = motion_scale_y;
        i.shouldResetHistory = reset_history != 0 ? YES : NO;
        [i setIsUITextureComposited:(ui_composited != 0 ? YES : NO)];
        i.depthReversed = YES;
        [i encodeToCommandBuffer:cb];
    }
}

static void avalanche_encode_temporal_stage(id<MTLCommandBuffer> cb,
                                            void *temporal,
                                            void *color,
                                            void *depth,
                                            void *motion,
                                            void *real_output,
                                            float jitter_x,
                                            float jitter_y,
                                            int reset,
                                            float motion_scale_x,
                                            float motion_scale_y) {
    if (AVALANCHE_METALFX_AVAILABLE) {
        if (temporal != NULL) {
            id<MTLFXTemporalScaler> s = (__bridge id<MTLFXTemporalScaler>)temporal;
            s.colorTexture = (__bridge id<MTLTexture>)color;
            s.depthTexture = (__bridge id<MTLTexture>)depth;
            s.motionTexture = (__bridge id<MTLTexture>)motion;
            s.outputTexture = (__bridge id<MTLTexture>)real_output;
            s.jitterOffsetX = jitter_x;
            s.jitterOffsetY = jitter_y;
            s.motionVectorScaleX = motion_scale_x;
            s.motionVectorScaleY = motion_scale_y;
            s.reset = reset != 0 ? YES : NO;
            s.depthReversed = YES;
            [s encodeToCommandBuffer:cb];
            return;
        }
        if (color != NULL && real_output != NULL && color != real_output) {
            id<MTLTexture> src = (__bridge id<MTLTexture>)color;
            id<MTLTexture> dst = (__bridge id<MTLTexture>)real_output;
            if (src.width == dst.width && src.height == dst.height) {
                id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
                blit.label = @"ssx_framegen_copy_real";
                [blit copyFromTexture:src
                          sourceSlice:0
                          sourceLevel:0
                         sourceOrigin:MTLOriginMake(0, 0, 0)
                           sourceSize:MTLSizeMake(src.width, src.height, 1)
                            toTexture:dst
                     destinationSlice:0
                     destinationLevel:0
                    destinationOrigin:MTLOriginMake(0, 0, 0)];
                [blit endEncoding];
            }
        }
    }
}

static void avalanche_encode_interp_stage(id<MTLCommandBuffer> cb,
                                          void *interp,
                                          void *color,
                                          void *prev_color,
                                          void *depth,
                                          void *motion,
                                          void *interp_output,
                                          float delta_time,
                                          float near_plane,
                                          float far_plane,
                                          float fov_degrees,
                                          float aspect,
                                          float jitter_x,
                                          float jitter_y,
                                          int reset,
                                          float motion_scale_x,
                                          float motion_scale_y) {
    avalanche_framegen_interpolator_encode(interp,
                                           (__bridge void *)cb,
                                           color,
                                           prev_color,
                                           depth,
                                           motion,
                                           NULL,
                                           interp_output,
                                           delta_time,
                                           near_plane,
                                           far_plane,
                                           fov_degrees,
                                           aspect,
                                           jitter_x,
                                           jitter_y,
                                           reset,
                                           0,
                                           motion_scale_x,
                                           motion_scale_y);
}

static void avalanche_encode_spatial_stage(id<MTLCommandBuffer> cb,
                                           void *spatial,
                                           void *input,
                                           void *output) {
    if (AVALANCHE_METALFX_AVAILABLE) {
        if (spatial != NULL && output != NULL) {
            id<MTLFXSpatialScaler> sp = (__bridge id<MTLFXSpatialScaler>)spatial;
            sp.colorTexture = (__bridge id<MTLTexture>)input;
            sp.inputContentWidth = sp.inputWidth;
            sp.inputContentHeight = sp.inputHeight;
            sp.outputTexture = (__bridge id<MTLTexture>)output;
            [sp encodeToCommandBuffer:cb];
        }
    }
}

static void avalanche_commit_stage(id<MTLCommandQueue> q,
                                   NSString *label,
                                   int stage,
                                   void (^encode)(id<MTLCommandBuffer>)) {
    id<MTLCommandBuffer> cb = [q commandBuffer];
    if (cb == nil) {
        return;
    }
    cb.label = label;
    encode(cb);
    [cb addCompletedHandler:^(id<MTLCommandBuffer> buffer) {
      CFTimeInterval start = buffer.GPUStartTime;
      CFTimeInterval end = buffer.GPUEndTime;
      if (start > 0.0 && end >= start) {
          uint64_t ns = (uint64_t)((end - start) * 1e9);
          avalanche_note_stage_ns(stage, ns);
          avalanche_note_frame_gpu_ns(ns);
      }
    }];
    [cb commit];
}

void avalanche_framegen_frame_submit(void *queue,
                                     void *temporal,
                                     void *color,
                                     void *prev_color,
                                     void *depth,
                                     void *motion,
                                     void *real_output,
                                     float jitter_x,
                                     float jitter_y,
                                     int temporal_reset,
                                     float motion_scale_x,
                                     float motion_scale_y,
                                     void *interp,
                                     void *interp_output,
                                     float delta_time,
                                     float near_plane,
                                     float far_plane,
                                     float fov_degrees,
                                     float aspect,
                                     int interp_reset,
                                     void *spatial,
                                     void *spatial_output) {
    if (queue == NULL) {
        return;
    }
    id<MTLCommandQueue> q = (__bridge id<MTLCommandQueue>)queue;
    @autoreleasepool {
        avalanche_capture_tick(q.device);
        if (avalanche_profiling()) {
            avalanche_commit_stage(q, @"ssx_framegen_real", 0, ^(id<MTLCommandBuffer> cb) {
              avalanche_encode_temporal_stage(cb,
                                              temporal,
                                              color,
                                              depth,
                                              motion,
                                              real_output,
                                              jitter_x,
                                              jitter_y,
                                              temporal_reset,
                                              motion_scale_x,
                                              motion_scale_y);
            });
            if (interp != NULL) {
                avalanche_commit_stage(q, @"ssx_framegen_interp", 1, ^(id<MTLCommandBuffer> cb) {
                  avalanche_encode_interp_stage(cb,
                                                interp,
                                                real_output,
                                                prev_color,
                                                depth,
                                                motion,
                                                interp_output,
                                                delta_time,
                                                near_plane,
                                                far_plane,
                                                fov_degrees,
                                                aspect,
                                                jitter_x,
                                                jitter_y,
                                                interp_reset,
                                                motion_scale_x,
                                                motion_scale_y);
                });
                if (spatial != NULL && spatial_output != NULL) {
                    avalanche_commit_stage(q, @"ssx_framegen_spatial", 2, ^(id<MTLCommandBuffer> cb) {
                      avalanche_encode_spatial_stage(cb, spatial, interp_output, spatial_output);
                    });
                }
            }
            return;
        }
        id<MTLCommandBuffer> cb = [q commandBuffer];
        if (cb == nil) {
            return;
        }
        cb.label = @"ssx_framegen_frame";
        if (AVALANCHE_METALFX_AVAILABLE) {
            avalanche_encode_temporal_stage(cb,
                                            temporal,
                                            color,
                                            depth,
                                            motion,
                                            real_output,
                                            jitter_x,
                                            jitter_y,
                                            temporal_reset,
                                            motion_scale_x,
                                            motion_scale_y);
            if (interp != NULL) {
                avalanche_encode_interp_stage(cb,
                                              interp,
                                              real_output,
                                              prev_color,
                                              depth,
                                              motion,
                                              interp_output,
                                              delta_time,
                                              near_plane,
                                              far_plane,
                                              fov_degrees,
                                              aspect,
                                              jitter_x,
                                              jitter_y,
                                              interp_reset,
                                              motion_scale_x,
                                              motion_scale_y);
                if (spatial != NULL && spatial_output != NULL) {
                    avalanche_encode_spatial_stage(cb, spatial, interp_output, spatial_output);
                }
            }
        }
        [cb addCompletedHandler:^(id<MTLCommandBuffer> buffer) {
          CFTimeInterval start = buffer.GPUStartTime;
          CFTimeInterval end = buffer.GPUEndTime;
          if (start > 0.0 && end >= start) {
              avalanche_note_frame_gpu_ns((uint64_t)((end - start) * 1e9));
          }
        }];
        [cb commit];
    }
}

#else

AvalancheMetalFxSupport avalanche_framegen_supports(void *device) {
    (void)device;
    AvalancheMetalFxSupport out = {0, 0, 0};
    return out;
}

void *avalanche_framegen_temporal_scaler_create(void *device,
                                                int input_width,
                                                int input_height,
                                                int output_width,
                                                int output_height,
                                                int color_format,
                                                int depth_format,
                                                int motion_format) {
    (void)device;
    (void)input_width;
    (void)input_height;
    (void)output_width;
    (void)output_height;
    (void)color_format;
    (void)depth_format;
    (void)motion_format;
    return NULL;
}

void avalanche_framegen_temporal_scaler_destroy(void *scaler) {
    (void)scaler;
}

void avalanche_framegen_temporal_scaler_set_content(void *scaler, int width, int height) {
    (void)scaler;
    (void)width;
    (void)height;
}

void avalanche_framegen_temporal_scaler_encode(void *scaler,
                                               void *command_buffer,
                                               void *color,
                                               void *depth,
                                               void *motion,
                                               void *output,
                                               float jitter_x,
                                               float jitter_y,
                                               int reset,
                                               float motion_scale_x,
                                               float motion_scale_y) {
    (void)scaler;
    (void)command_buffer;
    (void)color;
    (void)depth;
    (void)motion;
    (void)output;
    (void)jitter_x;
    (void)jitter_y;
    (void)reset;
    (void)motion_scale_x;
    (void)motion_scale_y;
}

void avalanche_framegen_temporal_scaler_submit(void *queue,
                                               void *scaler,
                                               void *color,
                                               void *depth,
                                               void *motion,
                                               void *output,
                                               float jitter_x,
                                               float jitter_y,
                                               int reset,
                                               float motion_scale_x,
                                               float motion_scale_y) {
    (void)queue;
    (void)scaler;
    (void)color;
    (void)depth;
    (void)motion;
    (void)output;
    (void)jitter_x;
    (void)jitter_y;
    (void)reset;
    (void)motion_scale_x;
    (void)motion_scale_y;
}

void avalanche_framegen_temporal_scaler_usage(void *scaler,
                                              unsigned long long *color,
                                              unsigned long long *depth,
                                              unsigned long long *motion,
                                              unsigned long long *output) {
    (void)scaler;
    if (color != NULL) {
        *color = 0;
    }
    if (depth != NULL) {
        *depth = 0;
    }
    if (motion != NULL) {
        *motion = 0;
    }
    if (output != NULL) {
        *output = 0;
    }
}

void avalanche_framegen_temporal_scaler_take_gpu_stats(uint64_t *count,
                                                       uint64_t *sum_ns,
                                                       uint64_t *max_ns) {
    if (count != NULL) {
        *count = 0;
    }
    if (sum_ns != NULL) {
        *sum_ns = 0;
    }
    if (max_ns != NULL) {
        *max_ns = 0;
    }
}

void *avalanche_framegen_interpolator_create(void *device,
                                             int input_width,
                                             int input_height,
                                             int output_width,
                                             int output_height,
                                             int color_format,
                                             int output_format,
                                             int depth_format,
                                             int motion_format,
                                             int ui_format,
                                             int requires_prev_color) {
    (void)device;
    (void)input_width;
    (void)input_height;
    (void)output_width;
    (void)output_height;
    (void)color_format;
    (void)output_format;
    (void)depth_format;
    (void)motion_format;
    (void)ui_format;
    (void)requires_prev_color;
    return NULL;
}

void avalanche_framegen_interpolator_destroy(void *interp) {
    (void)interp;
}

void avalanche_framegen_interpolator_encode(void *interp,
                                            void *command_buffer,
                                            void *color,
                                            void *prev_color,
                                            void *depth,
                                            void *motion,
                                            void *ui,
                                            void *output,
                                            float delta_time,
                                            float near_plane,
                                            float far_plane,
                                            float fov_degrees,
                                            float aspect,
                                            float jitter_x,
                                            float jitter_y,
                                            int reset_history,
                                            int ui_composited,
                                            float motion_scale_x,
                                            float motion_scale_y) {
    (void)interp;
    (void)command_buffer;
    (void)color;
    (void)prev_color;
    (void)depth;
    (void)motion;
    (void)ui;
    (void)output;
    (void)delta_time;
    (void)near_plane;
    (void)far_plane;
    (void)fov_degrees;
    (void)aspect;
    (void)jitter_x;
    (void)jitter_y;
    (void)reset_history;
    (void)ui_composited;
    (void)motion_scale_x;
    (void)motion_scale_y;
}

void avalanche_framegen_frame_submit(void *queue,
                                     void *temporal,
                                     void *color,
                                     void *prev_color,
                                     void *depth,
                                     void *motion,
                                     void *real_output,
                                     float jitter_x,
                                     float jitter_y,
                                     int temporal_reset,
                                     float motion_scale_x,
                                     float motion_scale_y,
                                     void *interp,
                                     void *interp_output,
                                     float delta_time,
                                     float near_plane,
                                     float far_plane,
                                     float fov_degrees,
                                     float aspect,
                                     int interp_reset,
                                     void *spatial,
                                     void *spatial_output) {
    (void)queue;
    (void)temporal;
    (void)color;
    (void)prev_color;
    (void)depth;
    (void)motion;
    (void)real_output;
    (void)jitter_x;
    (void)jitter_y;
    (void)temporal_reset;
    (void)motion_scale_x;
    (void)motion_scale_y;
    (void)interp;
    (void)interp_output;
    (void)delta_time;
    (void)near_plane;
    (void)far_plane;
    (void)fov_degrees;
    (void)aspect;
    (void)interp_reset;
    (void)spatial;
    (void)spatial_output;
}

void *avalanche_framegen_spatial_scaler_create(void *device,
                                               int input_width,
                                               int input_height,
                                               int output_width,
                                               int output_height,
                                               int color_format,
                                               int output_format) {
    (void)device;
    (void)input_width;
    (void)input_height;
    (void)output_width;
    (void)output_height;
    (void)color_format;
    (void)output_format;
    return NULL;
}

void avalanche_framegen_spatial_scaler_destroy(void *scaler) {
    (void)scaler;
}

void avalanche_framegen_frame_take_gpu_stats(uint64_t *count,
                                             uint64_t *sum_ns,
                                             uint64_t *max_ns) {
    if (count != NULL) {
        *count = 0;
    }
    if (sum_ns != NULL) {
        *sum_ns = 0;
    }
    if (max_ns != NULL) {
        *max_ns = 0;
    }
}

void avalanche_framegen_take_stage_gpu_stats(uint64_t *counts,
                                             uint64_t *sums,
                                             uint64_t *maxes) {
    for (int i = 0; i < AVALANCHE_FX_STAGES; i++) {
        if (counts != NULL) {
            counts[i] = 0;
        }
        if (sums != NULL) {
            sums[i] = 0;
        }
        if (maxes != NULL) {
            maxes[i] = 0;
        }
    }
}

#endif
