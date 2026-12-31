#import "CoreBridge.h"
#import <Foundation/Foundation.h>
#import <AudioToolbox/AudioToolbox.h>
// Adapted from the desktop AudioConverter encoder in blood/desktop/Media.m.
// Apple AudioConverter exposes Opus packets. WhatsApp voice notes carry
// the Ogg Opus stream, including the encoder lookahead and exact end sample.
static void appendLE(NSMutableData *out,uint64_t value,size_t n) {
    [out appendBytes:&value length:n]; // Apple Silicon
}
static BOOL page(NSMutableData *stream,uint8_t flags,uint32_t serial,uint32_t seq,
                 uint64_t end,const void *bytes,size_t length) {
    if(!length || length>=255*255)return NO;
    NSMutableData *p=[NSMutableData data];
    [p appendBytes:"OggS\0" length:5];
    appendLE(p,flags,1);appendLE(p,end,8);appendLE(p,serial,4);
    appendLE(p,seq,4);appendLE(p,0,4);
    appendLE(p,1+length/255,1);
    for(size_t i=0;i<length/255;i++)appendLE(p,255,1);
    appendLE(p,length%255,1);
    [p appendBytes:bytes length:length];
    const uint8_t *raw=p.bytes;
    uint32_t crc=0;
    for(size_t i=0;i<p.length;i++){
        crc^=(uint32_t)raw[i]<<24;
        for(int b=0;b<8;b++)crc=(crc<<1)^((crc>>31)?0x04c11db7u:0u);
    }
    memcpy((uint8_t *)p.mutableBytes+22,&crc,4);
    [stream appendData:p];
    return YES;
}
typedef struct {int16_t *samples;uint32_t remaining;} VoiceFrames;
static OSStatus supply(AudioConverterRef converter,UInt32 *requested,AudioBufferList *in,
                       AudioStreamPacketDescription **desc,void *ctx) {
    (void)converter;(void)desc;
    VoiceFrames *frames=ctx;
    *requested=MIN(*requested,frames->remaining);
    in->mNumberBuffers=1;
    in->mBuffers[0]=(AudioBuffer){1,*requested*2,frames->samples};
    frames->remaining-=*requested;
    frames->samples+=*requested;
    return noErr;
}

@interface WAVoiceTake : NSObject
@property(nonatomic) NSData *bytes;
@property(nonatomic) uint32_t seconds;
@property(nonatomic) NSData *wave;
@end
@implementation WAVoiceTake
@end

static WAVoiceTake *encodeVoice(int16_t *pcm,uint32_t length) {
    if(!pcm || length<12000 || length>600*48000)return nil;
    uint32_t peak=0;
    for(uint32_t i=0;i<length;i++)peak=MAX(peak,(uint32_t)abs(pcm[i]));
    double gain=peak?MIN(8.0,30000.0/peak):1.0;
    uint8_t waveform[64]={0};
    for(uint32_t i=0;i<length;i++){
        pcm[i]=(int16_t)lrint(gain*pcm[i]);
        uint32_t bar=(uint32_t)((uint64_t)i*64/length);
        waveform[bar]=MAX(waveform[bar],(uint8_t)(abs(pcm[i])*100/32768));
    }
    AudioStreamBasicDescription raw={48000,kAudioFormatLinearPCM,kAudioFormatFlagIsSignedInteger|kAudioFormatFlagIsPacked,2,1,2,1,16,0};
    AudioStreamBasicDescription codec={48000,kAudioFormatOpus,0,0,960,0,1,0,0};
    AudioConverterRef encoder=NULL;
    if(AudioConverterNew(&raw,&codec,&encoder)!=noErr)return nil;
    UInt32 rate=24000,n=sizeof(AudioConverterPrimeInfo);
    AudioConverterPrimeInfo priming={0};
    if(AudioConverterSetProperty(encoder,kAudioConverterEncodeBitRate,sizeof rate,&rate) ||
       AudioConverterGetProperty(encoder,kAudioConverterPrimeInfo,&n,&priming) || priming.leadingFrames>65535){
        AudioConverterDispose(encoder);return nil;
    }
    uint32_t serial=arc4random();
    NSMutableData *stream=[NSMutableData data],*head=[NSMutableData dataWithBytes:"OpusHead\1\1" length:10];
    appendLE(head,priming.leadingFrames,2);appendLE(head,48000,4);appendLE(head,0,3);
    const char tags[]="OpusTags\5\0\0\0Blood\0\0\0\0";
    BOOL ok=page(stream,2,serial,0,0,head.bytes,head.length)&&page(stream,0,serial,1,0,tags,sizeof tags-1);
    uint32_t total=length+priming.leadingFrames;
    for(uint32_t pos=0;ok && pos<total;pos+=960){
        @autoreleasepool{
            int16_t buffer[960]={0};
            if(pos<length)memcpy(buffer,pcm+pos,MIN(960u,length-pos)*sizeof(int16_t));
            VoiceFrames input={buffer,960};
            uint8_t compressed[4000];
            AudioBufferList output={1,{{1,sizeof compressed,compressed}}};
            AudioStreamPacketDescription packet={0};UInt32 count=1;
            OSStatus status=AudioConverterFillComplexBuffer(encoder,supply,&input,&count,&output,&packet);
            ok=(status==noErr && count==1 && packet.mDataByteSize<=sizeof compressed &&
                page(stream,pos+960>=total?4:0,serial,2+pos/960,MIN(total,pos+960),
                     compressed,packet.mDataByteSize) && stream.length<=(16<<20));
        }
    }
    AudioConverterDispose(encoder);
    if(!ok)return nil;
    WAVoiceTake *result=[WAVoiceTake new];
    result.bytes=stream;result.seconds=MAX(1u,(length+24000)/48000);
    result.wave=[NSData dataWithBytes:waveform length:64];
    return result;
}

// Offline local preview, including the exact packet path used for sending.
NSData *phoneVoiceData(const int16_t *samples, uint32_t length) {
    if (!samples || length < 12000 || length > 600*48000) return nil;
    NSMutableData *copy = [NSMutableData dataWithBytes:samples length:length * sizeof(*samples)];
    return encodeVoice(copy.mutableBytes, length).bytes;
}

char *sendVoicePhone(const char *chat, const char *path, const char *id, const char *reply) {
    @autoreleasepool {
        // NativeAudio stages mono 48 kHz float samples in the private outbox.
        NSData *data = [NSData dataWithContentsOfFile:[NSString stringWithUTF8String:path]
                                             options:NSDataReadingMappedIfSafe error:NULL];
        if (!data || data.length % sizeof(float) != 0 || data.length > 600*48000*sizeof(float)) return NULL;
        UInt32 count = (UInt32)(data.length / sizeof(float));
        NSMutableData *pcm = [NSMutableData dataWithLength:count*sizeof(int16_t)];
        const float *src = data.bytes;
        int16_t *dst = pcm.mutableBytes;
        for (UInt32 i = 0; i < count; ++i) {
            if (!isfinite(src[i])) return NULL;
            dst[i] = (int16_t)lrintf(fmaxf(-1, fminf(1, src[i])) * 32767);
        }
        WAVoiceTake *take = encodeVoice(dst, count);
        if (!take) return NULL;
        return DeskSendVoice((char *)chat, (unsigned char *)take.bytes.bytes, take.bytes.length,
                             take.seconds, (unsigned char *)take.wave.bytes, take.wave.length,
                             (char *)id, (char *)reply);
    }
}
