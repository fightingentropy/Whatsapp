#ifndef WHATSAPP_CORE_BRIDGE_H
#define WHATSAPP_CORE_BRIDGE_H
#include <stdlib.h>
#include <string.h>
#include <phone.h>
#include <libprotocol.h>

// Go only reads these arguments. Swift owns the UTF-8 buffers for the
// duration of each call. Every returned C string belongs to the caller.
static inline int linkPhone(const char *path) { return DeskLink((char *)path); }
static inline int pairPhone(const char *digits) { return DeskPairPhone((char *)digits); }
static inline char *requestPhone(const char *op, const char *chat, const char *body, const char *id) {
    return DeskRequest((char *)op, (char *)chat, (char *)body, (char *)id);
}
static inline char *downloadPhone(const char *chat, const char *token, const char *path) {
    return DeskMedia("download", (char *)chat, (char *)token, (char *)path);
}
static inline char *sendFilePhone(const char *chat, const char *mime, const char *path,
                                  const char *caption, const char *id, const char *reply) {
    return DeskSendMedia((char *)chat, (char *)mime, (char *)path, (char *)caption, (char *)id, (char *)reply);
}
#ifdef __OBJC__
#import <Foundation/Foundation.h>
NSData *phoneVoiceData(const int16_t *samples, uint32_t length);
#endif
char *sendVoicePhone(const char *chat, const char *path, const char *id, const char *reply);
static inline uint64_t portraitPhone(const char *chat, unsigned char *pixels, size_t length) {
    return desk_portrait((unsigned char *)chat, strlen(chat), 0, pixels, length);
}
#endif
