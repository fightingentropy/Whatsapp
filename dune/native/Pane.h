#pragma once
#import "Host.h"

static NSNumber *Flags(NSEvent *e){
    NSEventModifierFlags m=e.modifierFlags;
    return @((m&NSEventModifierFlagControl?1:0)|(m&NSEventModifierFlagOption?2:0)|
             (m&NSEventModifierFlagShift?4:0)|(m&NSEventModifierFlagCommand?8:0));
}
static NSString *KeyName(NSEvent *event){
    switch(event.keyCode){
        case 36:case 76:return @"Enter";
        case 48:return @"Tab";
        case 49:return @"Space";
        case 51:return @"Backspace";
        case 53:return @"Escape";
        case 115:return @"Home";
        case 116:return @"PageUp";
        case 117:return @"Delete";
        case 119:return @"End";
        case 121:return @"PageDown";
        case 123:return @"ArrowLeft";
        case 124:return @"ArrowRight";
        case 125:return @"ArrowDown";
        case 126:return @"ArrowUp";
    }
    return event.charactersIgnoringModifiers.uppercaseString?:@"";
}
static void SendPoint(NSEvent *e,NSString *op){
    NSPoint p=[Host.pane convertPoint:e.locationInWindow fromView:nil];
    Send(@{@"op":op,@"flags":Flags(e),@"n":@(e.buttonNumber),@"x":@(p.x),@"y":@(p.y)});
}
static NSString *Plain(id text){return [text isKindOfClass:NSAttributedString.class]?[text string]:S(text);}
@implementation WAPane
- (BOOL)isFlipped{return YES;}
- (BOOL)acceptsFirstResponder{return YES;}
- (BOOL)acceptsFirstMouse:(NSEvent *)e{return YES;}
- (BOOL)isOpaque{return YES;}
- (BOOL)becomeFirstResponder{Schedule(0);return YES;}
- (void)updateTrackingAreas{
    [super updateTrackingAreas];
    if(Host.tracking)[self removeTrackingArea:Host.tracking];
    Host.tracking=[[NSTrackingArea alloc] initWithRect:NSZeroRect options:NSTrackingInVisibleRect|NSTrackingActiveInKeyWindow|NSTrackingMouseMoved|NSTrackingMouseEnteredAndExited|NSTrackingEnabledDuringMouseDrag owner:self userInfo:nil];
    [self addTrackingArea:Host.tracking];
}
- (void)mouseEntered:(NSEvent *)e{SendPoint(e,@"point");}
- (void)mouseMoved:(NSEvent *)e{SendPoint(e,@"point");}
- (void)mouseExited:(NSEvent *)e{if(!NSEvent.pressedMouseButtons)Command(@"exit",nil,nil,0);}
- (void)mouseDown:(NSEvent *)e{
    [self.window makeFirstResponder:self];Host.press=e;
    SendPoint(e,@"point");SendPoint(e,@"press");Step();Host.press=nil;
}
- (void)mouseUp:(NSEvent *)e{SendPoint(e,@"release");Step();}
- (void)mouseDragged:(NSEvent *)e{SendPoint(e,@"point");}
- (void)rightMouseDown:(NSEvent *)e{[self mouseDown:e];}
- (void)rightMouseUp:(NSEvent *)e{[self mouseUp:e];}
- (void)rightMouseDragged:(NSEvent *)e{[self mouseDragged:e];}
- (void)otherMouseDown:(NSEvent *)e{[self mouseDown:e];}
- (void)otherMouseUp:(NSEvent *)e{[self mouseUp:e];}
- (void)otherMouseDragged:(NSEvent *)e{[self mouseDragged:e];}
- (void)scrollWheel:(NSEvent *)e{
    CGFloat m=e.hasPreciseScrollingDeltas?1:28;
    NSEventPhase phase=e.phase?:e.momentumPhase;
    NSInteger n=phase==NSEventPhaseBegan?1:phase==NSEventPhaseEnded?2:phase==NSEventPhaseCancelled?3:0;
    SendPoint(e,@"point");Send(@{@"op":@"scroll",@"dx":@(e.scrollingDeltaX*m),@"dy":@(e.scrollingDeltaY*m),@"flags":Flags(e),@"n":@(n)});
}
- (void)magnifyWithEvent:(NSEvent *)e{Send(@{@"op":@"magnify",@"flags":Flags(e),@"delta":@(e.magnification)});}
- (void)flagsChanged:(NSEvent *)e{Send(@{@"op":@"modifiers",@"flags":Flags(e)});}
- (void)shortcut:(NSString *)key extra:(unsigned)flags{
    Send(@{@"op":@"key",@"key":key,@"flags":@(8|flags)});
    Send(@{@"op":@"up",@"key":key,@"flags":@(8|flags)});
}
- (void)selectAll:(id)sender{[self shortcut:@"A" extra:0];}
- (void)undo:(id)sender{[self shortcut:@"Z" extra:0];}
- (void)redo:(id)sender{[self shortcut:@"Z" extra:4];}
- (void)copy:(id)sender{Command(@"copy",nil,nil,0);}
- (void)cut:(id)sender{Command(@"cut",nil,nil,0);}
- (void)paste:(id)sender{
    if(!fixture)Command(@"paste",nil,[NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString],0);
}
- (void)keyDown:(NSEvent *)e{
    if(self.hasMarkedText){[self interpretKeyEvents:@[e]];return;}
    NSString *key=KeyName(e);
    NSUInteger flags=Flags(e).unsignedIntegerValue;
    if(flags==2 && (e.keyCode==125||e.keyCode==126) && [Host.inbox[@"linked"] boolValue] && ![Host.inbox[@"blocked"] boolValue]){
        Post(@{@"kind":@"navigate",@"down":@(e.keyCode==125)});
        return;
    }
    if(flags&8){
        if([key isEqual:@"C"]){[self copy:nil];return;}
        if([key isEqual:@"X"]){[self cut:nil];return;}
        if([key isEqual:@"V"]){[self paste:nil];return;}
    }
    Send(@{@"op":@"key",@"key":key,@"flags":@(flags),@"n":@(e.isARepeat)});
    if(!(flags&9)&&e.keyCode!=36&&e.keyCode!=76&&e.keyCode!=48&&e.keyCode!=51&&e.keyCode!=53&&e.keyCode<115)[self interpretKeyEvents:@[e]];
}
- (void)keyUp:(NSEvent *)e{Send(@{@"op":@"up",@"key":KeyName(e),@"flags":Flags(e)});}
- (void)insertText:(id)text replacementRange:(NSRange)replacementRange{
    NSString *value=Plain(text);BOOL marked=self.hasMarkedText;
    _preedit=nil;
    if(value.length)Send(@{@"op":marked?@"commit":@"typing",@"text":value,@"flags":Flags(NSApp.currentEvent)});
}
- (void)doCommandBySelector:(SEL)selector{}
- (BOOL)hasMarkedText{return _preedit.length>0;}
- (NSRange)markedRange{return self.hasMarkedText?NSMakeRange(0,_preedit.length):NSMakeRange(NSNotFound,0);}
- (NSRange)selectedRange{return self.hasMarkedText?_selection:NSMakeRange(0,0);}
- (void)setMarkedText:(id)text selectedRange:(NSRange)selected replacementRange:(NSRange)replacement{
    _preedit=Plain(text);_selection=selected;Command(@"ime",nil,_preedit,0);
}
- (void)unmarkText{_preedit=nil;Command(@"ime",nil,@"",0);}
- (NSArray *)validAttributesForMarkedText{return @[];}
- (NSAttributedString *)attributedSubstringForProposedRange:(NSRange)range actualRange:(NSRangePointer)actual{return nil;}
- (NSUInteger)characterIndexForPoint:(NSPoint)p{return NSNotFound;}
- (NSRect)firstRectForCharacterRange:(NSRange)range actualRange:(NSRangePointer)actual{
    NSRect r=NSMakeRect(Host.caret.x*Host.zoom,Host.caret.y*Host.zoom,1,19);
    return [self.window convertRectToScreen:[self convertRect:r toView:nil]];
}
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender{
    BOOL allowed=!fixture&&[Host.inbox[@"linked"] boolValue]&&![Host.inbox[@"blocked"] boolValue]&&[sender.draggingPasteboard canReadObjectForClasses:@[NSURL.class] options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
    if(allowed)Post(@{@"kind":@"dropHover",@"inside":@YES});
    return allowed?NSDragOperationCopy:NSDragOperationNone;
}
- (void)draggingExited:(id<NSDraggingInfo>)sender{Post(@{@"kind":@"dropHover",@"inside":@NO});}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender{
    [self draggingExited:sender];
    if(fixture||![Host.inbox[@"linked"] boolValue]||[Host.inbox[@"blocked"] boolValue])return NO;
    NSArray *items=[sender.draggingPasteboard readObjectsForClasses:@[NSURL.class] options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
    NSMutableArray *paths=[NSMutableArray array];
    for(NSURL *url in items)if(url.isFileURL&&url.path.length)[paths addObject:url.path];
    if(!paths.count)return NO;
    Send(@{@"op":@"drop",@"files":paths});return YES;
}
@end
