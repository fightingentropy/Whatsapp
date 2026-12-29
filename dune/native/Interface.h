#pragma once
#import "Host.h"

uint64_t desk_cmd(const uint8_t *o,uintptr_t no,const uint8_t *k,uintptr_t nk,const uint8_t *v,uintptr_t nv,uint64_t index){
    @autoreleasepool{
        NSString *op=Decode(o,no);
        if([op isEqual:@"prepare"])return Prepare();
        if([op isEqual:@"attach"])return Attach();
        if([op isEqual:@"stop"]) {Stop();return 0;}
        if([op isEqual:@"clock"])return NSProcessInfo.processInfo.systemUptime*1000;
        if([op isEqual:@"capture"])return Capture();
        if([op isEqual:@"service"]){
            [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.016]];Step();return 0;
        }
        if([op isEqual:@"tick"]){
            if(Host.refresh||Host.hide||!Host.window.visible)Step();
            return Host.active;
        }
        if([op isEqual:@"poll"]){
            if(!Host.events.count)return 0;
            current=Host.events.firstObject;[Host.events removeObjectAtIndex:0];return 1;
        }
        if([op isEqual:@"size"])return Host.side;
        if([op isEqual:@"focus"]){[Host.window makeFirstResponder:Host.pane];return 0;}
        if([op isEqual:@"field"]){[Host.window makeFirstResponder:Host.metal];return 0;}
        NSString *key=Decode(k,nk);
        if([op isEqual:@"menu"]){Menu(key);return 0;}
        if([op isEqual:@"open"]||[op isEqual:@"contact"]||[op isEqual:@"hit"]||[op isEqual:@"settings"]||[op isEqual:@"new"]||[op isEqual:@"chats"]||[op isEqual:@"chatFind"]||[op isEqual:@"compose"]){
            [Host.window makeFirstResponder:Host.pane];
        }
        Command(op,key,Decode(v,nv),index);
        return 0;
    }
}
static id Field(NSString *name,uint64_t i){
    if(i==UINT64_MAX)return [name isEqual:@"count"]?@(A(current[@"rows"]).count):current[name];
    NSArray *rows=A(current[@"rows"]);
    if(i>=rows.count)return nil;
    return rows[i][name];
}
uint64_t desk_val(const uint8_t *key,uintptr_t n,uint64_t i){
    @autoreleasepool{
        id v=Field(Decode(key,n),i);
        return [v isKindOfClass:NSNumber.class]?[v unsignedLongLongValue]:0;
    }
}
uint64_t desk_text(const uint8_t *key,uintptr_t n,uint64_t i,uint8_t *out,uintptr_t cap){
    @autoreleasepool{
        NSString *value=S(Field(Decode(key,n),i));
        NSUInteger bytes=[value lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
        if(bytes<=cap&&bytes)memcpy(out,value.UTF8String,bytes);
        return bytes;
    }
}
uint64_t desk_avatar(uint64_t ix,uint8_t *out,uintptr_t cap){
    @autoreleasepool{
        if(cap<64*64*4)return 0;
        NSString *file=S(Field(@"avatar",ix));if(!file.length||!file.isAbsolutePath)return 0;
        CGImageSourceRef src=CGImageSourceCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:file],NULL);
        if(!src)return 0;
        NSDictionary *opts=@{(__bridge id)kCGImageSourceCreateThumbnailFromImageAlways:@YES,(__bridge id)kCGImageSourceThumbnailMaxPixelSize:@80,(__bridge id)kCGImageSourceCreateThumbnailWithTransform:@YES};
        CGImageRef image=CGImageSourceCreateThumbnailAtIndex(src,0,(__bridge CFDictionaryRef)opts);
        CFRelease(src);if(!image)return 0;
        CGColorSpaceRef space=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef context=CGBitmapContextCreate(out,64,64,8,256,space,kCGImageAlphaPremultipliedLast|kCGBitmapByteOrder32Big);
        CGColorSpaceRelease(space);
        if(context){
            CGRect frame=CGRectMake(0,0,64,64);
            CGContextClearRect(context,frame);CGContextAddEllipseInRect(context,frame);CGContextClip(context);
            CGContextSetInterpolationQuality(context,kCGInterpolationHigh);CGContextDrawImage(context,frame,image);
            CGContextRelease(context);
        }
        CGImageRelease(image);return context!=NULL;
    }
}
