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
        if([op isEqual:@"rail"])return Host.rail;
        if([op isEqual:@"viewport"])return Host.window?NSWidth(Host.window.contentView.bounds):Host.dimensions.width;
        if([op isEqual:@"catalog"]){BOOL refresh=Host.catalog;Host.catalog=NO;return refresh;}
        if([op isEqual:@"focus"]){[Host.window makeFirstResponder:Host.pane];return 0;}
        if([op isEqual:@"field"]){[Host.window makeFirstResponder:Host.metal];return 0;}
        NSString *key=Decode(k,nk);
        if([op isEqual:@"tip"]){ShowPreview(Decode(v,nv));return 0;}
        if([op isEqual:@"navigate"]){
            if(key.length&&[Host.inbox[@"linked"] boolValue]&&![Host.inbox[@"blocked"] boolValue]){
                [Host.window makeFirstResponder:Host.pane];
                Command(op,key,@"",0);
                // Consume before the next repeat so the next projection sees
                // the selected model ID even for a batch of key presses.
                Step();
            }
            return 0;
        }
        if([op isEqual:@"menu"]){Menu(key);return 0;}
        if([op isEqual:@"open"]||[op isEqual:@"contact"]||[op isEqual:@"hit"]||[op isEqual:@"settings"]||[op isEqual:@"new"]||[op isEqual:@"chats"]||[op isEqual:@"chatFind"]||[op isEqual:@"compose"]){
            [Host.window makeFirstResponder:Host.pane];
        }
        Command(op,key,Decode(v,nv),index);
        return 0;
    }
}
static id Field(NSString *name,uint64_t i){
    if([name hasPrefix:@"pref."])return D(current[@"pref"])[[name substringFromIndex:5]];
    if([name hasPrefix:@"header."]){
        Record header=D(current[@"header"]);
        if([name isEqual:@"header.typing"]){
            NSArray *people=A(header[@"typing"]);
            if(i==UINT64_MAX)return @(people.count);
            return i<people.count?people[i]:nil;
        }
        return header[[name substringFromIndex:7]];
    }
    if([name hasPrefix:@"find."]){
        Record search=D(current[@"find"]);
        NSArray *hits=A(search[@"hits"]);
        if([name isEqual:@"find.count"])return @(hits.count);
        if(i!=UINT64_MAX)search=i<hits.count?D(hits[i]):nil;
        return search[[name substringFromIndex:5]];
    }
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
        NSString *file=S(Field(ix==UINT64_MAX?@"header.avatar":@"avatar",ix));if(!file.length||!file.isAbsolutePath)return 0;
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

// The catalog and window share the main thread. No pointer escapes a call.
// A scan sends two integer words per chat, even for the largest histories.
uint64_t desk_index(uint64_t *words,uintptr_t count,uint32_t navigate){
    return core.index(words,count,navigate);
}
uint64_t desk_lookup(uint64_t field,uint64_t i,uint8_t *out,uintptr_t cap){
    return core.lookup(field,i,out,cap);
}
void desk_project(const uint64_t *words,uintptr_t count){
    @autoreleasepool {core.project(words,count);}
}

uint64_t desk_receive(uint64_t wait){return core.receive(wait);}
uint64_t desk_request(uint64_t field,uint8_t *out,uintptr_t cap){
    return core.request(field,out,cap);
}
uint64_t desk_answer(uint64_t operation,const uint8_t *name,uintptr_t n,const uint8_t *args,uintptr_t m,
                     const uint8_t *pattern,uintptr_t p,const uint8_t *phrase,uintptr_t q){
    return core.answer(operation,name,n,args,m,pattern,p,phrase,q);
}
uint64_t desk_write(const uint8_t *line,uintptr_t n){return core.write(line,n);}

// Dune owns the top-level layout. Place the rich Metal widget beneath its
// title and beside its search rail. A host-rendered page covers the widget.
void desk_surface(uint64_t mode,uint64_t header,uint64_t rail){
    @autoreleasepool {
        if(mode>2)return;
        BOOL changed=Host.surface!=mode||Host.header!=header||Host.desiredRail!=rail;
        Host.surface=mode;Host.header=mode==1?MIN(header,120):0;Host.desiredRail=rail;
        BOOL hidden=mode==2;
        BOOL wasHidden=Host.pane.hidden;
        if(hidden&&Host.window.firstResponder==Host.pane)[Host.window makeFirstResponder:Host.metal];
        Host.pane.hidden=hidden;
        if(wasHidden&&!hidden)[Host.window makeFirstResponder:Host.pane];
        Layout();
        if(changed){Host.refresh=YES;Schedule(0);}
    }
}
