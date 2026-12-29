#pragma once
#import "Host.h"

// A non-activating child keeps keyboard and IME focus in the editor. The
// panel lives only while a specific row is hovered in the active window.
static NSPanel *previewPanel;
static void HidePreview(void){
    if(!previewPanel)return;
    [Host.window removeChildWindow:previewPanel];
    [previewPanel orderOut:nil];previewPanel=nil;
}
static void ShowPreview(NSString *text){
    HidePreview();
    NSWindow *window=Host.window;
    if(!text.length||!window.keyWindow||NSEvent.pressedMouseButtons||Host.shot.length)return;
    NSPoint local=window.mouseLocationOutsideOfEventStream;
    if(local.x<0||local.x>=Host.side||!NSMouseInRect(local,window.contentView.bounds,NO))return;
    NSTextField *label=[NSTextField wrappingLabelWithString:text];
    label.font=[NSFont systemFontOfSize:13];label.maximumNumberOfLines=12;
    label.preferredMaxLayoutWidth=360;label.cell.truncatesLastVisibleLine=YES;
    NSSize size=[label.cell cellSizeForBounds:NSMakeRect(0,0,360,10000)];
    CGFloat height=MIN(206,ceil(size.height))+16;
    CGFloat width=MIN(360,ceil(size.width))+22;
    NSPoint p=[window convertPointToScreen:local];NSRect screen=window.screen.visibleFrame;
    CGFloat x=MIN(NSMaxX(screen)-width,MAX(NSMinX(screen),p.x+10));
    CGFloat y=p.y-height-22;
    if(y<NSMinY(screen))y=p.y+18;
    previewPanel=[[NSPanel alloc] initWithContentRect:NSMakeRect(x,y,width,height)
        styleMask:NSWindowStyleMaskBorderless|NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    previewPanel.releasedWhenClosed=NO;previewPanel.hasShadow=YES;
    previewPanel.ignoresMouseEvents=YES;previewPanel.opaque=NO;
    previewPanel.backgroundColor=NSColor.clearColor;
    NSView *view=previewPanel.contentView;
    view.wantsLayer=YES;view.layer.cornerRadius=8;view.layer.masksToBounds=YES;
    view.layer.backgroundColor=(Dark()?[NSColor colorWithWhite:0.16 alpha:1]:[NSColor colorWithWhite:0.98 alpha:1]).CGColor;
    label.textColor=Dark()?NSColor.whiteColor:NSColor.blackColor;
    label.frame=NSMakeRect(11,8,width-22,height-16);[view addSubview:label];
    [window addChildWindow:previewPanel ordered:NSWindowAbove];[previewPanel orderFront:nil];
}
