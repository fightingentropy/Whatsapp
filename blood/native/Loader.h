#pragma once
#import "Host.h"
#import "Agent.h"

// The production bundle never resolves helper code through PATH, cwd or
// settings. There is no automatic fallback from an offline demo to a worker.
static uint32_t Prepare(void){
    NSData *plan=nil;
    uint32_t command=WALaunch(NSProcessInfo.processInfo.arguments,&plan);
    if(command!=255)return command;
    NSDictionary *options=[NSJSONSerialization JSONObjectWithData:plan options:0 error:NULL];
    if(![options isKindOfClass:NSDictionary.class] || ![options[@"fixture"] isKindOfClass:NSNumber.class])return 70;
    fixture=[options[@"fixture"] boolValue];
    Host=[WAHost new];Host.events=[NSMutableArray array];Host.zoom=1;
    Host.dimensions=NSMakeSize([options[@"width"] unsignedIntegerValue],[options[@"height"] unsignedIntegerValue]);
    Host.shotDelay=[options[@"delay"] unsignedIntegerValue];
    if([options[@"demo_shot"] isKindOfClass:NSString.class])Host.shot=options[@"demo_shot"];
    if([options[@"demo_page"] isKindOfClass:NSString.class])Host.scene=options[@"demo_page"];
    NSBundle *bundle=NSBundle.mainBundle;
    NSString *base=[bundle.bundlePath.pathExtension isEqual:@"app"]?bundle.privateFrameworksPath:bundle.executablePath.stringByDeletingLastPathComponent;
    NSString *path=[base stringByAppendingPathComponent:fixture?@"libwhatsapp_fixture.dylib":@"libwhatsapp_core.dylib"];
    if(!path.isAbsolutePath)return 70;
    void *lib=dlopen(path.fileSystemRepresentation,RTLD_NOW|RTLD_LOCAL|RTLD_FIRST);
    if(!lib){
        if(fixture)fprintf(stderr,"Offline demo core unavailable. Build blood/scripts/core.sh fixture first.\n");
        else fprintf(stderr,"Could not open the bundled desktop core.\n");
        return 70;
    }
#define BIND(name) core.name=dlsym(lib,"wa_" #name); if(!core.name)return 70
    BIND(abi);BIND(prepare);BIND(start);BIND(input);BIND(step);BIND(stop);
    BIND(index);BIND(lookup);BIND(project);
#undef BIND
    if(core.abi()!=(fixture?142:141))return 70;
    ConversationLayout layout={desk_window,desk_measure,desk_evict,desk_bubble_parts,desk_bubble_width,desk_card_width,desk_edge_scroll,desk_completion,desk_media_size,
        desk_controls,desk_compose_event,desk_choice,desk_field_layout,
        desk_body_layout,desk_footer_layout,desk_reactions,desk_dialog_layout,desk_directory,desk_archive_pull,desk_meter,desk_viewer};
    WAEngine engine={desk_markup,desk_copy,desk_selection,desk_suggestions,desk_draft,desk_page,desk_merge,layout,
        {WAStreamPreview,desk_clip_annex,desk_animation_tick,desk_animation_cache,desk_clip_canvas,desk_clip_size}};
    WAWorker worker={desk_history_query,desk_history_terms,desk_worker_wake,desk_history_store};
    uint32_t rc=core.prepare(engine,worker,plan.bytes,plan.length);
    current=@{@"shot":Host.shot?:@"",@"scene":Host.scene?:@"",@"width":@(Host.dimensions.width),@"height":@(Host.dimensions.height),@"delay":@(Host.shotDelay)};
    return rc;
}
static uint32_t Attach(void){
    Host.pane=[[WAPane alloc] initWithFrame:NSMakeRect(0,0,860,780)];
    if(!PreparePainter())return 70;
    if(!Host.shot.length){
        for(NSWindow *w in NSApp.windows)if([w.title isEqual:@"Whatsapp"]){Host.window=w;break;}
        NSWindow *w=Host.window;if(!w)return 70;
        NSView *content=w.contentView;
        Host.metal=content.subviews.lastObject;
        for(NSView *v in content.subviews)if([NSStringFromClass(v.class) isEqual:@"UiMetalView"])Host.metal=v;
        w.styleMask|=NSWindowStyleMaskFullSizeContentView;
        w.titlebarAppearsTransparent=YES;w.titleVisibility=NSWindowTitleHidden;
        w.acceptsMouseMovedEvents=YES;w.movableByWindowBackground=NO;
        if(!fixture){
            if(![w setFrameUsingName:@"org.erlin.whatsapp.blood"])[w setFrameUsingName:@"org.erlin.whatsapp.dune"];
            [w setFrameAutosaveName:@"org.erlin.whatsapp.blood"];
        }
        [content addSubview:Host.pane];[Host.pane registerForDraggedTypes:@[NSPasteboardTypeFileURL]];
        Host.previous=w.delegate;w.delegate=Host;
        if(!fixture)[w registerForDraggedTypes:@[NSPasteboardTypeFileURL]];
        Host.monitor=[NSEvent addLocalMonitorForEventsMatchingMask:(NSEventMaskKeyDown|NSEventMaskScrollWheel|NSEventMaskLeftMouseDown|NSEventMaskRightMouseDown) handler:^NSEvent *(NSEvent *e){
            HidePreview();
            if(e.type!=NSEventTypeKeyDown||e.window!=Host.window||!(e.modifierFlags&NSEventModifierFlagCommand))return e;
            if(Host.window.firstResponder==Host.pane){
                NSString *key=KeyName(e);
                if([@[@"H",@"M",@"Tab",@"Space"] containsObject:key])return e;
                [Host.pane keyDown:e];return nil;
            }
            return e;
        }];
        Host.notification=[NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidBecomeActiveNotification object:NSApp queue:nil usingBlock:^(NSNotification *n){if(Host.hide)Show();else Schedule(0);}];
        [w makeFirstResponder:Host.pane];
    }
    AlignWindow();Layout();
    WAHooks hooks={Schedule,Message,Texture,Begin,Mesh,End,desk_drop_policy};
    uint32_t result=core.start(hooks);
    if(result)return result==2?1:70;
    Host.ready=YES;Step();return 0;
}
static void Stop(void){
    if(Host.closing)return;
    Host.closing=YES;HidePreview();
    [Host.timer invalidate];Host.timer=nil;
    if(Host.monitor)[NSEvent removeMonitor:Host.monitor];
    if(Host.notification)[NSNotificationCenter.defaultCenter removeObserver:Host.notification];
    Host.window.delegate=Host.previous;Host.previous=nil;
    if(Host.ready){Host.ready=NO;core.stop();}
    [last waitUntilCompleted];[textures removeAllObjects];
    [Host.pane removeFromSuperview];
}
