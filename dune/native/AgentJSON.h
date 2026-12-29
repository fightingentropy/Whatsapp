// NSJSONSerialization accepts trailing commas and collapses repeated keys.
// Typed archive fields historically rejected both. Inspect only the wire shape
// of otherwise parseable records before using the decoded object. Unknown
// extension fields can repeat and never reach a public reply.
typedef enum {
    IgnoreJSON, ContentJSON, QuoteJSON, ReactionsJSON, MentionsJSON,
    ReactionJSON, MentionJSON, MediaJSON, PreviewJSON, WaveformJSON, CursorJSON
} ArchiveShape;

static NSArray<NSString *> *archiveFields(ArchiveShape shape,NSString *kind) {
    switch (shape) {
        case ContentJSON: {
            static NSDictionary *fields;
            static dispatch_once_t once;
            dispatch_once(&once,^{
                fields=@{
                    @"text":@[@"kind",@"text",@"preview"],
                    @"image":@[@"kind",@"caption",@"media"],
                    @"video":@[@"kind",@"caption",@"media",@"seconds",@"gif"],
                    @"audio":@[@"kind",@"media",@"seconds",@"voice_note",@"waveform"],
                    @"document":@[@"kind",@"media",@"file_name",@"caption",@"pages"],
                    @"sticker":@[@"kind",@"media",@"animated"],
                    @"location":@[@"kind",@"latitude",@"longitude",@"name",@"address"],
                    @"contact":@[@"kind",@"display_name",@"vcard"],
                    @"poll":@[@"kind",@"question",@"options"],
                    @"view_once":@[@"kind",@"what",@"opened"],
                    @"unsupported":@[@"kind",@"what"]
                };
            });
            return fields[kind ?: @""] ?: @[@"kind"];
        }
        case QuoteJSON: return @[@"id",@"sender",@"sender_name",@"summary",@"mentions"];
        case ReactionJSON: return @[@"sender",@"from_me",@"emoji",@"sent_at"];
        case MentionJSON: return @[@"user",@"id"];
        case MediaJSON: return @[@"mime",@"size",@"width",@"height",@"path"];
        case PreviewJSON: return @[@"url",@"title",@"description"];
        case CursorJSON: return @[@"version",@"scope",@"timestamp",@"chat",@"id"];
        default: return nil;
    }
}

typedef struct {
    ArchiveShape shape, child;
    unsigned seen;
    BOOL integerValue;
} ArchiveFrame;

static BOOL checkField(ArchiveFrame *frame,NSString *kind,const uint8_t *key,size_t len,BOOL escaped) {
    frame->child=IgnoreJSON;
    frame->integerValue=NO;
    if (frame->shape==IgnoreJSON || len>96) return YES;
    NSString *name;
    if (escaped) {
        NSData *quoted=[NSData dataWithBytesNoCopy:(void *)key length:len freeWhenDone:NO];
        name=string([NSJSONSerialization JSONObjectWithData:quoted options:NSJSONReadingFragmentsAllowed error:NULL]);
    } else name=decode(key+1,len-2);
    if (!name) return NO;
    NSArray *fields=archiveFields(frame->shape,kind);
    if (!fields) return YES;
    NSUInteger i=[fields indexOfObject:name];
    if (i==NSNotFound) return YES;
    unsigned bit=1U<<i;
    if (frame->seen & bit) return NO;
    frame->seen|=bit;
    if ([name isEqual:@"media"]) frame->child=MediaJSON;
    else if ([name isEqual:@"preview"]) frame->child=PreviewJSON;
    else if ([name isEqual:@"mentions"]) frame->child=MentionsJSON;
    else if ([name isEqual:@"waveform"]) frame->child=WaveformJSON;
    else frame->integerValue=[name isEqual:@"size"] || [name isEqual:@"width"] ||
        [name isEqual:@"height"] || [name isEqual:@"seconds"] || [name isEqual:@"pages"] ||
        [name isEqual:@"sent_at"] || [name isEqual:@"timestamp"] || [name isEqual:@"version"];
    return YES;
}

static BOOL archiveSpace(uint8_t c) { return c==' ' || c=='\r' || c=='\n' || c=='\t'; }
static id archiveRecord(NSData *data,ArchiveShape root) {
    id parsed=parse(data);
    if (!parsed) return nil;
    NSString *kind=string(object(parsed)[@"kind"]);
    ArchiveFrame stack[128];
    size_t depth=0,n=data.length;
    const uint8_t *s=data.bytes;
    uint8_t prev=0;
    for (size_t i=0;i<n;++i) {
        uint8_t c=s[i];
        if (archiveSpace(c)) continue;
        if (c<32 || c>=128) return nil;
        if (c=='{' || c=='[') {
            if (depth>=127) return nil;
            ArchiveShape shape=depth ? stack[depth-1].child : root;
            ArchiveShape child=shape==ReactionsJSON ? ReactionJSON : shape==MentionsJSON ? MentionJSON : IgnoreJSON;
            stack[depth++]=(ArchiveFrame){.shape=shape,.child=child};
        } else if (c=='}' || c==']') {
            if (!depth || prev==',') return nil;
            --depth;
        } else if (c=='"') {
            size_t start=i;
            BOOL escaped=NO;
            while (++i<n && s[i]!='"') {
                if (s[i]<32) return nil;
                if (s[i]=='\\') {
                    escaped=YES;
                    if (++i>=n || s[i]<32) return nil;
                }
            }
            if (i>=n || !depth) return nil;
            size_t next=i+1;
            while (next<n && archiveSpace(s[next])) ++next;
            if (next<n && s[next]==':' && !checkField(&stack[depth-1],kind,s+start,i+1-start,escaped)) return nil;
        } else if (depth && c=='-' && i+1<n && s[i+1]=='0' &&
                   (stack[depth-1].integerValue || stack[depth-1].shape==WaveformJSON)) {
            // Negative zero is a floating point token in the legacy decoder.
            return nil;
        }
        prev=c;
    }
    return depth ? nil : parsed;
}
