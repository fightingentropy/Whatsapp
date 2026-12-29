#pragma once
#import "Host.h"
#import "Agent.h"

// The production bundle never resolves helper code through PATH, cwd or
// settings. There is no automatic fallback from an offline demo to a worker.
static uint32_t Prepare(void){
    NSArray<NSString *> *args=NSProcessInfo.processInfo.arguments;
    uint32_t agent=WAAgentPrepare(args);
    if(agent)return agent;
    Host=[WAHost new];Host.events=[NSMutableArray array];Host.zoom=1;Host.shotDelay=1000;
    Host.dimensions=NSMakeSize(1180,780);
    for(NSUInteger i=1;i<args.count;i++){
        NSString *a=args[i];
        if([a isEqual:@"agent"])break;
        if([a isEqual:@"--demo"]||[a hasPrefix:@"--demo-"])fixture=YES;
        NSString *key=[a componentsSeparatedByString:@"="].firstObject;
        if(![@[@"--demo-shot",@"--demo-shot-delay",@"--demo-page",@"--demo-size"] containsObject:key])continue;
        NSString *v=nil;
        if(a.length>key.length)v=[a substringFromIndex:key.length+1];
        else if(i+1<args.count)v=args[++i];
        if(!v.length)return 64;
        if([key isEqual:@"--demo-shot"])Host.shot=v;
        if([key isEqual:@"--demo-page"])Host.scene=v;
        if([key isEqual:@"--demo-shot-delay"])Host.shotDelay=(NSUInteger)MAX(50,MIN(30000,v.integerValue));
        if([key isEqual:@"--demo-size"]){
            NSArray *parts=[v componentsSeparatedByString:@"x"];
            if(parts.count!=2)return 64;
            NSInteger w=[parts[0] integerValue],h=[parts[1] integerValue];
            if(w<720||w>3840||h<480||h>2160)return 64;
            Host.dimensions=NSMakeSize(w,h);
        }
    }
    NSBundle *bundle=NSBundle.mainBundle;
    NSString *base=[bundle.bundlePath.pathExtension isEqual:@"app"]?bundle.privateFrameworksPath:bundle.executablePath.stringByDeletingLastPathComponent;
    NSString *path=[base stringByAppendingPathComponent:fixture?@"libwhatsapp_fixture.dylib":@"libwhatsapp_core.dylib"];
    if(!path.isAbsolutePath)return 70;
    void *lib=dlopen(path.fileSystemRepresentation,RTLD_NOW|RTLD_LOCAL|RTLD_FIRST);
    if(!lib){
        if(fixture)fprintf(stderr,"Offline demo core unavailable. Build dune/scripts/core.sh fixture first.\n");
        else fprintf(stderr,"Could not open the bundled desktop core.\n");
        return 70;
    }
#define BIND(name) core.name=dlsym(lib,"wa_" #name); if(!core.name)return 70
    BIND(abi);BIND(prepare);BIND(start);BIND(input);BIND(step);BIND(stop);
    BIND(index);BIND(lookup);BIND(project);
#undef BIND
    if(core.abi()!=(fixture?138:137))return 70;
    ConversationLayout layout={desk_window,desk_measure,desk_evict,desk_bubble_parts,desk_bubble_width,desk_card_width,desk_edge_scroll,desk_completion,desk_media_size,
        desk_controls,desk_compose_event,desk_choice,desk_field_layout,
        desk_body_layout,desk_footer_layout,desk_reactions,desk_dialog_layout,desk_directory,desk_archive_pull,desk_meter,desk_viewer};
    WAEngine engine={desk_markup,desk_copy,desk_selection,desk_suggestions,desk_draft,desk_page,desk_merge,layout,
        {WAStreamPreview,desk_clip_annex,desk_animation_tick,desk_animation_cache,desk_clip_canvas,desk_clip_size},
        desk_history_query,desk_history_terms};
    uint32_t rc=core.prepare(engine);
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
        if(!fixture){[w setFrameUsingName:@"org.erlin.whatsapp.dune"];[w setFrameAutosaveName:@"org.erlin.whatsapp.dune"];}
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
