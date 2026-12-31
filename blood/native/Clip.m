// VideoToolbox adapter for the Blood animated preview scheduler. No globals,
// UI state, files or network. One synchronous call owns a session and waits
// for all callbacks before returning, including cancellation and failure.
#import "Clip.h"
#import <VideoToolbox/VideoToolbox.h>
#include <pthread.h>
#include <string.h>
#include <stdlib.h>

extern void desk_clip_rgba(uint32_t *, size_t);

extern uint64_t desk_clip_plan(const uint64_t *, size_t, uint64_t *, size_t);
extern uint32_t desk_clip_submit(const uint8_t *, size_t, uint64_t, uint64_t);
extern uint64_t desk_clip_delay(uint64_t, uint64_t);
extern void desk_clip_schedule(uint64_t *, size_t);
extern uint64_t desk_clip_ready(const uint64_t *, size_t, uint64_t *, size_t, uint32_t);

enum { MaxFrames = 150 };
typedef struct {
    const WAClip *input;
    pthread_mutex_t lock;
    bool failed;
    size_t pending;
    uint32_t *rgba;
    size_t capacity;
    uint64_t frames[MaxFrames*3];
} Output;

static uint64_t ordered(int64_t pts) {
    return (uint64_t)pts ^ (UINT64_C(1)<<63);
}

// Never block on the animation mailbox inside a framework callback.
// Copy visible BGRA rows during the read-only lock. Hand the result
// to the caller's pixel store and keep only a slot number for later.
static uint32_t capture(Output *o, CVPixelBufferRef image) {
    if (CVPixelBufferGetPixelFormatType(image)!=kCVPixelFormatType_32BGRA) return 0;
    size_t width=CVPixelBufferGetWidth(image), height=CVPixelBufferGetHeight(image);
    size_t stride=CVPixelBufferGetBytesPerRow(image);
    if (!width || !height || width>16777216/height ||
        stride<width*4 || stride>PTRDIFF_MAX/height) return 0;
    const size_t count=width*height;
    if (count>o->capacity) {
        uint32_t *storage=realloc(o->rgba,count*sizeof(uint32_t));
        if (!storage) return 0;
        o->rgba=storage;
        o->capacity=count;
    }
    if (CVPixelBufferLockBaseAddress(image,kCVPixelBufferLock_ReadOnly)!=kCVReturnSuccess) return 0;
    const uint8_t *base=CVPixelBufferGetBaseAddress(image);
    if (base) {
        if (stride==width*4) memcpy(o->rgba,base,count*4);
        else for (size_t y=0;y<height;y++) memcpy(o->rgba+y*width,base+y*stride,width*4);
    }
    CVPixelBufferUnlockBaseAddress(image,kCVPixelBufferLock_ReadOnly);
    if (!base) return 0;
    desk_clip_rgba(o->rgba,count);
    uint32_t slot=o->input->capture(o->input->pixels,(const uint8_t *)o->rgba,width,height);
    // Some hardware returns the original resolution. Only retain a
    // preview-sized scratch buffer between callbacks.
    if (count>320*320) {
        free(o->rgba);
        o->rgba=NULL;
        o->capacity=0;
    }
    return slot;
}

static void receive(void *context, void *ref, OSStatus status, VTDecodeInfoFlags flags,
                    CVImageBufferRef image, CMTime pts, CMTime duration) {
    (void)ref;
    (void)flags;
    Output *o=context;
    pthread_mutex_lock(&o->lock);
    if (status || !image || o->pending>=MaxFrames) {
        o->failed=true;
    } else if (!o->failed) {
        uint32_t slot=capture(o,image);
        if (!slot) {
            o->failed=true;
        } else {
            uint64_t *dest=o->frames+3*o->pending++;
            dest[0]=ordered(pts.value);
            dest[1]=slot;
            dest[2]=desk_clip_delay(duration.value>0 ? duration.value : 0,
                                    duration.timescale>0 ? duration.timescale : 0);
        }
    }
    pthread_mutex_unlock(&o->lock);
}

static bool drain(VTDecompressionSessionRef session, Output *o, const uint64_t *expected,
                  size_t count, size_t *sent, bool final) {
    if (final && VTDecompressionSessionFinishDelayedFrames(session)) return false;
    if (VTDecompressionSessionWaitForAsynchronousFrames(session)) return false;
    // Transfer an owned batch under the callback lock. Never hold that
    // lock while publishing to the potentially blocked worker mailbox.
    uint64_t batch[MaxFrames*3];
    pthread_mutex_lock(&o->lock);
    if (o->failed || *sent>count) {
        pthread_mutex_unlock(&o->lock);
        return false;
    }
    uint64_t plan=desk_clip_ready(expected+*sent,count-*sent,o->frames,3*o->pending,final);
    size_t ready=plan&255;
    if (ready>o->pending || ready>count-*sent) {
        pthread_mutex_unlock(&o->lock);
        return false;
    }
    memcpy(batch,o->frames,3*ready*sizeof(uint64_t));
    o->pending-=ready;
    memmove(o->frames,o->frames+3*ready,3*o->pending*sizeof(uint64_t));
    pthread_mutex_unlock(&o->lock);
    for (size_t i=0;i<ready;i++) {
        const uint64_t *record=batch+3*i;
        if (!o->input->publish(o->input->source,(uint32_t)record[1],record[2])) return false;
    }
    if (plan&256) return false;
    *sent+=ready;
    return true;
}

// CoreMedia must own compressed data while an asynchronous decode is in
// flight. The borrowed demuxer slice expires at the very next read.
static bool submit(VTDecompressionSessionRef session, CMFormatDescriptionRef format,
                   WAClipPacket packet, int32_t timescale) {
    CMSampleTimingInfo timing={
        CMTimeMake(packet.duration,timescale),CMTimeMake(packet.pts,timescale),
        CMTimeMake(packet.dts,timescale)
    };
    CMBlockBufferRef block=NULL;
    CMSampleBufferRef sample=NULL;
    size_t n=packet.length;
    if (CMBlockBufferCreateWithMemoryBlock(NULL,NULL,n,NULL,NULL,0,n,0,&block)) return false;
    OSStatus rc=CMBlockBufferReplaceDataBytes(packet.bytes,block,0,n);
    if (!rc) rc=CMSampleBufferCreateReady(NULL,block,format,1,1,&timing,1,&n,&sample);
    CFRelease(block);
    if (rc) return false;
    rc=VTDecompressionSessionDecodeFrame(session,sample,
        kVTDecodeFrame_EnableTemporalProcessing | kVTDecodeFrame_EnableAsynchronousDecompression,
        NULL,NULL);
    CFRelease(sample);
    return rc==0;
}

static bool stream(VTDecompressionSessionRef session, CMFormatDescriptionRef format,
                   Output *o, size_t count) {
    const WAClip *src=o->input;
    uint64_t expected[MaxFrames];
    WAClipPacket packet;
    for (uint32_t i=0;i<count;i++) {
        if (!src->read(src->source,i+1,&packet)) return false;
        expected[i]=ordered(packet.pts);
    }
    desk_clip_schedule(expected,count);
    size_t sent=0;
    for (uint32_t i=1;i<=count;i++) {
        if (!src->read(src->source,i,&packet)) return false;
        uint32_t plan=desk_clip_submit(packet.bytes,packet.length,src->track[4],i);
        if (!(plan&1) || !submit(session,format,packet,(int32_t)src->track[3])) return false;
        if ((plan&2) && !drain(session,o,expected,count,&sent,false)) return false;
    }
    return drain(session,o,expected,count,&sent,true) && sent==count;
}

uint32_t WAStreamPreview(const WAClip *input) {
    uint64_t size[2];
    size_t count=desk_clip_plan(input->track,6,size,2);
    if (!count || count>MaxFrames || !input->sps_size || !input->pps_size) return 0;
    const uint8_t *pointers[]={input->sps,input->pps};
    const size_t lengths[]={input->sps_size,input->pps_size};
    CMFormatDescriptionRef format=NULL;
    if (CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL,2,pointers,lengths,
            (int)input->track[4],&format)) return 0;
    Output output={.input=input};
    if (pthread_mutex_init(&output.lock,NULL)) { CFRelease(format); return 0; }
    VTDecompressionOutputCallbackRecord record={receive,&output};
    VTDecompressionSessionRef session=NULL;
    @autoreleasepool {
        NSDictionary *spec=@{(__bridge NSString *)kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder:@YES};
        NSDictionary *attrs=@{
            (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_32BGRA),
            (__bridge NSString *)kCVPixelBufferWidthKey:@((int)size[0]),
            (__bridge NSString *)kCVPixelBufferHeightKey:@((int)size[1])
        };
        OSStatus status=VTDecompressionSessionCreate(NULL,format,(__bridge CFDictionaryRef)spec,
            (__bridge CFDictionaryRef)attrs,&record,&session);
        if (status) session=NULL;
    }
    bool ok=false;
    if (session) {
        ok=stream(session,format,&output,count);
        VTDecompressionSessionWaitForAsynchronousFrames(session);
        VTDecompressionSessionInvalidate(session);
        CFRelease(session);
    }
    free(output.rgba);
    pthread_mutex_destroy(&output.lock);
    CFRelease(format);
    return ok;
}
