#import "Host.h"
#import "Pane.h"
#import "Metal.h"
#import "Preview.h"

static void Send(Record request){
    if(!Host.ready||Host.closing)return;
    NSData *data=[NSJSONSerialization dataWithJSONObject:request options:0 error:nil];
    if(data.length)core.input(data.bytes,data.length);
    Host.refresh=YES;Schedule(0);
}
static void Command(NSString *op,NSString *key,NSString *text,NSInteger n){
    Send(@{@"op":op,@"key":key?:@"",@"text":text?:@"",@"n":@(n)});
}
static void AlignWindow(void){
    NSWindow *w=Host.window;
    if(!w||(w.styleMask&NSWindowStyleMaskFullScreen))return;
    NSView *buttons=[w standardWindowButton:NSWindowCloseButton].superview,*container=buttons.superview;
    if(!buttons||!container)return;
    CGFloat height=Host.inbox&&![Host.inbox[@"linked"] boolValue]?28:60;
    NSRect frame=container.frame;
    frame.size.height=height;frame.origin.y=w.frame.size.height-height;
    if(!NSEqualRects(frame,container.frame))container.frame=frame;
    frame=buttons.frame;frame.origin.y=0;frame.size.height=height;
    if(!NSEqualRects(frame,buttons.frame))buttons.frame=frame;
    NSWindowButton kinds[]={NSWindowCloseButton,NSWindowMiniaturizeButton,NSWindowZoomButton};
    for(int i=0;i<3;i++){
        NSButton *button=[w standardWindowButton:kinds[i]];
        NSPoint origin=NSMakePoint(16+i*20,(height-NSHeight(button.frame))*.5);
        if(!NSEqualPoints(origin,button.frame.origin))[button setFrameOrigin:origin];
    }
}
static void Show(void){
    if(Host.shot.length)return;
    NSWindow *w=Host.window;if(w.miniaturized)[w deminiaturize:nil];
    [NSApp activateIgnoringOtherApps:YES];[w makeKeyAndOrderFront:nil];[w makeFirstResponder:Host.pane];
    Host.hide=NO;Host.refresh=YES;Schedule(0);
}
static void Close(BOOL explicitHide){
    HidePreview();
    if(Host.shot.length)return;
    if(explicitHide||[Host.inbox[@"keep"] boolValue]){
        Host.hide=YES;[Host.window orderOut:nil];[NSApp hide:nil];Schedule(0);
    }else Post(@{@"kind":@"quit"});
}
static void Message(const uint8_t *bytes,size_t n){
    @autoreleasepool{
        NSData *copy=[NSData dataWithBytesNoCopy:(void *)bytes length:n freeWhenDone:NO];
        Record r=[NSJSONSerialization JSONObjectWithData:copy options:0 error:nil];
        if(![r isKindOfClass:NSDictionary.class])return;
        NSString *kind=S(r[@"kind"]);
        if([kind isEqual:@"catalog"])Host.catalog=YES;
        else if([kind isEqual:@"inbox"]){
            Host.inbox=r;Host.zoom=[r[@"zoom"] floatValue]?:1;
            Layout();AlignWindow();Post(r);
        }else if([kind isEqual:@"caret"])Host.caret=NSMakePoint([r[@"x"] floatValue],[r[@"y"] floatValue]);
        else if([kind isEqual:@"cursor"]){
            NSString *name=S(r[@"name"]);
            if(![name isEqual:Host.cursor]&&Host.window){
                Host.cursor=name;
                NSCursor *cursor=[name isEqual:@"Text"]?NSCursor.IBeamCursor:[name isEqual:@"PointingHand"]?NSCursor.pointingHandCursor:[name isEqual:@"Grabbing"]?NSCursor.closedHandCursor:[name isEqual:@"Grab"]?NSCursor.openHandCursor:NSCursor.arrowCursor;
                if(NSPointInRect([Host.pane convertPoint:Host.window.mouseLocationOutsideOfEventStream fromView:nil],Host.pane.bounds))[cursor set];
            }
        }else if([kind isEqual:@"copy"]&&!fixture){
            [NSPasteboard.generalPasteboard clearContents];
            [NSPasteboard.generalPasteboard setString:S(r[@"text"]) forType:NSPasteboardTypeString];
        }else if([kind isEqual:@"url"]&&!fixture){
            NSURL *url=[NSURL URLWithString:S(r[@"url"])];
            if([@[@"https",@"http"] containsObject:url.scheme.lowercaseString]&&url.host.length&&!url.user&&!url.password)[NSWorkspace.sharedWorkspace openURL:url];
        }else if([kind isEqual:@"show"])Show();
        else if([kind isEqual:@"preview"]||[kind isEqual:@"findPreferences"])Post(r);
        else if([kind isEqual:@"find"]){[Host.window makeFirstResponder:Host.metal];Post(r);}
        else if([kind isEqual:@"minimize"])[Host.window miniaturize:nil];
        else if([kind isEqual:@"drag"]&&Host.press)[Host.window performWindowDragWithEvent:Host.press];
        else if([kind isEqual:@"hide"])Close(YES);
        else if([kind isEqual:@"close"])Close(NO);
        else if([kind isEqual:@"quit"])Post(r);
    }
}
static void Step(void){
    if(!Host.ready||Host.closing||Host.drawing)return;
    @autoreleasepool{
        Host.drawing=YES;Host.refresh=NO;
        NSWindow *w=Host.window;
        Host.active=Host.shot.length||(!Host.hide&&w.visible&&!w.miniaturized&&!NSApp.hidden);
        Host.scale=w?w.backingScaleFactor:2;
        Layout();
        unsigned flags=(Host.active?1:0)|((Host.active&&w.keyWindow)?2:0)|([[NSApp.effectiveAppearance bestMatchFromAppearancesWithNames:@[NSAppearanceNameDarkAqua,NSAppearanceNameAqua]] isEqual:NSAppearanceNameDarkAqua]?4:0)|((Host.side>0||w.styleMask&NSWindowStyleMaskFullScreen)?8:0);
        flags|=Host.surface==1?16:Host.surface==2?32:0;
        core.step(NSWidth(Host.pane.bounds),NSHeight(Host.pane.bounds),Host.scale,flags);
        Host.drawing=NO;
        if(Host.refresh)Schedule(0);
    }
}
static void Schedule(uint64_t delay){
    // This is also called by the worker. Retain no AppKit references there.
    if(delay>3600000)return;
    dispatch_async(dispatch_get_main_queue(),^{
        if(Host.closing||!Host.ready||Host.shot.length)return;
        double wait=MAX(Host.active?0.008:0.033,delay/1000.);
        if(Host.timer.valid&&Host.timer.fireDate.timeIntervalSinceNow<=wait)return;
        [Host.timer invalidate];
        Host.timer=[NSTimer timerWithTimeInterval:wait repeats:NO block:^(NSTimer *timer){
            Host.timer=nil;Step();
        }];
        [NSRunLoop.mainRunLoop addTimer:Host.timer forMode:NSRunLoopCommonModes];
    });
}
static void Item(NSMenu *menu,NSString *label,NSString *op,NSString *chat,NSInteger n){
    NSMenuItem *item=[menu addItemWithTitle:label action:@selector(choose:) keyEquivalent:@""];
    item.target=Host;item.representedObject=@{@"op":op,@"key":chat,@"n":@(n)};
}
static void Menu(NSString *key){
    HidePreview();
    if(Host.shot.length)return;
    NSMenu *menu=[NSMenu new];
    uint32_t flags=[Host.inbox[@"connected"] boolValue];
    if(key.length){
        Record chat=nil;
        for(Record r in A(Host.inbox[@"rows"]))if([r[@"id"] isEqual:key]&&[r[@"kind"] isEqual:@"chat"]){chat=r;break;}
        Record open=D(Host.inbox[@"header"]);
        BOOL current=[S(open[@"id"]) isEqual:key];
        if(!chat&&current)chat=open;
        if(!chat)return;
        BOOL phone=([chat[@"phone"] isKindOfClass:NSString.class]&&S(chat[@"phone"]).length)
            ||([chat[@"phone"] isKindOfClass:NSNumber.class]&&[chat[@"phone"] boolValue]);
        flags=(phone?8:0)|([chat[@"pinned"] boolValue]?64:0)|([chat[@"archived"] boolValue]?128:0)
            |([chat[@"muted"] boolValue]?256:0)|([chat[@"unread"] integerValue]?16384:0)|(current?32768:0);
    }
    // Blood decides visibility, captions and order. Only recognized roles
    // can bind to existing commands on the selected model identifier.
    uint8_t bytes[512];
    size_t end=desk_controls(key.length?15:16,flags,bytes,sizeof bytes);
    if(end>sizeof bytes)return;
    for(size_t pos=0;pos<end;){
        if(end-pos<2)return;
        uint8_t role=bytes[pos++],n=bytes[pos++];
        if(n>end-pos)return;
        NSString *label=[[NSString alloc] initWithBytes:bytes+pos length:n encoding:NSUTF8StringEncoding];
        if(!label)return;
        pos+=n;
        switch(role){
            case 13:Item(menu,label,@"number",key,0);break;
            case 14:Item(menu,label,@"mute",key,0);break;
            case 15:Item(menu,label,@"mute",key,-1);break;
            case 16:case 17:Item(menu,label,@"pin",key,role==16);break;
            case 18:case 19:Item(menu,label,@"archive",key,role==18);break;
            case 20:Item(menu,label,@"read",key,0);break;
            case 21:Item(menu,label,@"mute",key,28800);break;
            case 22:Item(menu,label,@"mute",key,604800);break;
            case 23:[menu addItem:NSMenuItem.separatorItem];break;
            case 24:Item(menu,label,@"info",key,0);break;
            case 25:Item(menu,label,@"closeChat",key,0);break;
            case 30:Item(menu,label,@"new",@"",0);break;
            case 31:Item(menu,label,@"settings",@"",0);break;
            case 32:Item(menu,label,@"shortcuts",@"",0);break;
            case 33:Item(menu,label,@"about",@"",0);break;
            case 34:Item(menu,label,@"reconnect",@"",0);break;
            default:return;
        }
    }
    [menu popUpMenuPositioningItem:nil atLocation:NSEvent.mouseLocation inView:nil];
}
@implementation WAHost
// The Blood sidebar and empty state are outside the rich editor's NSView.
// Register the window as a fallback and use the same admission path.
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender{return [Host.pane draggingEntered:sender];}
- (void)draggingExited:(id<NSDraggingInfo>)sender{[Host.pane draggingExited:sender];}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender{return [Host.pane performDragOperation:sender];}
- (BOOL)respondsToSelector:(SEL)s{return [super respondsToSelector:s]||[_previous respondsToSelector:s];}
- (id)forwardingTargetForSelector:(SEL)s{return [_previous respondsToSelector:s]?_previous:[super forwardingTargetForSelector:s];}
- (BOOL)windowShouldClose:(NSWindow *)w{Close(NO);return NO;}
- (void)windowDidResize:(NSNotification *)n{
    HidePreview();
    if([_previous respondsToSelector:_cmd])[_previous windowDidResize:n];
    Layout();AlignWindow();Schedule(0);
    Post(@{@"kind":@"size",@"width":@(Host.side),@"rail":@(Host.rail)});
}
- (void)windowDidBecomeKey:(NSNotification *)n{if([_previous respondsToSelector:_cmd])[_previous windowDidBecomeKey:n];Schedule(0);}
- (void)windowDidResignKey:(NSNotification *)n{HidePreview();if([_previous respondsToSelector:_cmd])[_previous windowDidResignKey:n];Schedule(0);}
- (void)windowDidMiniaturize:(NSNotification *)n{if([_previous respondsToSelector:_cmd])[_previous windowDidMiniaturize:n];Schedule(0);}
- (void)windowDidDeminiaturize:(NSNotification *)n{if([_previous respondsToSelector:_cmd])[_previous windowDidDeminiaturize:n];Schedule(0);}
- (void)choose:(NSMenuItem *)sender{
    Record r=sender.representedObject;Command(r[@"op"],r[@"key"],@"",[r[@"n"] integerValue]);
    [Host.window makeFirstResponder:Host.pane];
}
@end

#import "Loader.h"
#import "Interface.h"
