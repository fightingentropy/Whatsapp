#pragma once
#import "Clip.h"
#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#import <ImageIO/ImageIO.h>
#import <dlfcn.h>

typedef NSDictionary *Record;
static Record D(id r){return [r isKindOfClass:NSDictionary.class]?r:nil;}
static NSString *S(id s){return [s isKindOfClass:NSString.class]?s:@"";}
static NSArray *A(id a){return [a isKindOfClass:NSArray.class]?a:@[];}
static NSString *Decode(const uint8_t *bytes,uintptr_t len){
    return len?[[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding]?:@"":@"";
}
// Pure Blood functions used by the embedded rich-widget layout pass.
extern uint32_t desk_window(uint32_t,uint32_t,uint64_t,uint64_t,uint64_t *,size_t,float *,size_t);
extern uint64_t desk_measure(uint32_t,uint32_t,uint64_t,uint64_t,uint64_t,float,float);
extern uint64_t desk_evict(uint32_t,const uint64_t *,size_t,const uint8_t *,size_t,uint64_t *,size_t);
extern uint32_t desk_bubble_parts(uint32_t);
extern float desk_bubble_width(float,uint32_t);
extern float desk_card_width(float,float);
extern float desk_edge_scroll(float,float,float,float);
extern uint64_t desk_suggestions(uint32_t,const uint8_t *,size_t,const uint64_t *,size_t,const uint8_t *,size_t,const uint64_t *,size_t,uint64_t *,size_t);
extern uint64_t desk_draft(const uint8_t *,size_t,const uint8_t *,size_t,const uint64_t *,size_t,uint8_t *,size_t,uint64_t *,size_t);
extern uint32_t desk_page(uint32_t,uint32_t,uint64_t,uint64_t *,size_t);
extern uint64_t desk_merge(uint32_t,uint64_t,const uint64_t *,size_t,uint64_t *,size_t);
extern uint32_t desk_completion(const uint8_t *,size_t,uint64_t,uint32_t,uint64_t *,size_t);
extern uint64_t desk_media_size(float,float,float,float,uint32_t,float *,size_t);
extern uint64_t desk_markup(const uint32_t *,size_t,const uint32_t *,size_t,uint32_t *,size_t);
extern uint64_t desk_copy(const uint8_t *,size_t,const uint64_t *,size_t,const uint8_t *,size_t,uint8_t *,size_t);
extern uint32_t desk_selection(uint32_t,const float *,size_t,float *,size_t);
extern uint32_t desk_viewer(uint32_t,const float *,size_t,float *,size_t);
extern uint64_t desk_meter(uint32_t,float,float,float,const float *,size_t,float *,size_t);
extern uint32_t desk_archive_pull(uint32_t,uint32_t,double,float,float,float,float,float,float *,size_t);
extern uint64_t desk_dialog_layout(uint32_t,float,float,float *,size_t);
extern uint64_t desk_directory(const uint64_t *,size_t,const uint8_t *,size_t,const uint8_t *,size_t,uint64_t *,size_t);
extern uint64_t desk_controls(uint32_t,uint32_t,uint8_t *,size_t);
extern uint32_t desk_compose_event(uint32_t,uint32_t);
extern uint64_t desk_choice(uint64_t,uint64_t,uint64_t,uint32_t);
extern uint64_t desk_field_layout(float,float,float,float,float *,size_t);
extern uint64_t desk_body_layout(float,float,float,float,float,float *,size_t);
extern uint64_t desk_footer_layout(float,float,uint32_t,float *,size_t);
extern uint64_t desk_reactions(const uint64_t *,size_t,uint64_t *,size_t);
extern uint64_t desk_drop_policy(uint32_t,uint8_t *,size_t);
typedef struct {
    uint32_t (*window)(uint32_t,uint32_t,uint64_t,uint64_t,uint64_t *,size_t,float *,size_t);
    uint64_t (*measure)(uint32_t,uint32_t,uint64_t,uint64_t,uint64_t,float,float);
    uint64_t (*evict)(uint32_t,const uint64_t *,size_t,const uint8_t *,size_t,uint64_t *,size_t);
    uint32_t (*parts)(uint32_t);
    float (*width)(float,uint32_t);
    float (*card)(float,float);
    float (*edge)(float,float,float,float);
    uint32_t (*completion)(const uint8_t *,size_t,uint64_t,uint32_t,uint64_t *,size_t);
    uint64_t (*media)(float,float,float,float,uint32_t,float *,size_t);
    uint64_t (*controls)(uint32_t,uint32_t,uint8_t *,size_t);
    uint32_t (*compose_event)(uint32_t,uint32_t);
    uint64_t (*choice)(uint64_t,uint64_t,uint64_t,uint32_t);
    uint64_t (*field_layout)(float,float,float,float,float *,size_t);
    uint64_t (*body_layout)(float,float,float,float,float,float *,size_t);
    uint64_t (*footer_layout)(float,float,uint32_t,float *,size_t);
    uint64_t (*reactions)(const uint64_t *,size_t,uint64_t *,size_t);
    uint64_t (*dialog)(uint32_t,float,float,float *,size_t);
    uint64_t (*directory)(const uint64_t *,size_t,const uint8_t *,size_t,const uint8_t *,size_t,uint64_t *,size_t);
    uint32_t (*pull)(uint32_t,uint32_t,double,float,float,float,float,float,float *,size_t);
    uint64_t (*meter)(uint32_t,float,float,float,const float *,size_t,float *,size_t);
    uint32_t (*viewer)(uint32_t,const float *,size_t,float *,size_t);
} ConversationLayout;
typedef struct {
    uint64_t (*markup)(const uint32_t *,size_t,const uint32_t *,size_t,uint32_t *,size_t);
    uint64_t (*copy)(const uint8_t *,size_t,const uint64_t *,size_t,const uint8_t *,size_t,uint8_t *,size_t);
    uint32_t (*selection)(uint32_t,const float *,size_t,float *,size_t);
    uint64_t (*suggestions)(uint32_t,const uint8_t *,size_t,const uint64_t *,size_t,const uint8_t *,size_t,const uint64_t *,size_t,uint64_t *,size_t);
    uint64_t (*draft)(const uint8_t *,size_t,const uint8_t *,size_t,const uint64_t *,size_t,uint8_t *,size_t,uint64_t *,size_t);
    uint32_t (*page)(uint32_t,uint32_t,uint64_t,uint64_t *,size_t);
    uint64_t (*merge)(uint32_t,uint64_t,const uint64_t *,size_t,uint64_t *,size_t);
    ConversationLayout layout;
    WAPlayback playback;
} WAEngine;
typedef struct {
    uint64_t (*history_query)(uint32_t,uint32_t,uint64_t,uint64_t,uint8_t *,size_t);
    uint64_t (*history_terms)(const uint8_t *,size_t,const uint8_t *,size_t,uint8_t *,size_t,uint64_t *,size_t);
    uint64_t (*wake_delay)(uint32_t,uint64_t);
    uint64_t (*store)(uint32_t,uint32_t,uint32_t,uint8_t *,size_t);
} WAWorker;
extern uint64_t desk_worker_wake(uint32_t,uint64_t);
extern uint64_t desk_history_store(uint32_t,uint32_t,uint32_t,uint8_t *,size_t);
extern uint64_t desk_history_query(uint32_t,uint32_t,uint64_t,uint64_t,uint8_t *,size_t);
extern uint64_t desk_history_terms(const uint8_t *,size_t,const uint8_t *,size_t,uint8_t *,size_t,uint64_t *,size_t);
typedef struct {
    void (*wake)(uint64_t);
    void (*message)(const uint8_t *,size_t);
    void (*texture)(uint64_t,uint32_t,uint32_t,uint32_t,uint32_t,uint32_t,const uint8_t *);
    void (*begin)(float);
    void (*mesh)(uint64_t,float,float,float,float,const uint8_t *,size_t,const uint32_t *,size_t);
    void (*end)(void);
    uint64_t (*drop_policy)(uint32_t,uint8_t *,size_t);
} WAHooks;
static struct {
    uint32_t (*abi)(void);
    uint32_t (*prepare)(WAEngine,WAWorker,const uint8_t *,size_t);
    uint32_t (*start)(WAHooks);
    size_t (*index)(uint64_t *,size_t,uint32_t);
    size_t (*lookup)(uint64_t,uint64_t,uint8_t *,size_t);
    void (*project)(const uint64_t *,size_t);
    void (*input)(const uint8_t *,size_t);
    void (*step)(float,float,float,uint32_t);
    void (*stop)(void);
} core;

@class WAPane;
@interface WAHost : NSObject<NSWindowDelegate,NSDraggingDestination>
@property NSWindow *window;
@property (strong) id<NSWindowDelegate> previous;
@property NSView *metal;
@property WAPane *pane;
@property Record inbox;
@property NSPoint caret;
@property BOOL catalog,active,drawing,refresh,closing,hide,ready,failed;
@property float side,zoom,scale,header,rail,desiredRail;
@property NSUInteger surface;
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
    Host.rail=Host.surface==1&&Host.desiredRail?MIN(420,MAX(240,Host.desiredRail)):0;
    if(Host.rail>0&&w<Host.side+Host.rail+390)Host.side=0;
    if(Host.rail>0)Host.rail=MIN(Host.rail,w-Host.side-360);
    NSRect area=NSMakeRect(Host.side,root.isFlipped?Host.header:0,w-Host.side-Host.rail,h-Host.header);
    if(!NSEqualRects(Host.pane.frame,area)){Host.pane.frame=area;Host.refresh=YES;}
}
