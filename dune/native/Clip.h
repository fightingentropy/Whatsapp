#pragma once
#include <stddef.h>
#include <stdint.h>

// The source owns a demuxer, its current compressed packet and the frame
// sink. Only the decoder worker calls read and publish. A hardware callback
// can only access the separate, synchronized pixel store through capture.
typedef struct {
    const uint8_t *bytes;
    size_t length;
    int64_t pts, dts;
    uint32_t duration;
} WAClipPacket;
typedef struct {
    uint64_t track[6];
    const uint8_t *sps;
    size_t sps_size;
    const uint8_t *pps;
    size_t pps_size;
    void *source;
    const void *pixels;
    uint32_t (*read)(void *, uint32_t, WAClipPacket *);
    uint32_t (*capture)(const void *, const uint8_t *, size_t, size_t);
    uint32_t (*publish)(void *, uint32_t, uint64_t);
} WAClip;

uint32_t WAStreamPreview(const WAClip *);
extern uint32_t desk_clip_canvas(uint32_t, const uint8_t *, size_t);
extern uint64_t desk_clip_size(uint32_t, uint32_t);
extern uint64_t desk_clip_annex(uint8_t *, size_t);
extern uint64_t desk_animation_tick(const uint64_t *, size_t, uint64_t, uint32_t, uint64_t *, size_t);
extern uint64_t desk_animation_cache(uint64_t *, size_t, uint64_t, uint64_t *, size_t);

typedef struct {
    uint32_t (*stream)(const WAClip *);
    uint64_t (*annex)(uint8_t *, size_t);
    uint64_t (*tick)(const uint64_t *, size_t, uint64_t, uint32_t, uint64_t *, size_t);
    uint64_t (*cache)(uint64_t *, size_t, uint64_t, uint64_t *, size_t);
    uint32_t (*canvas)(uint32_t, const uint8_t *, size_t);
    uint64_t (*size)(uint32_t, uint32_t);
} WAPlayback;
