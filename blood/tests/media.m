// Offline test with synthetic PCM, an in-memory photo and a generated video.
// No microphone, phone, network, user media, actual account or session.
#define WA_MEDIA_PROBE 1
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <stddef.h>
static int sent;
char *DeskMedia(char *op,char *chat,char *value,char *dest){abort();}
char *DeskVoice(char *chat,unsigned char *bytes,size_t length,unsigned int seconds,unsigned char *wave,size_t count);
#import "../desktop/Media.m"

uint64_t blood_ui_image_release(uint64_t host,uint64_t image){abort();}
char *DeskVoice(char *chat,unsigned char *bytes,size_t length,unsigned int seconds,unsigned char *wave,size_t count){
    assert(!strcmp(chat,"fixture")&&length>47&&!memcmp(bytes,"OggS",4)&&seconds==1&&count==64&&wave[4]>0);
    sent++;
    return strdup("synthetic-id");
}
static void waitStep(void){
    [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
}
static WAInline *makeSession(void){
    WAInline *m=beginMedia(@"fixture");
    assert(m&&m.folder);
    m.local=[m.folder URLByAppendingPathComponent:@"source"];
    return m;
}
static void verifyCleanup(void){
    NSURL *dir=current.folder;
    assert(dir);
    clearMedia();
    assert(!current&&![NSFileManager.defaultManager fileExistsAtPath:dir.path]);
}
static void fixtureVoice(WAInline *m){
    m.local=[m.folder URLByAppendingPathComponent:@"input.wav"];
    @autoreleasepool{
        AVAudioFormat *format=[[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16 sampleRate:48000 channels:1 interleaved:NO];
        AVAudioPCMBuffer *source=[[AVAudioPCMBuffer alloc] initWithPCMFormat:format frameCapacity:48000];
        source.frameLength=48000;
        for(int i=0;i<48000;i++)source.int16ChannelData[0][i]=(int16_t)(2000*sin(i*0.2));
        AVAudioFile *wav=[[AVAudioFile alloc]initForWriting:m.local settings:format.settings commonFormat:AVAudioPCMFormatInt16 interleaved:NO error:NULL];
        assert([wav writeFromBuffer:source error:NULL]);
    }
}
static NSData *voice(void){
    WAInline *m=makeSession();
    int16_t tiny[32]={0};assert(!encodeVoice(tiny,32));
    fixtureVoice(m);
    m.state=M_CAPTURE;
    finishRecording(m);
    for(int i=0;i<300&&m.state==M_ENCODING;i++)waitStep();
    assert(m.state==M_READY && m.take.seconds==1 && m.take.wave.length==64 && sent==0);
    assert(![NSFileManager.defaultManager fileExistsAtPath:m.local.path]);
    uint8_t token[256]={0};
    assert(!desk_media_command(12,"other",5,NULL,0,token,sizeof token));
    assert(!sent);
    NSData *encoded=m.take.bytes;
    assert(desk_media_command(12,"fixture",7,NULL,0,token,sizeof token)==12&&sent==1);
    assert(desk_media_command(12,"fixture",7,NULL,0,token,sizeof token)==0&&sent==1);
    assert(!strcmp((char *)token,"synthetic-id"));
    verifyCleanup();
    return encoded;
}
static NSData *movie(void){
    WAInline *m=makeSession();
    NSURL *file=[m.folder URLByAppendingPathComponent:@"fixture.mp4"];
    AVAssetWriter *writer=[AVAssetWriter assetWriterWithURL:file fileType:AVFileTypeMPEG4 error:NULL];
    AVAssetWriterInput *input=[AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
        outputSettings:@{AVVideoWidthKey:@800,AVVideoHeightKey:@450,AVVideoCodecKey:AVVideoCodecTypeH264}];
    input.transform=CGAffineTransformMakeRotation(M_PI_2);
    NSDictionary *properties=@{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_32BGRA),
        (__bridge NSString *)kCVPixelBufferWidthKey:@800,(__bridge NSString *)kCVPixelBufferHeightKey:@450};
    AVAssetWriterInputPixelBufferAdaptor *adapter=[AVAssetWriterInputPixelBufferAdaptor
        assetWriterInputPixelBufferAdaptorWithAssetWriterInput:input sourcePixelBufferAttributes:properties];
    [writer addInput:input];assert([writer startWriting]);
    [writer startSessionAtSourceTime:kCMTimeZero];
    for(int i=0;i<24;i++){
        for(int n=0;n<300&&!input.readyForMoreMediaData;n++)waitStep();
        assert(input.readyForMoreMediaData);
        CVPixelBufferRef frame=NULL;
        assert(CVPixelBufferPoolCreatePixelBuffer(NULL,adapter.pixelBufferPool,&frame)==kCVReturnSuccess);
        CVPixelBufferLockBaseAddress(frame,0);
        for(int y=0;y<450;y++){
            uint32_t *row=(uint32_t *)((char *)CVPixelBufferGetBaseAddress(frame)+y*CVPixelBufferGetBytesPerRow(frame));
            for(int x=0;x<800;x++)row[x]=x<400?0xffff0000:0xff00ff00;
        }
        CVPixelBufferUnlockBaseAddress(frame,0);
        assert([adapter appendPixelBuffer:frame withPresentationTime:CMTimeMake(i,24)]);
        CVPixelBufferRelease(frame);
    }
    [input markAsFinished];
    dispatch_semaphore_t done=dispatch_semaphore_create(0);
    [writer finishWritingWithCompletionHandler:^{dispatch_semaphore_signal(done);}];
    assert(dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC))==0);
    assert(writer.status==AVAssetWriterStatusCompleted);
    NSData *encoded=[NSData dataWithContentsOfURL:file];
    verifyCleanup();
    return encoded;
}
static void playback(NSData *bytes,BOOL video){
    WAInline *m=makeSession();
    assert([bytes writeToURL:m.local atomically:NO]);
    startPlayer(m,video);
    int frames=0;
    for(int i=0;i<400;i++){
        waitStep();
        if(m.player){assert(m.player.muted);updatePlayer(m);}
        if(m.needsFrame){
            assert(m.width==360 && m.height==640);
            uint8_t *pixels=malloc(m.width*m.height*4);
            assert(desk_media_frame(pixels,m.width*m.height*4)==m.width*m.height*4);
            // Clockwise rotation puts the red half above the green half.
            assert(pixels[4*(100+100*m.width)]>200 && pixels[4*(100+100*m.width)+1]<50);
            assert(pixels[4*(100+500*m.width)+1]>200 && pixels[4*(100+500*m.width)]<50);
            free(pixels);
            frames++;
        }
        if(m.state==M_ENDED)break;
    }
    assert(m.state==M_ENDED && m.durationMs>=900 && m.durationMs<=1100);
    assert(video?frames>=4:!frames);
    verifyCleanup();
}
static void verifyPhoto(void){
    WAInline *m=makeSession();
    NSBitmapImageRep *bitmap=[[NSBitmapImageRep alloc]initWithBitmapDataPlanes:NULL pixelsWide:1280 pixelsHigh:960
        bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
    memset(bitmap.bitmapData,255,bitmap.bytesPerRow*960);
    memset(bitmap.bitmapData,0,bitmap.bytesPerRow*480);
    NSData *png=[bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToURL:m.local atomically:NO]);
    photo(m);
    for(int i=0;i<200&&m.state==M_WAIT;i++)waitStep();
    assert(m.state==M_PHOTO && m.width==640 && m.height==480 && m.needsFrame);
    const uint8_t *photo=m.image.bytes;
    assert(photo[0]==0 && photo[640*400*4]==255);
    verifyCleanup();
}
static void verifyAnimation(void){
    WAInline *m=makeSession();
    NSMutableData *gif=[NSMutableData data];
    CGImageDestinationRef out=CGImageDestinationCreateWithData((__bridge CFMutableDataRef)gif,CFSTR("com.compuserve.gif"),2,NULL);
    assert(out);
    for(int i=0;i<2;i++){
        NSBitmapImageRep *bitmap=[[NSBitmapImageRep alloc]initWithBitmapDataPlanes:NULL pixelsWide:128 pixelsHigh:96
            bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
        memset(bitmap.bitmapData,i?255:0,bitmap.bytesPerRow*96);
        NSDictionary *meta=@{(__bridge NSString *)kCGImagePropertyGIFDictionary:
            @{(__bridge NSString *)kCGImagePropertyGIFDelayTime:@0.07}};
        CGImageDestinationAddImage(out,bitmap.CGImage,(__bridge CFDictionaryRef)meta);
    }
    assert(CGImageDestinationFinalize(out));CFRelease(out);
    assert([gif writeToURL:m.local atomically:NO]);
    photo(m);
    for(int i=0;i<200&&m.state==M_WAIT;i++)waitStep();
    assert(m.state==M_ANIMATED&&m.width==128&&m.height==96);
    uint8_t pixels[128*96*4];
    assert(desk_media_frame(pixels,sizeof pixels)==sizeof pixels&&pixels[0]<20);
    m.hidden=YES;
    for(int i=0;i<15;i++){advanceImage(m);waitStep();}
    assert(!m.needsFrame);
    m.hidden=NO;
    for(int i=0;i<100&&!m.needsFrame;i++){advanceImage(m);waitStep();}
    assert(desk_media_frame(pixels,sizeof pixels)==sizeof pixels&&pixels[0]>240);
    verifyCleanup();
}
int main(void){
    @autoreleasepool{
        playback(voice(),NO);
        playback(movie(),YES);
        verifyPhoto();
        verifyAnimation();
        WAInline *m=makeSession();
        assert([@"#EXTM3U\nhttps://invalid.example/video.m3u8" writeToURL:m.local atomically:NO encoding:NSUTF8StringEncoding error:NULL]);
        startPlayer(m,YES);assert(m.state==M_FAILED&&!m.player);
        verifyCleanup();
        WAInline *hidden=makeSession();
        fixtureVoice(hidden);
        [NSNotificationCenter.defaultCenter postNotificationName:NSApplicationDidHideNotification object:NSApp];
        assert(!current&&![NSFileManager.defaultManager fileExistsAtPath:hidden.folder.path]);
        puts("Offline photo, animation, rotated H.264, muted playback, Opus waveform and voice routing passed.");
    }
    return 0;
}
