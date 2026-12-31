#import "Media.h"
#import <VideoToolbox/VideoToolbox.h>
#ifndef WA_MEDIA_PROBE
#import "../lib/libprotocol.h"
#endif
#import <AVFoundation/AVFoundation.h>
#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioToolbox.h>
#import <ImageIO/ImageIO.h>
#import <sys/stat.h>
#import "SavedMedia.h"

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
        uint32_t bar=(uint64_t)i*64/length;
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
static WAVoiceTake *readTake(NSURL *url) {
    AVAudioFile *file=[[AVAudioFile alloc] initForReading:url commonFormat:AVAudioPCMFormatInt16 interleaved:NO error:NULL];
    if(!file || file.length<12000 || file.length>600*48000 ||
       file.processingFormat.sampleRate!=48000 || file.processingFormat.channelCount!=1)return nil;
    AVAudioPCMBuffer *buffer=[[AVAudioPCMBuffer alloc] initWithPCMFormat:file.processingFormat
                                                        frameCapacity:(AVAudioFrameCount)file.length];
    if(!buffer || ![file readIntoBuffer:buffer error:NULL] || !buffer.int16ChannelData)return nil;
    return encodeVoice(buffer.int16ChannelData[0],buffer.frameLength);
}

enum { M_IDLE, M_FETCH, M_WAIT, M_PHOTO, M_PLAY, M_PAUSED, M_ENDED, M_FAILED,
       M_PERMISSION, M_CAPTURE, M_ENCODING, M_READY, M_DENIED, M_ANIMATED };
@interface WAInline : NSObject
@property(nonatomic) NSString *chat;
@property(nonatomic) NSURL *folder;
@property(nonatomic) NSURL *local;
@property(nonatomic) WAVoiceTake *take;
@property(nonatomic) AVAudioRecorder *recorder;
@property(nonatomic) AVPlayer *player;
@property(nonatomic) AVPlayerItemVideoOutput *video;
@property(nonatomic) CGAffineTransform transform;
@property(nonatomic) BOOL playing;
@property(nonatomic) BOOL hidden;
@property(nonatomic) id animation;
@property(nonatomic) BOOL decoding;
@property(nonatomic) NSUInteger frameIndex;
@property(nonatomic) NSTimeInterval nextFrame;
@property(nonatomic) NSUInteger state;
@property(nonatomic) NSUInteger elapsedMs;
@property(nonatomic) NSUInteger durationMs;
@property(nonatomic) NSUInteger exactAudioDuration;
@property(nonatomic) NSUInteger peak;
@property(nonatomic) NSData *image;
@property(nonatomic) NSUInteger width;
@property(nonatomic) NSUInteger height;
@property(nonatomic) BOOL needsFrame;
@property(nonatomic) NSTimeInterval startedAt;
@end
static WAInline *current;
static void clearMedia(void);
@implementation WAInline
- (void)windowHidden:(NSNotification *)note {
    (void)note;
    if(self==current)clearMedia();
}
@end
static void clearMedia(void) {
    WAInline *old=current;
    current=nil;
    if(!old)return;
    [NSNotificationCenter.defaultCenter removeObserver:old];
    [old.player pause];
    [old.player replaceCurrentItemWithPlayerItem:nil];
    [old.recorder stop];
    if(old.folder)[NSFileManager.defaultManager removeItemAtURL:old.folder error:NULL];
}
static WAInline *beginMedia(NSString *chat) {
    clearMedia();
    if(!chat.length)return nil;
    NSString *root=NSTemporaryDirectory();
#ifdef WA_MEDIA_PROBE
    root=NSFileManager.defaultManager.currentDirectoryPath;
#endif
    NSString *directory=[root stringByAppendingPathComponent:NSUUID.UUID.UUIDString];
    if(mkdir(directory.fileSystemRepresentation,0700))return nil;
    WAInline *m=[WAInline new];
    m.folder=[NSURL fileURLWithPath:directory isDirectory:YES];
    m.chat=chat;
    current=m;
    // Hidden windows may suspend the render timer. Stop capture and remove
    // the private preview immediately, even without another window tick.
    NSNotificationCenter *events=NSNotificationCenter.defaultCenter;
    for(NSNotificationName name in @[NSApplicationDidHideNotification,NSApplicationWillTerminateNotification]){
        [events addObserver:m selector:@selector(windowHidden:) name:name object:NSApp];
    }
    if(NSApp.mainWindow){
        for(NSNotificationName name in @[NSWindowDidMiniaturizeNotification,NSWindowWillCloseNotification]){
            [events addObserver:m selector:@selector(windowHidden:) name:name object:NSApp.mainWindow];
        }
    }
    return m;
}
static BOOL activeWindow(void) {
    NSWindow *window=NSApp.mainWindow;
    return window && window.isVisible && !window.miniaturized && !NSApp.isHidden;
}
static void beginCapture(WAInline *m) {
    if(current!=m || m.state!=M_PERMISSION)return;
    if(!activeWindow()){m.state=M_FAILED;return;}
    NSDictionary *settings=@{AVFormatIDKey:@(kAudioFormatLinearPCM),AVSampleRateKey:@48000,
                             AVNumberOfChannelsKey:@1,AVLinearPCMBitDepthKey:@16,
                             AVLinearPCMIsBigEndianKey:@NO,AVLinearPCMIsFloatKey:@NO};
    m.local=[m.folder URLByAppendingPathComponent:@"recording.wav"];
    m.recorder=[[AVAudioRecorder alloc] initWithURL:m.local settings:settings error:NULL];
    m.recorder.meteringEnabled=YES;
    if(![m.recorder prepareToRecord]||![m.recorder recordForDuration:600]){m.state=M_FAILED;return;}
    m.state=M_CAPTURE;
}
static void recordVoice(WAInline *m) {
    m.state=M_PERMISSION;
    AVAuthorizationStatus permission=[AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    if(permission==AVAuthorizationStatusAuthorized)beginCapture(m);
    else if(permission==AVAuthorizationStatusNotDetermined){
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL access){
            dispatch_async(dispatch_get_main_queue(),^{
                if(m!=current)return;
                if(access)beginCapture(m);else m.state=M_DENIED;
            });
        }];
    }else m.state=M_DENIED;
}
static void finishRecording(WAInline *m) {
    if(m.state!=M_CAPTURE)return;
    [m.recorder stop];
    m.recorder=nil;
    m.state=M_ENCODING;
    NSURL *url=m.local;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
        @autoreleasepool{
            WAVoiceTake *take=readTake(url);
            [NSFileManager.defaultManager removeItemAtURL:url error:NULL];
            dispatch_async(dispatch_get_main_queue(),^{
                if(m!=current)return;
                m.take=take;m.state=take?M_READY:M_FAILED;
            });
        }
    });
}


// Rasterize only the current visible image, using the video's own display
// transform. The window owns a single updatable RGBA texture.
static BOOL renderImage(WAInline *m,CGImageRef source,CGAffineTransform transform) {
    if(!source)return NO;
    CGRect input=CGRectMake(0,0,CGImageGetWidth(source),CGImageGetHeight(source));
    CGRect display=CGRectApplyAffineTransform(input,transform);
    CGFloat largest=MAX(display.size.width,display.size.height);
    if(!isfinite(largest)||largest<1||largest>32768||!isfinite(display.origin.x)||!isfinite(display.origin.y))return NO;
    CGFloat scale=MIN(1.0,640.0/largest);
    size_t w=MAX(1.0,round(scale*display.size.width)),h=MAX(1.0,round(scale*display.size.height));
    NSMutableData *image=[NSMutableData dataWithLength:w*h*4];
    CGColorSpaceRef color=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx=CGBitmapContextCreate(image.mutableBytes,w,h,8,w*4,color,kCGImageAlphaPremultipliedLast|kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(color);
    if(!ctx)return NO;
    // AVFoundation track matrices act in top-left image coordinates.
    // Convert CoreGraphics on both sides of the transform.
    CGContextTranslateCTM(ctx,0,h);
    CGContextScaleCTM(ctx,scale,-scale);
    CGContextTranslateCTM(ctx,-display.origin.x,-display.origin.y);
    CGContextConcatCTM(ctx,transform);
    CGContextTranslateCTM(ctx,0,input.size.height);
    CGContextScaleCTM(ctx,1,-1);
    CGContextSetInterpolationQuality(ctx,kCGInterpolationMedium);
    CGContextDrawImage(ctx,input,source);
    CGContextRelease(ctx);
    m.width=w;m.height=h;m.image=image;m.needsFrame=YES;
    return YES;
}
// ImageIO supplies canvas-composited GIF and WebP frames. Decode one on
// demand, with one request in flight and one texture on the UI thread.
static NSDictionary *photoOptions(void){
    return @{(__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways:@YES,
             (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform:@YES,
             (__bridge NSString *)kCGImageSourceShouldCache:@NO,
             (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize:@640};
}
static NSTimeInterval frameDelay(NSDictionary *meta){
    NSDictionary *gif=meta[(__bridge NSString *)kCGImagePropertyGIFDictionary];
    NSDictionary *webp=meta[(__bridge NSString *)kCGImagePropertyWebPDictionary];
    NSNumber *delay=gif[(__bridge NSString *)kCGImagePropertyGIFUnclampedDelayTime]?:
        gif[(__bridge NSString *)kCGImagePropertyGIFDelayTime]?:
        webp[(__bridge NSString *)kCGImagePropertyWebPUnclampedDelayTime]?:
        webp[(__bridge NSString *)kCGImagePropertyWebPDelayTime];
    double seconds=delay.doubleValue;
    return isfinite(seconds)&&seconds>0?MIN(10,MAX(0.03,seconds)):0.10;
}
static void advanceImage(WAInline *m){
    NSTimeInterval now=NSProcessInfo.processInfo.systemUptime;
    if(!m.animation || m.decoding || m.hidden || m.needsFrame || now<m.nextFrame)return;
    m.decoding=YES;
    id source=m.animation;
    NSUInteger index=m.frameIndex;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
        @autoreleasepool{
            CGImageSourceRef src=(__bridge CGImageSourceRef)source;
            NSDictionary *meta=CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(src,index,NULL));
            CGImageRef picture=CGImageSourceCreateThumbnailAtIndex(src,index,(__bridge CFDictionaryRef)photoOptions());
            WAInline *next=[WAInline new];
            if(picture){renderImage(next,picture,CGAffineTransformIdentity);CGImageRelease(picture);}
            NSTimeInterval delay=frameDelay(meta);
            NSUInteger following=(index+1)%CGImageSourceGetCount(src);
            dispatch_async(dispatch_get_main_queue(),^{
                if(current!=m)return;
                m.decoding=NO;
                if(!next.image||m.width!=next.width||m.height!=next.height){
                    m.animation=nil;m.state=M_PHOTO;
                    return;
                }
                m.image=next.image;m.needsFrame=YES;m.frameIndex=following;
                m.nextFrame=now+delay;
            });
        }
    });
}
static void photo(WAInline *m) {
    m.state=M_WAIT;
    NSURL *file=m.local;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
        @autoreleasepool{
            WAInline *decoded=[WAInline new];
            CGImageSourceRef source=CGImageSourceCreateWithURL((__bridge CFURLRef)file,NULL);
            if(source){
                NSDictionary *meta=CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source,0,NULL));
                uint64_t w=[meta[(__bridge NSString *)kCGImagePropertyPixelWidth] unsignedLongLongValue];
                uint64_t h=[meta[(__bridge NSString *)kCGImagePropertyPixelHeight] unsignedLongLongValue];
                if(w && h && w<=32768 && h<=32768 && w*h<=64000000){
                    NSDictionary *options=photoOptions();
                    size_t count=CGImageSourceGetCount(source);
                    if(w<=2048 && h<=2048 && count>1 && count<=512 &&
                       (meta[(__bridge NSString *)kCGImagePropertyGIFDictionary] ||
                        meta[(__bridge NSString *)kCGImagePropertyWebPDictionary])){
                        decoded.animation=(__bridge id)source;
                        decoded.nextFrame=NSProcessInfo.processInfo.systemUptime+frameDelay(meta);
                    }
                    CGImageRef picture=CGImageSourceCreateThumbnailAtIndex(source,0,(__bridge CFDictionaryRef)options);
                    if(picture){renderImage(decoded,picture,CGAffineTransformIdentity);CGImageRelease(picture);}
                }
                CFRelease(source);
            }
            dispatch_async(dispatch_get_main_queue(),^{
                if(current!=m)return;
                m.width=decoded.width;m.height=decoded.height;m.image=decoded.image;
                m.needsFrame=decoded.needsFrame;m.state=m.image?M_PHOTO:M_FAILED;
                if(m.image&&decoded.animation){
                    m.animation=decoded.animation;m.frameIndex=1;
                    m.nextFrame=decoded.nextFrame;m.state=M_ANIMATED;
                }
            });
        }
    });
}
static NSURL *recognizedFile(WAInline *m,BOOL video) {
    // Never allow playlists, URLs or reference movies to redirect a player.
    FILE *f=fopen(m.local.fileSystemRepresentation,"rb");
    if(!f)return nil;
    uint8_t h[12]={0};
    size_t n=fread(h,1,sizeof h,f);fclose(f);
    if(n!=sizeof h)return nil;
    NSString *ext=nil;
    if(!memcmp(h+4,"ftyp",4))ext=video?@"mp4":@"m4a";
    else if(!video){
        if(!memcmp(h,"OggS",4))ext=@"ogg";
        else if(!memcmp(h,"RIFF",4)&&!memcmp(h+8,"WAVE",4))ext=@"wav";
        else if(h[0]==0xff && (h[1]&0xf6)==0xf0)ext=@"aac";
        else if(!memcmp(h,"ID3",3)||(h[0]==0xff&&(h[1]&0xe0)==0xe0))ext=@"mp3";
    }
    if(!ext)return nil;
    NSURL *file=[m.local URLByAppendingPathExtension:ext];
    if(![NSFileManager.defaultManager moveItemAtURL:m.local toURL:file error:NULL])return nil;
    return file;
}
static void startPlayer(WAInline *m,BOOL video) {
    NSURL *file=recognizedFile(m,video);
    if(!file){m.state=M_FAILED;return;}
    m.local=file;m.state=M_WAIT;m.playing=!m.hidden;
    m.startedAt=NSProcessInfo.processInfo.systemUptime;
    AVURLAsset *asset=[AVURLAsset URLAssetWithURL:file options:@{
        AVURLAssetReferenceRestrictionsKey:@(AVAssetReferenceRestrictionForbidAll)}];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    [asset loadValuesAsynchronouslyForKeys:@[@"tracks",@"playable",@"duration"] completionHandler:^{
        // AVPlayer estimates Ogg duration from bitrate. AudioFile honors
        // the final granule position and skips the encoder delay.
        AVAudioFile *opus=(!video&&[file.pathExtension isEqual:@"ogg"])?[[AVAudioFile alloc] initForReading:file error:NULL]:nil;
        NSUInteger duration=(opus && opus.fileFormat.sampleRate>0 && opus.length>0)?(NSUInteger)llround(opus.length*1000.0/opus.fileFormat.sampleRate):0;
        AVAssetTrack *track=[asset tracksWithMediaType:video?AVMediaTypeVideo:AVMediaTypeAudio].firstObject;
        BOOL usable=track&&asset.playable&&CMTIME_IS_NUMERIC(asset.duration)&&CMTimeGetSeconds(asset.duration)>0;
        CGAffineTransform transform=video?track.preferredTransform:CGAffineTransformIdentity;
        if(video){
            CGSize size=track.naturalSize;
            if(!(size.width>0&&size.height>0&&size.width<=8192&&size.height<=8192&&size.width*size.height<=33554432))usable=NO;
        }else if([asset tracksWithMediaType:AVMediaTypeVideo].count)usable=NO;
        dispatch_async(dispatch_get_main_queue(),^{
            if(current!=m)return;
            if(!usable){m.state=M_FAILED;return;}
            m.exactAudioDuration=duration;
            AVPlayerItem *item=[AVPlayerItem playerItemWithAsset:asset];
            if(video){
                m.transform=transform;
                m.video=[[AVPlayerItemVideoOutput alloc]initWithPixelBufferAttributes:@{
                    (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_32BGRA)}];
                m.video.suppressesPlayerRendering=YES;
                [item addOutput:m.video];
            }
            m.player=[AVPlayer playerWithPlayerItem:item];
            m.player.actionAtItemEnd=AVPlayerActionAtItemEndPause;
            m.player.automaticallyWaitsToMinimizeStalling=NO;
#ifdef WA_MEDIA_PROBE
            m.player.muted=YES;
#endif
            if(m.playing&&!m.hidden)[m.player play];
        });
    }];
#pragma clang diagnostic pop
}
static NSUInteger millis(CMTime value) {
    double sec=CMTimeGetSeconds(value);
    return isfinite(sec)&&sec>0&&sec<86400?(NSUInteger)llround(sec*1000):0;
}
static void updatePlayer(WAInline *m) {
    AVPlayerItem *item=m.player.currentItem;
    if(item.status==AVPlayerItemStatusFailed || m.player.status==AVPlayerStatusFailed){
        m.state=M_FAILED;
        return;
    }
    if(item.status!=AVPlayerItemStatusReadyToPlay){
        if(NSProcessInfo.processInfo.systemUptime-m.startedAt>15)m.state=M_FAILED;
        return;
    }
    CMTime now=m.player.currentTime;
    m.durationMs=m.exactAudioDuration?:millis(item.duration);m.elapsedMs=millis(now);
    if(m.video&&[m.video hasNewPixelBufferForItemTime:now]){
        CVPixelBufferRef pixel=[m.video copyPixelBufferForItemTime:now itemTimeForDisplay:NULL];
        if(pixel){
            CGImageRef src=NULL;
            if(VTCreateCGImageFromCVPixelBuffer(pixel,NULL,&src)==noErr&&src){
                renderImage(m,src,m.transform);CGImageRelease(src);
            }
            CVPixelBufferRelease(pixel);
        }
    }
    if(m.durationMs && m.elapsedMs+12>=m.durationMs && m.player.rate==0){
        m.playing=NO;m.state=M_ENDED;
    }else if(m.playing)m.state=m.player.rate>0?M_PLAY:M_WAIT;
    else m.state=M_PAUSED;
}
static void update(WAInline *m) {
    if(!m)return;
    if(!activeWindow()){clearMedia();return;}
    if(m.state==M_CAPTURE){
        if(!m.recorder.recording){m.state=M_FAILED;return;}
        m.elapsedMs=(NSUInteger)(1000*m.recorder.currentTime);
        [m.recorder updateMeters];
        m.peak=(NSUInteger)llround(100*pow(10,[m.recorder peakPowerForChannel:0]/20));
    }
    if(m.state==M_ANIMATED)advanceImage(m);
    if(m.player || (m.state==M_WAIT&&m.startedAt>0))updatePlayer(m);
}
static void seek(WAInline *m,int step) {
    int64_t ms=MIN((int64_t)m.durationMs,MAX(0,(int64_t)m.elapsedMs+(int64_t)step));
    [m.player seekToTime:CMTimeMake(ms,1000) toleranceBefore:kCMTimeZero toleranceAfter:kCMTimeZero];
}
static uint64_t consume(char *owned,uint8_t *out,size_t capacity) {
    if(!owned)return 0;
    size_t n=strlen(owned);
    if(n>capacity)n=0;
    if(n)memcpy(out,owned,n);
    free(owned);
    return n;
}

uint64_t desk_media_command(uint64_t op,const void *chat,size_t chatLen,const void *value,size_t valueLen,
                            uint8_t *out,size_t capacity) {
    @autoreleasepool{
        NSString *key=[[NSString alloc] initWithBytes:chat length:chatLen encoding:NSUTF8StringEncoding];
        WAInline *m=current;
        if(op==1){clearMedia();return 1;}
        if(op>=15&&op<=17){
            NSString *name=[[NSString alloc] initWithBytes:value length:valueLen encoding:NSUTF8StringEncoding];
            NSData *copy=readSavedFile(name);
            if(!copy)return 0;
            if(op==16)return showSavedDocument(copy,name.pathExtension);
            if(op==17)return saveLocalCopy(copy,name.pathExtension);
            m=beginMedia(key);
            if(!m)return 0;
            m.local=[m.folder URLByAppendingPathComponent:@"attachment"];
            if(![copy writeToURL:m.local options:NSDataWritingWithoutOverwriting error:NULL]){
                clearMedia();return 0;
            }
            m.state=M_FETCH;
            return 1;
        }
        if(op==2 || op==10){
            m=beginMedia(key);
            if(!m)return 0;
            if(op==10){recordVoice(m);return 1;}
            NSString *token=[[NSString alloc] initWithBytes:value length:valueLen encoding:NSUTF8StringEncoding];
            m.local=[m.folder URLByAppendingPathComponent:@"attachment"];
            m.state=M_FETCH;
            if(!token.length || capacity<256)return 0;
            return consume(DeskMedia("preview",(char *)key.UTF8String,(char *)token.UTF8String,
                                     (char *)m.local.fileSystemRepresentation),out,capacity);
        }
        if(!m || ![m.chat isEqual:key])return 0;
        switch(op){
            case 3:case 4:case 5:
                if(m.state!=M_FETCH)return 0;
                if(op==3)photo(m);else startPlayer(m,op==4);
                break;
            case 6:
                if(!m.player)return 0;
                if(m.state==M_ENDED)seek(m,-(int)m.durationMs);
                m.playing=!m.playing;
                if(m.playing)[m.player play];else [m.player pause];
                break;
            case 7:seek(m,-5000);break;
            case 8:seek(m,5000);break;
            case 9:
                if(!m.hidden){[m.player pause];m.playing=NO;m.hidden=YES;}
                break;
            case 11:
                if(m.state!=M_CAPTURE)return 0;
                finishRecording(m);
                break;
            case 12:{
                if(m.state!=M_READY || !m.take || capacity<256)return 0;
                WAVoiceTake *take=m.take;
                m.take=nil;
                return consume(DeskVoice((char *)key.UTF8String,(unsigned char *)take.bytes.bytes,
                    take.bytes.length,take.seconds,(unsigned char *)take.wave.bytes,take.wave.length),out,capacity);
            }
            case 13:update(m);break;
            case 14:m.hidden=NO;break;
            default:return 0;
        }
        return 1;
    }
}
uint64_t desk_media_state(uint64_t key){
    @autoreleasepool{
        switch(key){
            case 0:return current.state;
            case 1:return current.elapsedMs;
            case 2:return current.durationMs;
            case 3:return current.width;
            case 4:return current.height;
            case 5:return current.needsFrame;
            case 6:return current.peak;
            default:return 0;
        }
    }
}
uint64_t desk_media_frame(uint8_t *rgba,size_t capacity) {
    @autoreleasepool{
        NSData *data=current.image;
        if(!data.length || data.length>capacity)return 0;
        memcpy(rgba,data.bytes,data.length);
        current.needsFrame=NO;
        current.image=nil;
        return data.length;
    }
}

// The same release primitive used by ui.WindowHost is needed during a chat
// change, before the next window tick. The host owns all image lifetimes.
extern uint64_t blood_ui_image_release(uint64_t,uint64_t);
uint64_t desk_media_release(uint64_t host,uint64_t image){
    return blood_ui_image_release(host,image);
}
