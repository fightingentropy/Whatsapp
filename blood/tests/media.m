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
static NSString *archiveFolder;
NSString *WACurrentArchiveFolder(void){return archiveFolder;}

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
static void savedAttachments(void) {
    NSFileManager *fm=NSFileManager.defaultManager;
    NSString *root=fm.currentDirectoryPath;
    archiveFolder=[root stringByAppendingPathComponent:@"profile"];
    NSString *directory=[archiveFolder stringByAppendingPathComponent:@"SavedMedia"];
    assert([fm createDirectoryAtPath:directory withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions:@0700} error:NULL]);
    NSString *prefix=[@"a" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
    NSString *name=[prefix stringByAppendingPathExtension:@"jpg"];
    NSString *source=[directory stringByAppendingPathComponent:name];
    NSData *bytes=[@"synthetic" dataUsingEncoding:NSUTF8StringEncoding];
    assert([bytes writeToFile:source atomically:NO]);
    assert([readSavedFile(name) isEqual:bytes]);
    assert(!readSavedFile(@"../outside.jpg")&&!readSavedFile([prefix stringByAppendingString:@".../x"]));
    assert(!readSavedFile(source)&&!readSavedFile([prefix stringByAppendingString:@".bin/other"]));
    assert(!readSavedFile([name uppercaseString])&&!readSavedFile([prefix stringByAppendingString:@"."]));
    NSString *other=[directory stringByAppendingPathComponent:[prefix stringByAppendingPathExtension:@"webp"]];
    assert(!symlink(source.fileSystemRepresentation,other.fileSystemRepresentation));
    assert(!readSavedFile(other.lastPathComponent));
    assert(!unlink(other.fileSystemRepresentation));
    assert(!link(source.fileSystemRepresentation,other.fileSystemRepresentation));
    assert(!readSavedFile(name));
    assert(!unlink(other.fileSystemRepresentation));
    assert(desk_media_command(15,"fixture",7,name.UTF8String,strlen(name.UTF8String),NULL,0)==1);
    assert(current && [current.local.path hasPrefix:current.folder.path] && ![current.local.path isEqual:source]);
    assert([[NSData dataWithContentsOfURL:current.local] isEqual:bytes]);
    verifyCleanup();
    assert([[NSData dataWithContentsOfFile:source] isEqual:bytes]);
    archiveFolder=nil;
    assert(!readSavedFile(name));
    NSMutableData *page=[NSMutableData data];
    CGDataConsumerRef consumer=CGDataConsumerCreateWithCFData((__bridge CFMutableDataRef)page);
    CGRect paper=CGRectMake(0,0,140,200);
    CGContextRef ctx=CGPDFContextCreate(consumer,&paper,NULL);
    assert(ctx);
    CGPDFContextBeginPage(ctx,NULL);
    CGContextFillRect(ctx,CGRectMake(10,10,16,16));
    CGPDFContextEndPage(ctx);
    CGPDFContextClose(ctx);
    CGContextRelease(ctx);
    CGDataConsumerRelease(consumer);
    PDFDocument *pdf=[[PDFDocument alloc] initWithData:page];
    assert(pdf.pageCount==1&&!pdf.isLocked);
    assert([[pdf pageAtIndex:0] thumbnailOfSize:NSMakeSize(740,640) forBox:kPDFDisplayBoxCropBox]);
    NSData *word=[NSData dataWithContentsOfFile:@"test.docx"];
    assert([[savedDocumentText(word) stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet] isEqual:@"Saved text"]);
    assert(!savedDocumentText([word subdataWithRange:NSMakeRange(0,word.length-1)]));
    assert(!savedDocumentText([NSData dataWithContentsOfFile:@"blocked.docx"]));
    puts("Offline saved media confinement, private copies and static PDF and Word previews passed.");
}

int main(void){
    @autoreleasepool{
        savedAttachments();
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
