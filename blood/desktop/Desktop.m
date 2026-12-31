// macOS and SQLite bindings. The only network entry points are in the
// statically linked protocol adapter. Never open a session in demo mode.
#import <AppKit/AppKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <sqlite3.h>
#import <sys/file.h>
#import <sys/stat.h>
#import <unistd.h>
#import "Agent.h"
#import "Alerts.h"
#import "Preview.h"
#import "SavedHistory.h"
#import "AgentVersion.h"
#import "../lib/libprotocol.h"

static NSDictionary *plan, *event;
static NSArray *rows;
// Keep the current event batch until the Blood archive commits it.
static NSMutableArray<NSDictionary *> *pending;
static NSUInteger cursor;
static NSString *profile, *requestID, *filename, *filetype, *sourceURL;
static sqlite3 *db;
static int lockFD=-1,profileFD=-1;
static BOOL fixture,offline,linking;
static NSString *archiveFolder;
NSString *WACurrentArchiveFolder(void){return db&&!fixture?archiveFolder:nil;}
static NSWindow *window;
static NSString *string(const void *p,size_t n) {
    return [[NSString alloc] initWithBytes:p length:n encoding:NSUTF8StringEncoding] ?: @"";
}
static BOOL openProfile(void) {
    if(fixture)return YES;
    umask(077);
    NSFileManager *fm=NSFileManager.defaultManager;
    NSString *root=[fm URLsForDirectory:NSApplicationSupportDirectory inDomains:NSUserDomainMask].firstObject.path;
    profile=[root stringByAppendingPathComponent:@"org.erlin.whatsapp.blood"];
    if(!profile.isAbsolutePath||![fm createDirectoryAtPath:profile withIntermediateDirectories:YES
        attributes:@{NSFilePosixPermissions:@0700} error:NULL])return NO;
    struct stat st;
    if(lstat(profile.fileSystemRepresentation,&st)||!S_ISDIR(st.st_mode)||st.st_uid!=getuid()||(st.st_mode&0077))return NO;
    // Take the directory lock without creating a file on first offline use.
    profileFD=open(profile.fileSystemRepresentation,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    if(profileFD<0||flock(profileFD,LOCK_EX|LOCK_NB))return NO;
    NSString *lock=[profile stringByAppendingPathComponent:@"session.lock"];
    if(missingItem(lock))return YES;
    lockFD=open(lock.fileSystemRepresentation,O_RDWR|O_NOFOLLOW|O_CLOEXEC);
    return lockFD>=0&&!flock(lockFD,LOCK_EX|LOCK_NB);
}
static BOOL beginLink(void) {
    if(fixture||offline||!profile||profileFD<0||linking)return NO;
    if(lockFD<0){
        lockFD=open([profile stringByAppendingPathComponent:@"session.lock"].fileSystemRepresentation,
            O_RDWR|O_CREAT|O_NOFOLLOW|O_CLOEXEC,0600);
        if(lockFD<0)return NO;
        if(flock(lockFD,LOCK_EX|LOCK_NB)){close(lockFD);lockFD=-1;return NO;}
    }
    linking=DeskLink((char *)[profile stringByAppendingPathComponent:@"device.db"].fileSystemRepresentation)!=0;
    return linking;
}
static BOOL browseSaved(void) {
    if(fixture||db||linking||profileFD<0)return NO;
    NSString *number=savedNumber(profile);
    if(!number)return NO;
    NSString *folder=[profile stringByAppendingPathComponent:number];
    db=savedSnapshot(folder,number);
    if(!db)return NO;
    archiveFolder=folder;offline=YES;
    return YES;
}
static BOOL openArchive(NSString *account) {
    if(db)return NO;
    NSString *path=@":memory:",*folder=nil;
    BOOL existing=NO;
    if(!fixture){
        if(!profile||!linking)return NO;
        NSString *number=[account componentsSeparatedByString:@"@"].firstObject;
        if(!validNumber(number)||![account isEqual:[number stringByAppendingString:@"@s.whatsapp.net"]])return NO;
        folder=[profile stringByAppendingPathComponent:number];
        if(![NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES
            attributes:@{NSFilePosixPermissions:@0700} error:NULL]||!privateItem(folder,YES))return NO;
        path=[folder stringByAppendingPathComponent:@"archive.db"];
        existing=!missingItem(path);
        if(existing&&!privateItem(path,NO))return NO;
    }
    int flags=SQLITE_OPEN_READWRITE|SQLITE_OPEN_URI|SQLITE_OPEN_NOFOLLOW;
    if(!existing)flags|=SQLITE_OPEN_CREATE;
    int rc=sqlite3_open_v2(path.UTF8String,&db,flags,NULL);
    // Check the old binding before running schema upgrades or setting me_pn.
    if(rc!=SQLITE_OK||(existing&&!archiveOwner(db,folder.lastPathComponent))){
        sqlite3_close(db);db=NULL;return NO;
    }
    archiveFolder=folder;
    sqlite3_busy_timeout(db,500);
    return YES;
}

static uint64_t prepare(void) {
    NSData *data=nil;
    uint32_t code=WALaunch(NSProcessInfo.processInfo.arguments,&data);
    if(code!=255)return code;
    plan=[NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    if(![plan isKindOfClass:NSDictionary.class]||![plan[@"fixture"] isKindOfClass:NSNumber.class])return 64;
    fixture=[plan[@"fixture"] boolValue];
    if(plan[@"demo_shot"]!=NSNull.null && [plan[@"demo_shot"] isKindOfClass:NSString.class] && !fixture)return 64;
    return openProfile()?255:70;
}
@interface DeskMenuTarget : NSObject
@property NSInteger picked;
@end
@implementation DeskMenuTarget
- (void)pick:(NSMenuItem *)item { self.picked=item.tag; }
@end
static uint64_t menu(NSString *key,uint64_t flags) {
    NSMenu *m=[NSMenu new];m.autoenablesItems=NO;
    NSArray *titles=key.length ? @[(flags&1)?@"Unpin":@"Pin",(flags&2)?@"Unarchive":@"Archive",@"Mark as read",@"Close chat",(flags&4)?@"Unmute":@"Mute"]:
        @[@"Settings",@"Keyboard shortcuts",@"About Whatsapp"];
    if(key.length&&(flags&8))titles=[titles arrayByAddingObject:@"Get earlier messages from phone"];
    DeskMenuTarget *target=[DeskMenuTarget new];
    for(NSString *title in titles){
        NSMenuItem *item=[m addItemWithTitle:title action:@selector(pick:) keyEquivalent:@""];
        item.target=target;item.tag=m.numberOfItems;
    }
    NSPoint p=window.mouseLocationOutsideOfEventStream;
    [m popUpMenuPositioningItem:nil atLocation:[window.contentView convertPoint:p fromView:nil] inView:window.contentView];
    return target.picked;
}
static uint64_t messageMenu(uint64_t flags) {
    NSMenu *m=[NSMenu new]; m.autoenablesItems=NO;
    DeskMenuTarget *target=[DeskMenuTarget new];
    void (^add)(NSMenu *, NSString *,NSInteger,NSString *)=^(NSMenu *parent,NSString *title,NSInteger tag,NSString *symbol){
        NSMenuItem *item=[parent addItemWithTitle:title action:@selector(pick:) keyEquivalent:@""];
        item.target=target;item.tag=tag;
        if(symbol) item.image=[NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil];
    };
    if(flags&1){
        add(m,@"Reply",2,@"arrowshape.turn.up.left");
        NSMenuItem *reactions=[m addItemWithTitle:@"React" action:nil keyEquivalent:@""];
        reactions.image=[NSImage imageWithSystemSymbolName:@"face.smiling" accessibilityDescription:nil];
        NSMenu *choices=[NSMenu new];choices.autoenablesItems=NO;
        for(NSString *emoji in @[@"👍",@"❤️",@"😂",@"😮",@"😢",@"🙏"])add(choices,emoji,10+choices.numberOfItems,nil);
        if(flags&8)add(choices,@"Remove reaction",5,@"minus.circle");
        reactions.submenu=choices;
    }
    add(m,@"Copy",1,@"doc.on.doc");
    if(flags&16)add(m,@"Save as…",7,@"square.and.arrow.down");
    if((flags&3)==3)add(m,@"Edit",3,@"pencil");
    if((flags&5)==5){
        NSMenuItem *remove=[m addItemWithTitle:@"Delete" action:nil keyEquivalent:@""];
        remove.image=[NSImage imageWithSystemSymbolName:@"trash" accessibilityDescription:nil];
        NSMenu *confirm=[NSMenu new];confirm.autoenablesItems=NO;
        add(confirm,@"Delete for everyone",4,@"trash");
        remove.submenu=confirm;
    }
    NSView *view=window.contentView;
    [m popUpMenuPositioningItem:nil atLocation:[view convertPoint:window.mouseLocationOutsideOfEventStream fromView:nil] inView:view];
    return target.picked;
}
// The host handles only paths the user picked in a native panel. No
// attachment suggested by another user can trigger a download or a launch.
static uint64_t chooseFile(NSString *operation,NSString *chat,NSString *descriptor) {
    if(fixture||!window||!db)return 0;
    filename=nil;filetype=nil;requestID=nil;sourceURL=nil;
    NSURL *url=nil;
    BOOL download=[operation isEqual:@"download"];
    if(download){
        NSSavePanel *save=NSSavePanel.savePanel;
        save.nameFieldStringValue=@"Attachment";
        save.message=@"Save to a new file (up to 64 MB).";
        if([save runModal]!=NSModalResponseOK)return 0;
        url=save.URL;
    }else{
        NSOpenPanel *panel=NSOpenPanel.openPanel;
        panel.allowsMultipleSelection=NO;panel.canChooseDirectories=NO;
        panel.resolvesAliases=NO;
        panel.prompt=[operation isEqual:@"import"]?@"Import history":@"Send";
        panel.message=[operation isEqual:@"import"]?@"Choose archive.db from an earlier Whatsapp installation. Only matching accounts can be imported.":[NSString stringWithFormat:@"Send this file to %@ (up to 64 MB).",descriptor];
        if([panel runModal]!=NSModalResponseOK)return 0;
        url=panel.URL;
    }
    if(!url.isFileURL||!url.path.isAbsolutePath)return 2;
    if([operation isEqual:@"import"]){
        if(![url.pathExtension.lowercaseString isEqual:@"db"]||[url.path.stringByStandardizingPath hasPrefix:[profile stringByAppendingString:@"/"]])return 2;
        sourceURL=[url.absoluteString stringByAppendingString:@"?mode=ro"];
        return 1;
    }
    if(!chat.length)return 2;
    filename=url.lastPathComponent;
    filetype=[UTType typeWithFilenameExtension:url.pathExtension].preferredMIMEType?:@"application/octet-stream";
    char *ticket=DeskMedia(download?"download":"send",(char *)chat.UTF8String,
        (char *)(download?descriptor:filetype).UTF8String,(char *)url.path.fileSystemRepresentation);
    if(!ticket)return 2;
    requestID=[NSString stringWithUTF8String:ticket];free(ticket);return 1;
}
uint64_t desk_cmd(const void *op,size_t len,const void *k,size_t nk,const void *v,size_t nv,uint64_t index) {
    @autoreleasepool{
        NSString *name=string(op,len),*key=string(k,nk);
        if([name isEqual:@"prepare"])return prepare();
        if([name isEqual:@"attach"]){
            if(![plan[@"demo_shot"] isKindOfClass:NSString.class]){
                for(NSWindow *w in NSApp.windows)if([w.title isEqual:@"Whatsapp"]){window=w;break;}
                if(!window)return 0;
                [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidResignKeyNotification object:window
                    queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note){HidePreview();}];
                window.styleMask|=NSWindowStyleMaskFullSizeContentView;
                window.titlebarAppearsTransparent=YES;window.titleVisibility=NSWindowTitleHidden;window.movableByWindowBackground=NO;
                if(!fixture){[window setFrameUsingName:@"org.erlin.whatsapp.blood"];[window setFrameAutosaveName:@"org.erlin.whatsapp.blood"];}
            }
            return 1;
        }
        if(offline&&![name isEqual:@"stop"]&&![name isEqual:@"disconnect"]&&
           ![name isEqual:@"viewport"]&&![name isEqual:@"clock"]&&![name isEqual:@"epoch"]&&
           ![name isEqual:@"front"]&&![name isEqual:@"tip"])return 0;
        if([name isEqual:@"hasSaved"])return !fixture&&!linking&&savedNumber(profile)!=nil;
        if([name isEqual:@"browseSaved"])return browseSaved();
        if([name isEqual:@"activateAccount"])return !fixture&&linking&&activateAccount(profile,db,archiveFolder.lastPathComponent);
        if([name isEqual:@"archive"])return openArchive(key);
        if([name isEqual:@"clearAccount"]&&!fixture){
            [NSFileManager.defaultManager removeItemAtPath:[profile stringByAppendingPathComponent:@"current"] error:NULL];
            return 1;
        }
        if([name isEqual:@"import"]||[name isEqual:@"upload"]||[name isEqual:@"download"])
            return chooseFile(name,key,string(v,nv));

        if([name isEqual:@"hasDevice"])return !fixture&&profile&&[NSFileManager.defaultManager fileExistsAtPath:[profile stringByAppendingPathComponent:@"device.db"]];
        if([name isEqual:@"link"])return beginLink();
        if([name isEqual:@"alerts"]){WAConfigureAlerts(index&1,(index&2)!=0,fixture,(index&4)!=0);return 1;}
        if([name isEqual:@"alert"]){
            WAQueueAlert(key,string(v,nv),[event[@"history"] boolValue],index!=0,[event[@"own"] boolValue]);
            return 1;
        }
        if([name isEqual:@"acceptEvents"]){
            WACommitAlerts();
            if(cursor)[pending removeObjectsInRange:NSMakeRange(0,cursor)];
            event=nil;cursor=0;return 1;
        }
        if([name isEqual:@"retryEvents"]){WADiscardAlerts();event=nil;cursor=0;return 1;}
        if([name isEqual:@"synthetic"]&&fixture){
            NSDictionary *msg=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:k length:nk] options:0 error:NULL];
            if(![msg isKindOfClass:NSDictionary.class])return 0;
            if(!pending)pending=[NSMutableArray array];
            [pending addObject:msg];return 1;
        }
        if([name isEqual:@"event"]){
            event=nil;
            if(cursor<pending.count){event=pending[cursor++];return 1;}
            if(fixture)return 0;
            char *raw=DeskEvent();if(!raw)return 0;
            NSData *bytes=[NSData dataWithBytesNoCopy:raw length:strlen(raw) freeWhenDone:YES];
            event=[NSJSONSerialization JSONObjectWithData:bytes options:0 error:NULL];
            if(![event isKindOfClass:NSDictionary.class])return 0;
            if(!pending)pending=[NSMutableArray array];
            [pending addObject:event];cursor++;return 1;
        }
        if([name isEqual:@"stop"]||[name isEqual:@"disconnect"]){
            HidePreview();
            if(!offline){WAClearAlerts();if(linking)DeskStop();}
            offline=NO;linking=NO;archiveFolder=nil;
            sqlite3_close(db);db=NULL;event=nil;rows=nil;pending=nil;cursor=0;
            requestID=nil;filename=nil;filetype=nil;sourceURL=nil;
            // Hold the profile lock across pairing retries. Only process exit releases it.
            if([name isEqual:@"stop"]){
                if(lockFD>=0){close(lockFD);lockFD=-1;}
                if(profileFD>=0){close(profileFD);profileFD=-1;}
            }
            return 1;
        }
        if([name isEqual:@"clock"])return NSProcessInfo.processInfo.systemUptime*1000;
        if([name isEqual:@"epoch"])return time(NULL);
        if([name isEqual:@"tip"]){
            if(!key.length||!window||fixture){HidePreview();return 0;}
            ShowTextPreview(window,index,nv==4&&memcmp(v,"dark",4)==0,key);
            return 1;
        }
        if([name isEqual:@"front"])return !fixture&&window.isKeyWindow&&NSApp.isActive&&window.isVisible&&!window.isMiniaturized;
        if([name isEqual:@"viewport"])return window?NSWidth(window.contentView.bounds):[plan[@"width"] unsignedIntegerValue];
        if([name isEqual:@"dark"])return [NSApp.effectiveAppearance.name containsString:@"Dark"];
        if([name isEqual:@"messageMenu"])return window?messageMenu(index):0;
        if([name isEqual:@"emoji"]&&window&&!fixture){dispatch_async(dispatch_get_main_queue(),^{[NSApp orderFrontCharacterPalette:nil];});return 1;}
        if([name isEqual:@"pair"]&&!fixture&&key.length&&key.length<48&&!memchr(k,0,nk))return DeskPairPhone((char *)key.UTF8String);
        if([name isEqual:@"menu"])return window?menu(key,index):0;
        if([name isEqual:@"web"]&&!fixture&&window&&key.length>0&&key.length<=4096){
            if([key rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].length)return 0;
            NSURLComponents *u=[NSURLComponents componentsWithString:key];
            if(!u.host.length||u.user||u.password||!u.URL||
               ![@[@"https",@"http"] containsObject:u.scheme.lowercaseString])return 0;
            return [NSWorkspace.sharedWorkspace openURL:u.URL];
        }
        if([name isEqual:@"copy"]&&!fixture){
            [NSPasteboard.generalPasteboard clearContents];
            return [NSPasteboard.generalPasteboard setString:key forType:NSPasteboardTypeString];
        }
        if([name isEqual:@"open"]&&!fixture){
            if([key isEqual:@"archive"]&&profile)return [NSWorkspace.sharedWorkspace openURL:[NSURL fileURLWithPath:profile]];
            if([key isEqual:@"library"]||[key isEqual:@"source"])
                return [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:[key isEqual:@"library"]?
                    @"https://github.com/tulir/whatsmeow":@"https://github.com/fightingentropy/Whatsapp"]];
        }
        return 0;
    }
}

uint64_t desk_request_chat(const void *o,size_t n,const void *c,size_t nc,const void *b,size_t nb,const void *i,size_t ni) {
    @autoreleasepool{
        requestID=nil;
        if(offline||!db||!nc||memchr(c,0,nc)||(nb&&memchr(b,0,nb))||(ni&&memchr(i,0,ni)))return 0;
        if(fixture){requestID=NSUUID.UUID.UUIDString;return 1;}
        char *token=DeskRequest((char *)string(o,n).UTF8String,(char *)string(c,nc).UTF8String,(char *)string(b,nb).UTF8String,(char *)string(i,ni).UTF8String);
        if(!token)return 0;
        requestID=[NSString stringWithUTF8String:token];free(token);return 1;
    }
}

// SQL text is supplied only by Blood code. User data is always bound.
// Empty parameters select a script (schema initialization and transactions).
uint64_t desk_sql(const void *s,size_t n,const void *args,size_t count) {
    @autoreleasepool{
        rows=nil;
        if(!db||n>INT_MAX||!n)return UINT64_MAX;
        if(!count&&offline)return UINT64_MAX;
        if(!count)return sqlite3_exec(db,string(s,n).UTF8String,NULL,NULL,NULL)==SQLITE_OK?0:UINT64_MAX;
        NSArray *params=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:args length:count] options:0 error:NULL];
        if(![params isKindOfClass:NSArray.class])return UINT64_MAX;
        sqlite3_stmt *stmt=NULL;
        if(sqlite3_prepare_v2(db,s,(int)n,&stmt,NULL)!=SQLITE_OK||!stmt)return UINT64_MAX;
        int rc=SQLITE_OK;
        if((offline&&!sqlite3_stmt_readonly(stmt))||sqlite3_bind_parameter_count(stmt)!=(int)params.count)rc=SQLITE_MISUSE;
        for(int j=0;rc==SQLITE_OK&&j<params.count;j++){
            NSString *value=params[j];
            if(![value isKindOfClass:NSString.class]){rc=SQLITE_MISMATCH;break;}
            rc=sqlite3_bind_text(stmt,j+1,value.UTF8String,(int)[value lengthOfBytesUsingEncoding:NSUTF8StringEncoding],SQLITE_TRANSIENT);
        }
        NSMutableArray *result=[NSMutableArray array];
        if(rc==SQLITE_OK)while((rc=sqlite3_step(stmt))==SQLITE_ROW){
            if(result.count>=1024){rc=SQLITE_TOOBIG;break;}
            NSMutableDictionary *row=[NSMutableDictionary dictionary];
            for(int j=0;j<sqlite3_column_count(stmt);j++){
                NSString *key=[NSString stringWithUTF8String:sqlite3_column_name(stmt,j)];
                int kind=sqlite3_column_type(stmt,j);
                if(kind==SQLITE_INTEGER)row[key]=@(sqlite3_column_int64(stmt,j));
                if(kind==SQLITE_TEXT)row[key]=string(sqlite3_column_text(stmt,j),sqlite3_column_bytes(stmt,j));
            }
            [result addObject:row];
        }
        sqlite3_finalize(stmt);
        if(rc!=SQLITE_DONE)return UINT64_MAX;
        rows=result;return rows.count;
    }
}
static id value(NSString *key,uint64_t i){
    if(i!=UINT64_MAX)return i<rows.count?rows[i][key]:nil;
    if([key isEqual:@"savedAccount"]&&offline)return [archiveFolder.lastPathComponent stringByAppendingString:@"@s.whatsapp.net"];
    if([key isEqual:@"requestID"])return requestID;
    if([key isEqual:@"filename"])return filename;
    if([key isEqual:@"filetype"])return filetype;
    if([key isEqual:@"sourceURL"])return sourceURL;
    if([key isEqual:@"version"])return @WA_AGENT_VERSION;
    if([key hasPrefix:@"launch."])return plan[[key substringFromIndex:7]];
    return event[key];
}
uint64_t desk_val(const void *k,size_t n,uint64_t i){
    @autoreleasepool{id v=value(string(k,n),i);return [v isKindOfClass:NSNumber.class]?[v unsignedLongLongValue]:0;}
}
uint64_t desk_text(const void *k,size_t n,uint64_t i,void *out,size_t cap){
    @autoreleasepool{
        id v=value(string(k,n),i);
        if(![v isKindOfClass:NSString.class])return 0;
        NSUInteger len=[v lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
        if(len&&len<=cap)memcpy(out,[v UTF8String],len);
        return len;
    }
}
uint64_t desk_qr(uint8_t *pixels,size_t cap){
    @autoreleasepool{
        if(cap<320*320*4)return 0;
        NSString *data=fixture?[@"offline-test-" stringByPaddingToLength:240 withString:@"sample" startingAtIndex:0]:event[@"code"];
        if(![data isKindOfClass:NSString.class]||!data.length||data.length>2048)return 0;
        return DeskQR((char *)data.UTF8String,pixels,cap);
    }
}
