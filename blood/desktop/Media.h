#pragma once
#include <stddef.h>
#include <stdint.h>

// Process one local attachment or microphone take at a time. Commands run on
// the UI thread. Only the encoded payload crosses the protocol boundary.
uint64_t desk_media_command(uint64_t op,const void *chat,size_t chatLen,
                            const void *value,size_t valueLen,uint8_t *out,size_t capacity);
uint64_t desk_media_state(uint64_t key);
uint64_t desk_media_frame(uint8_t *rgba,size_t capacity);
uint64_t desk_media_release(uint64_t host,uint64_t image);
