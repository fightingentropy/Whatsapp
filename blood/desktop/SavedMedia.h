// Migrated media is a copy in the active account's private directory. The
// database supplies a content-addressed leaf name, never a destination URL.
#import <PDFKit/PDFKit.h>
#import <fcntl.h>
#import <unistd.h>
#import <zlib.h>

extern NSString *WACurrentArchiveFolder(void);

static BOOL savedLeaf(NSString *name) {
    NSData *utf8=[name dataUsingEncoding:NSUTF8StringEncoding];
    if(utf8.length<66 || utf8.length>77)return NO;
    const unsigned char *p=utf8.bytes;
    for(size_t i=0;i<utf8.length;i++){
        if(i==64){if(p[i]!='.')return NO;continue;}
        if((p[i]<'0'||p[i]>'9')&&(p[i]<'a'||p[i]>(i<64?'f':'z')))return NO;
    }
    return YES;
}

static NSData *readSavedFile(NSString *name) {
    NSString *folder=WACurrentArchiveFolder();
    if(!folder.isAbsolutePath || !savedLeaf(name))return nil;
    int base=open(folder.fileSystemRepresentation,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    if(base<0)return nil;
    int dir=openat(base,"SavedMedia",O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    close(base);
    if(dir<0)return nil;
    struct stat st;
    int file=-1;
    if(!fstat(dir,&st)&&st.st_uid==getuid()&&!(st.st_mode&0022)){
        file=openat(dir,name.UTF8String,O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK);
    }
    close(dir);
    if(file<0)return nil;
    NSMutableData *copy=nil;
    if(!fstat(file,&st)&&S_ISREG(st.st_mode)&&st.st_uid==getuid()&&st.st_nlink==1&&
       st.st_size>0&&st.st_size<=64*1024*1024){
        copy=[NSMutableData dataWithLength:(NSUInteger)st.st_size];
        size_t n=0;
        while(n<copy.length){
            ssize_t got=read(file,(uint8_t *)copy.mutableBytes+n,copy.length-n);
            if(got<0&&errno==EINTR)continue;
            if(got<=0){copy=nil;break;}
            n+=(size_t)got;
        }
    }
    close(file);
    return copy;
}

// Extract only word/document.xml. No filenames, links, macros, embedded
// objects or remote relationships are opened. ZIP64 and oversized XML are
// left for the user to save, with no external application launch.
static uint32_t savedLE(const uint8_t *p,int count) {
    uint32_t value=0;
    while(count)value=(value<<8)|p[--count];
    return value;
}
static NSData *documentXML(NSData *archive) {
    const uint8_t *p=archive.bytes;
    size_t n=archive.length;
    if(n<22)return nil;
    size_t end=n-22;
    while(end && n-end<=65557 && memcmp(p+end,"PK\005\006",4))end--;
    if(!end || memcmp(p+end,"PK\005\006",4) || savedLE(p+end+20,2)!=n-end-22)return nil;
    size_t pos=savedLE(p+end+16,4);
    for(uint32_t i=0;i<savedLE(p+end+10,2);i++){
        if(pos+46>end||memcmp(p+pos,"PK\001\002",4))break;
        const uint8_t *entry=p+pos;
        size_t len=savedLE(entry+28,2);
        pos+=46+len+savedLE(entry+30,2)+savedLE(entry+32,2);
        if(pos>end)return nil;
        if(len!=17||memcmp(entry+46,"word/document.xml",17))continue;
        size_t raw=savedLE(entry+24,4),packed=savedLE(entry+20,4),offset=savedLE(entry+42,4);
        if(!raw||raw>8*1024*1024||!packed||offset+30>end||memcmp(p+offset,"PK\003\004",4))return nil;
        offset+=30+savedLE(p+offset+26,2)+savedLE(p+offset+28,2);
        if(offset+packed>end)return nil;
        unsigned method=savedLE(entry+10,2);
        NSMutableData *xml=[NSMutableData dataWithLength:raw];
        if(method==0&&raw==packed)memcpy(xml.mutableBytes,p+offset,raw);
        else if(method==8){
            z_stream z={0};
            z.next_in=(Bytef *)(p+offset);z.avail_in=(uInt)packed;
            z.next_out=xml.mutableBytes;z.avail_out=(uInt)raw;
            if(inflateInit2(&z,-MAX_WBITS)!=Z_OK)return nil;
            int result=inflate(&z,Z_FINISH);
            inflateEnd(&z);
            if(result!=Z_STREAM_END||z.total_out!=raw)return nil;
        }else return nil;
        if(crc32(0,xml.bytes,(uInt)raw)!=savedLE(entry+16,4))return nil;
        return xml;
    }
    return nil;
}

@interface WADocumentText : NSObject <NSXMLParserDelegate>
@property(nonatomic) NSMutableString *text;
@property(nonatomic) BOOL inText;
@end
@implementation WADocumentText
- (void)parser:(NSXMLParser *)parser didStartElement:(NSString *)element namespaceURI:(NSString *)uri
        qualifiedName:(NSString *)qualified attributes:(NSDictionary *)attributes {
    self.inText=[element isEqual:@"w:t"];
}
- (void)parser:(NSXMLParser *)parser foundCharacters:(NSString *)chars {
    if(self.inText)[self.text appendString:chars];
    if(self.text.length>500000)[parser abortParsing];
}
- (void)parser:(NSXMLParser *)parser didEndElement:(NSString *)element namespaceURI:(NSString *)uri
        qualifiedName:(NSString *)qualified {
    self.inText=NO;
    if([element isEqual:@"w:p"])[self.text appendString:@"\n"];
}
@end

static NSString *savedDocumentText(NSData *archive) {
    NSData *xml=documentXML(archive);
    if(!xml)return nil;
    NSString *source=[[NSString alloc] initWithData:xml encoding:NSUTF8StringEncoding];
    if(!source || [source containsString:@"<!DOCTYPE"] || [source containsString:@"<!ENTITY"] ||
       memchr(xml.bytes,0,xml.length))return nil;
    NSXMLParser *parser=[[NSXMLParser alloc] initWithData:xml];
    WADocumentText *delegate=[WADocumentText new];
    delegate.text=[NSMutableString string];
    parser.delegate=delegate;
    parser.shouldResolveExternalEntities=NO;
    parser.externalEntityResolvingPolicy=NSXMLParserResolveExternalEntitiesNever;
    return [parser parse] ? delegate.text : nil;
}

// Display static pages or plain text only. No interactive PDF links, Office
// automation, shell dispatch, web view, or file type handlers.
static BOOL showSavedDocument(NSData *data,NSString *ext) {
    if([ext isEqual:@"pdf"]){
        PDFDocument *pdf=[[PDFDocument alloc] initWithData:data];
        if(!pdf.pageCount||pdf.isLocked)return NO;
        NSUInteger index=0;
        while(index<pdf.pageCount){
            @autoreleasepool{
                NSImage *image=[[pdf pageAtIndex:index] thumbnailOfSize:NSMakeSize(740,640) forBox:kPDFDisplayBoxCropBox];
                if(!image)return NO;
                NSAlert *panel=[NSAlert new];
                panel.messageText=[NSString stringWithFormat:@"PDF • %lu of %lu",(unsigned long)index+1,(unsigned long)pdf.pageCount];
                NSImageView *view=[NSImageView imageViewWithImage:image];
                view.frame=NSMakeRect(0,0,MIN(740,image.size.width),MIN(600,image.size.height));
                view.imageScaling=NSImageScaleProportionallyDown;
                panel.accessoryView=view;
                [panel addButtonWithTitle:@"Done"];
                [panel addButtonWithTitle:@"Next"].enabled=index+1<pdf.pageCount;
                [panel addButtonWithTitle:@"Previous"].enabled=index>0;
                NSModalResponse action=[panel runModal];
                if(action==NSAlertSecondButtonReturn&&index+1<pdf.pageCount)index++;
                else if(action==NSAlertThirdButtonReturn&&index>0)index--;
                else break;
            }
        }
        return YES;
    }
    NSString *text=[ext isEqual:@"docx"]?savedDocumentText(data):nil;
    if(!text.length)return NO;
    NSAlert *panel=[NSAlert new];
    panel.messageText=@"Word document • Text preview";
    NSScrollView *scroll=[[NSScrollView alloc] initWithFrame:NSMakeRect(0,0,560,400)];
    scroll.hasVerticalScroller=YES;
    NSTextView *view=[[NSTextView alloc] initWithFrame:scroll.contentView.bounds];
    view.editable=NO;view.richText=NO;view.automaticLinkDetectionEnabled=NO;
    view.font=[NSFont systemFontOfSize:14];
    view.string=text;
    scroll.documentView=view;
    panel.accessoryView=scroll;
    [panel addButtonWithTitle:@"Done"];
    [panel runModal];
    return YES;
}

static uint64_t saveLocalCopy(NSData *data,NSString *ext) {
    NSSavePanel *panel=NSSavePanel.savePanel;
    NSArray *known=@[@"jpg",@"jpeg",@"webp",@"png",@"ogg",@"mp4",@"pdf",@"docx"];
    panel.nameFieldStringValue=[@"Attachment" stringByAppendingPathExtension:[known containsObject:ext]?ext:@"bin"];
    if([panel runModal]!=NSModalResponseOK)return 2;
    NSURL *url=panel.URL;
    return url.isFileURL&&[data writeToURL:url options:NSDataWritingWithoutOverwriting error:NULL];
}
