#pragma once
#import "Host.h"

// One attached child layer for the existing rich chat component. The parent
// Blood Metal layer remains responsible for the window and the chat browser.
static id<MTLDevice> gpu;
static id<MTLCommandQueue> paintQueue;
static id<MTLRenderPipelineState> pipeline;
static id<MTLCommandBuffer> frame,last;
static id<MTLRenderCommandEncoder> encoder;
static id<CAMetalDrawable> drawable;
static id<MTLTexture> snapshot;
static NSMutableDictionary<NSNumber *,id<MTLTexture>> *textures;
static id<MTLBuffer> meshBuffer;
static NSUInteger offset,pixelWidth,pixelHeight;
static float density;
static BOOL PreparePainter(void){
    gpu=MTLCreateSystemDefaultDevice();
    paintQueue=gpu.newCommandQueue;
    NSString *source=@"#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct Pt { packed_float2 point; packed_float2 uv; uchar4 color; };\n"
    "struct In { float4 pos [[position]]; float2 uv; float4 color; };\n"
    "vertex In chat_vertex(const device Pt *points [[buffer(0)]],constant float2 &span [[buffer(1)]],uint i [[vertex_id]]){\n"
    "  Pt p=points[i];float2 xy=float2(p.point)/span*float2(2.,-2.)+float2(-1.,1.);\n"
    "  return {float4(xy,0.,1.),float2(p.uv),float4(p.color)/255.};\n"
    "}\n"
    "fragment float4 chat_fragment(In in [[stage_in]],texture2d<float> t [[texture(0)]]){\n"
    "  constexpr sampler s(coord::normalized,address::clamp_to_edge,filter::linear);\n"
    "  return in.color*t.sample(s,in.uv);\n"
    "}\n";
    NSError *error=nil;
    id<MTLLibrary> library=[gpu newLibraryWithSource:source options:nil error:&error];
    if(!library){if(fixture)NSLog(@"Chat shaders: %@",error.localizedDescription);return NO;}
    MTLRenderPipelineDescriptor *desc=[MTLRenderPipelineDescriptor new];
    desc.vertexFunction=[library newFunctionWithName:@"chat_vertex"];
    desc.fragmentFunction=[library newFunctionWithName:@"chat_fragment"];
    MTLRenderPipelineColorAttachmentDescriptor *color=desc.colorAttachments[0];
    color.pixelFormat=MTLPixelFormatBGRA8Unorm;
    color.blendingEnabled=YES;
    color.sourceRGBBlendFactor=color.sourceAlphaBlendFactor=MTLBlendFactorOne;
    color.destinationRGBBlendFactor=color.destinationAlphaBlendFactor=MTLBlendFactorOneMinusSourceAlpha;
    pipeline=[gpu newRenderPipelineStateWithDescriptor:desc error:&error];
    if(!pipeline)return NO;
    textures=[NSMutableDictionary dictionary];
    CAMetalLayer *layer=[CAMetalLayer layer];
    layer.device=gpu;layer.pixelFormat=color.pixelFormat;layer.framebufferOnly=YES;
    layer.opaque=YES;layer.colorspace=NSColorSpace.sRGBColorSpace.CGColorSpace;
    Host.pane.wantsLayer=YES;Host.pane.layer=layer;
    return YES;
}
static void Texture(uint64_t key,uint32_t op,uint32_t x,uint32_t y,uint32_t w,uint32_t h,const uint8_t *pixels){
    if(op==2){[textures removeObjectForKey:@(key)];return;}
    if(!pixels||!w||!h||w>16384||h>16384)return;
    if(op==3){
        if(fixture)return;
        NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:w pixelsHigh:h bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:w*4 bitsPerPixel:32];
        if(!rep.bitmapData)return;
        memcpy(rep.bitmapData,pixels,(size_t)w*h*4);
        NSData *png=[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        if(png){[NSPasteboard.generalPasteboard clearContents];[NSPasteboard.generalPasteboard setData:png forType:NSPasteboardTypePNG];}
        return;
    }
    id<MTLTexture> texture=textures[@(key)];
    if(op==0){
        MTLTextureDescriptor *desc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:w height:h mipmapped:NO];
        desc.storageMode=MTLStorageModeShared;
        texture=[gpu newTextureWithDescriptor:desc];
        if(!texture)return;
        textures[@(key)]=texture;
    }else if(last.status<MTLCommandBufferStatusCompleted)[last waitUntilCompleted];
    if(!texture||x+w>texture.width||y+h>texture.height)return;
    [texture replaceRegion:MTLRegionMake2D(x,y,w,h) mipmapLevel:0 withBytes:pixels bytesPerRow:w*4];
}
static void Begin(float ppp){
    if(!Host.active)return;
    CAMetalLayer *layer=(CAMetalLayer *)Host.pane.layer;
    NSSize size=Host.pane.bounds.size;
    density=ppp;pixelWidth=MAX(1,round(size.width*Host.scale));pixelHeight=MAX(1,round(size.height*Host.scale));
    if(pixelWidth>16384||pixelHeight>16384)return;
    id<MTLTexture> destination=nil;
    if(Host.shot.length&&fixture){
        if(!snapshot||snapshot.width!=pixelWidth||snapshot.height!=pixelHeight){
            MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:pixelWidth height:pixelHeight mipmapped:NO];
            d.usage=MTLTextureUsageRenderTarget;d.storageMode=MTLStorageModeShared;
            snapshot=[gpu newTextureWithDescriptor:d];
        }
        destination=snapshot;
    }else{
        layer.contentsScale=Host.scale;
        CGSize pixels=CGSizeMake(pixelWidth,pixelHeight);
        if(!CGSizeEqualToSize(layer.drawableSize,pixels))layer.drawableSize=pixels;
        drawable=layer.nextDrawable;destination=drawable.texture;
    }
    if(!destination)return;
    MTLRenderPassDescriptor *pass=MTLRenderPassDescriptor.renderPassDescriptor;
    pass.colorAttachments[0].texture=destination;
    pass.colorAttachments[0].loadAction=MTLLoadActionClear;
    pass.colorAttachments[0].storeAction=MTLStoreActionStore;
    pass.colorAttachments[0].clearColor=Dark()?MTLClearColorMake(.063,.055,.047,1):MTLClearColorMake(.984,.980,.969,1);
    frame=[paintQueue commandBuffer];encoder=[frame renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:pipeline];
    float span[]={pixelWidth/ppp,pixelHeight/ppp};
    [encoder setVertexBytes:span length:sizeof(span) atIndex:1];
    offset=0;
    if(last&&last.status<MTLCommandBufferStatusCompleted)meshBuffer=nil;
}
static void Mesh(uint64_t tex,float x1,float y1,float x2,float y2,const uint8_t *vertices,size_t nv,const uint32_t *indices,size_t ni){
    if(!encoder||!nv||!ni||!vertices||!indices||nv>5000000||ni>20000000)return;
    id<MTLTexture> texture=textures[@(tex)];if(!texture)return;
    NSUInteger x=fmax(0,roundf(x1*density)),y=fmax(0,roundf(y1*density));
    NSUInteger right=fmin(pixelWidth,fmax(0,roundf(x2*density))),bottom=fmin(pixelHeight,fmax(0,roundf(y2*density)));
    if(right<=x||bottom<=y)return;
    size_t v=nv*20,i=ni*4,n=(v+i+15)&~(size_t)15;
    if(!meshBuffer||offset+n>meshBuffer.length){
        meshBuffer=[gpu newBufferWithLength:MAX(n,1024*1024) options:MTLResourceStorageModeShared];
        offset=0;
    }
    if(!meshBuffer)return;
    uint8_t *p=(uint8_t *)meshBuffer.contents+offset;
    memcpy(p,vertices,v);memcpy(p+v,indices,i);
    [encoder setScissorRect:(MTLScissorRect){x,y,right-x,bottom-y}];
    [encoder setVertexBuffer:meshBuffer offset:offset atIndex:0];
    [encoder setFragmentTexture:texture atIndex:0];
    [encoder drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:ni indexType:MTLIndexTypeUInt32 indexBuffer:meshBuffer indexBufferOffset:offset+v];
    offset+=n;
}
static void End(void){
    if(!frame)return;
    [encoder endEncoding];encoder=nil;
    if(drawable)[frame presentDrawable:drawable];
    [frame commit];last=frame;frame=nil;drawable=nil;
}
static BOOL Capture(void){
    if(!fixture||!Host.shot.length)return NO;
    if(Host.pane.hidden)return YES;
    if(!snapshot)return NO;
    [last waitUntilCompleted];
    NSImage *window=[[NSImage alloc] initWithContentsOfFile:Host.shot];if(!window)return NO;
    NSBitmapImageRep *result=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:Host.dimensions.width*2 pixelsHigh:Host.dimensions.height*2 bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
    NSBitmapImageRep *chat=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:snapshot.width pixelsHigh:snapshot.height bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace bitmapFormat:0 bytesPerRow:snapshot.width*4 bitsPerPixel:32];
    if(!result||!chat)return NO;
    [snapshot getBytes:chat.bitmapData bytesPerRow:chat.bytesPerRow fromRegion:MTLRegionMake2D(0,0,snapshot.width,snapshot.height) mipmapLevel:0];
    uint8_t *rgba=chat.bitmapData;
    for(NSUInteger i=0;i<chat.bytesPerRow*chat.pixelsHigh;i+=4){
        uint8_t b=rgba[i];rgba[i]=rgba[i+2];rgba[i+2]=b;
    }
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithBitmapImageRep:result];
    [window drawInRect:NSMakeRect(0,0,result.pixelsWide,result.pixelsHigh)];
    [chat drawInRect:NSMakeRect(Host.side*2,0,snapshot.width,snapshot.height)];
    [NSGraphicsContext restoreGraphicsState];
    return [[result representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:Host.shot atomically:YES];
}
