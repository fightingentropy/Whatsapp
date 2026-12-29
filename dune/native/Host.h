#pragma once
#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#import <ImageIO/ImageIO.h>
#import <dlfcn.h>

typedef NSDictionary *Record;
static NSString *S(id s){return [s isKindOfClass:NSString.class]?s:@"";}
static NSArray *A(id a){return [a isKindOfClass:NSArray.class]?a:@[];}
static NSString *Decode(const uint8_t *bytes,uintptr_t len){
    return len?[[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding]?:@"":@"";
}
typedef struct {
    void (*wake)(uint64_t);
    void (*message)(const uint8_t *,size_t);
    void (*texture)(uint64_t,uint32_t,uint32_t,uint32_t,uint32_t,uint32_t,const uint8_t *);
    void (*begin)(float);
    void (*mesh)(uint64_t,float,float,float,float,const uint8_t *,size_t,const uint32_t *,size_t);
    void (*end)(void);
} WAHooks;
static struct {
    uint32_t (*abi)(void);
    uint32_t (*prepare)(void);
    uint32_t (*start)(WAHooks);
    void (*input)(const uint8_t *,size_t);
    void (*step)(float,float,float,uint32_t);
    void (*stop)(void);
} core;

@class WAPane;
@interface WAHost : NSObject<NSWindowDelegate>
@property NSWindow *window;
@property (strong) id<NSWindowDelegate> previous;
@property NSView *metal;
@property WAPane *pane;
@property Record inbox;
@property NSPoint caret;
@property BOOL active,drawing,refresh,closing,hide,ready,failed;
@property float side,zoom,scale;
@property NSSize dimensions;
@property NSMutableArray *events;
@property NSMutableSet *pending;
@property NSCache *avatars;
@property NSTimer *timer;
@property NSTrackingArea *tracking;
@property id monitor,notification;
@property NSString *shot,*scene,*cursor;
@property NSUInteger shotDelay;
@property NSEvent *press;
- (void)choose:(NSMenuItem *)item;
@end

@interface WAPane : NSView <NSTextInputClient,NSDraggingDestination>
@property NSString *preedit;
@property NSRange selection;
- (void)shortcut:(NSString *)key extra:(unsigned)flags;
@end
static WAHost *Host;
static BOOL fixture;
static Record current;
static void Schedule(uint64_t delay);
static void Step(void);
static void Send(Record r);
static void Command(NSString *op,NSString *key,NSString *text,NSInteger n);
static BOOL Dark(void){
    if(Host.inbox)return [Host.inbox[@"dark"] boolValue];
    return [[NSApp.effectiveAppearance bestMatchFromAppearancesWithNames:@[NSAppearanceNameDarkAqua,NSAppearanceNameAqua]] isEqual:NSAppearanceNameDarkAqua];
}
static void Post(Record r){if(r)[Host.events addObject:r];}
static void Layout(void){
    NSView *root=Host.window.contentView;
    CGFloat w=root?NSWidth(root.bounds):Host.dimensions.width,h=root?NSHeight(root.bounds):Host.dimensions.height;
    Host.side=(!Host.inbox||[Host.inbox[@"side"] boolValue])?MAX(260,MIN(w-420,round([Host.inbox[@"width"] doubleValue]?:320))):0;
    NSRect area=NSMakeRect(Host.side,0,w-Host.side,h);
    if(!NSEqualRects(Host.pane.frame,area)){Host.pane.frame=area;Host.refresh=YES;}
}
