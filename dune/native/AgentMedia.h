// Included by Agent.m. Project known model fields only. Never serialize raw
// attachment dictionaries, embedded IDs, waveform samples or archived paths.

static NSString *real(NSString *path) {
    char resolved[PATH_MAX];
    if (!path.length || [path rangeOfString:@"\0"].location!=NSNotFound ||
        !realpath(path.fileSystemRepresentation,resolved)) return nil;
    return [NSString stringWithUTF8String:resolved];
}
static BOOL permitted(NSString *path) {
    for (NSString *root in mediaRoots) {
        NSString *prefix=[real(root) stringByAppendingString:@"/"];
        if (prefix && [path hasPrefix:prefix]) return YES;
    }
    return NO;
}
static NSString *localFile(NSString *path) {
    NSString *canonical=real(path);
    struct stat info;
    if (!canonical || !permitted(canonical) ||
        lstat(canonical.fileSystemRepresentation,&info) || !S_ISREG(info.st_mode)) return nil;
    return canonical;
}
static NSString *resolve(NSString *path) {
    if (!path.length) return nil;
    NSString *checked=localFile(path);
    if (checked) return checked;
    NSString *name=path.lastPathComponent;
    if (!name.length || [name isEqual:@"."] || [name isEqual:@".."] || [name isEqual:@"/"]) return nil;
    // Older profile layouts can refer to a moved attachment. Never mutate the archive.
    for (NSString *root in mediaRoots) {
        checked=localFile([root stringByAppendingPathComponent:name]);
        if (checked) return checked;
    }
    return nil;
}

static BOOL optionalString(id value) { return absent(value) || string(value); }
static BOOL optionalUInt(id value) { return absent(value) || integer(value,NO,UINT32_MAX); }
static NSArray *mentions(id entries) {
    if (!list(entries)) return nil;
    NSMutableArray *values=[NSMutableArray array];
    for (NSDictionary *row in entries) {
        if (!object(row) || !string(row[@"user"]) || !string(row[@"id"])) return nil;
        [values addObject:@{@"user":row[@"user"],@"id":row[@"id"]}];
    }
    return values;
}
static NSArray *reactions(id entries) {
    if (!list(entries)) return nil;
    NSMutableArray *values=[NSMutableArray array];
    for (NSDictionary *row in entries) {
        if (!object(row) || !string(row[@"sender"]) || !boolean(row[@"from_me"]) ||
            !string(row[@"emoji"]) || (row[@"sent_at"] && !integer(row[@"sent_at"],YES,INT64_MAX))) return nil;
        NSMutableDictionary *r=[@{@"sender":row[@"sender"],@"emoji":row[@"emoji"],
                                  @"from_me":row[@"from_me"]} mutableCopy];
        if ([row[@"sent_at"] longLongValue]) r[@"sent_at"]=row[@"sent_at"];
        [values addObject:r];
    }
    return values;
}
static NSDictionary *quote(NSDictionary *row) {
    if (!object(row) || !string(row[@"id"]) || !string(row[@"sender"]) ||
        !optionalString(row[@"sender_name"]) || !string(row[@"summary"])) return nil;
    NSArray *refs=mentions(row[@"mentions"] ?: @[]);
    if (!refs) return nil;
    return @{@"id":row[@"id"],@"sender":row[@"sender"],@"sender_name":row[@"sender_name"] ?: NSNull.null,
             @"summary":row[@"summary"],@"mentions":refs};
}
static NSDictionary *media(NSDictionary *m) {
    if (!object(m) || !string(m[@"mime"]) || !integer(m[@"size"],NO,UINT64_MAX) ||
        !optionalUInt(m[@"width"]) || !optionalUInt(m[@"height"]) || !optionalString(m[@"path"])) return nil;
    NSString *path=resolve(string(m[@"path"]));
    return @{@"mime":m[@"mime"],@"size":m[@"size"],@"width":m[@"width"] ?: NSNull.null,
             @"height":m[@"height"] ?: NSNull.null,@"local_path":path ?: NSNull.null,
             @"availability":path ? @"downloaded" : @"not_downloaded"};
}
static NSDictionary *content(NSDictionary *row) {
    NSString *kind=string(object(row)[@"kind"]);
    if (!kind) return nil;
    NSMutableDictionary *out=[@{@"kind":kind} mutableCopy];
    if ([kind isEqual:@"text"]) {
        if (!string(row[@"text"])) return nil;
        out[@"text"]=row[@"text"];
        NSDictionary *link=row[@"preview"];
        if (absent(link)) out[@"preview"]=NSNull.null;
        else {
            if (!object(link) || !string(link[@"url"]) || !optionalString(link[@"title"]) ||
                !optionalString(link[@"description"])) return nil;
            out[@"preview"]=@{@"url":link[@"url"],@"title":link[@"title"] ?: NSNull.null,
                              @"description":link[@"description"] ?: NSNull.null};
        }
    } else if ([(@[@"image",@"document",@"video",@"audio",@"sticker"]) containsObject:kind]) {
        NSDictionary *item=media(row[@"media"]);
        if (!item) return nil;
        out[@"media"]=item;
        if ([kind isEqual:@"image"] || [kind isEqual:@"document"] || [kind isEqual:@"video"]) {
            if (!optionalString(row[@"caption"])) return nil;
            out[@"caption"]=row[@"caption"] ?: NSNull.null;
        }
        if ([kind isEqual:@"video"] || [kind isEqual:@"audio"]) {
            if (!optionalUInt(row[@"seconds"])) return nil;
            out[@"seconds"]=row[@"seconds"] ?: NSNull.null;
            NSString *flag=[kind isEqual:@"audio"] ? @"voice_note" : @"gif";
            if (!boolean(row[flag])) return nil;
            out[flag]=row[flag];
            if ([kind isEqual:@"audio"] && row[@"waveform"]) {
                if (!list(row[@"waveform"])) return nil;
                for (id n in row[@"waveform"]) if (!integer(n,NO,255)) return nil;
            }
        }
        if ([kind isEqual:@"document"]) {
            if (!string(row[@"file_name"]) || !optionalUInt(row[@"pages"])) return nil;
            out[@"file_name"]=row[@"file_name"];
            out[@"pages"]=row[@"pages"] ?: NSNull.null;
        }
        if ([kind isEqual:@"sticker"]) {
            if (!boolean(row[@"animated"])) return nil;
            out[@"animated"]=row[@"animated"];
        }
    } else if ([kind isEqual:@"location"]) {
        for (NSString *key in @[@"latitude",@"longitude"]) {
            if (![row[key] isKindOfClass:NSNumber.class] || boolean(row[key]) ||
                !isfinite([row[key] doubleValue])) return nil;
            out[key]=@([row[key] doubleValue]);
        }
        if (!optionalString(row[@"name"]) || !optionalString(row[@"address"])) return nil;
        out[@"name"]=row[@"name"] ?: NSNull.null;
        out[@"address"]=row[@"address"] ?: NSNull.null;
    } else if ([kind isEqual:@"contact"]) {
        if (!string(row[@"display_name"]) || !string(row[@"vcard"])) return nil;
        out[@"display_name"]=row[@"display_name"]; out[@"vcard"]=row[@"vcard"];
    } else if ([kind isEqual:@"poll"]) {
        if (!string(row[@"question"]) || !list(row[@"options"])) return nil;
        for (id value in row[@"options"]) if (!string(value)) return nil;
        out[@"options"]=row[@"options"]; out[@"question"]=row[@"question"];
    } else if ([kind isEqual:@"view_once"]) {
        if (!string(row[@"what"]) ||
            ![(@[@"message",@"photo",@"video",@"voice"]) containsObject:row[@"what"]] ||
            (row[@"opened"] && !boolean(row[@"opened"]))) return nil;
        out[@"what"]=row[@"what"]; out[@"opened"]=row[@"opened"] ?: @NO;
    } else if ([kind isEqual:@"unsupported"]) {
        if (!string(row[@"what"])) return nil;
        out[@"what"]=row[@"what"];
    } else if (![kind isEqual:@"revoked"]) return nil;
    return out;
}

static NSString *inlineImage(WARead *reply,NSMutableDictionary *fields,NSData *data,NSString *mime) {
    CGImageSourceRef image=CGImageSourceCreateWithData((__bridge CFDataRef)data,NULL);
    if (!image) return @"attachment_unreadable";
    NSDictionary *props=CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(image,0,
        (__bridge CFDictionaryRef)@{(__bridge NSString *)kCGImageSourceShouldCache:@NO}));
    CFRelease(image);
    uint64_t w=[props[(__bridge NSString *)kCGImagePropertyPixelWidth] unsignedLongLongValue];
    uint64_t h=[props[(__bridge NSString *)kCGImagePropertyPixelHeight] unsignedLongLongValue];
    if (!w || !h) return @"attachment_unreadable";
    if (w>32000000/h) {
        fields[@"note"]=@"Image exceeds the 32 megapixel inline limit. Use the local file with an image tool.";
        return nil;
    }
    fields[@"representation"]=@"image"; fields[@"width"]=@(w); fields[@"height"]=@(h);
    fields[@"mime"]=mime;
    reply.image=[data base64EncodedDataWithOptions:0]; reply.mime=utf8(mime);
    return nil;
}

// Slice valid UTF-8 on scalar boundaries, never UTF-16 code units or graphemes.
static NSString *chunkText(NSMutableDictionary *fields,NSData *data,NSUInteger offset,NSUInteger limit) {
    const uint8_t *text=data.length ? data.bytes : (const uint8_t *)"";
    uint64_t span[4]={0};
    uint64_t rc=desk_agent_chunk(text,data.length,offset,limit,span,4);
    if (rc==2) return @"unsupported_encoding";
    if (rc!=1 || span[0]>span[1] || span[1]>data.length) return @"invalid_arguments";
    fields[@"text"]=decode(text+span[0],span[1]-span[0]);
    fields[@"offset"]=@(offset); fields[@"total_chars"]=@(span[2]);
    fields[@"next_offset"]=span[3] ? @(span[3]) : NSNull.null;
    return nil;
}
static NSString *pdfText(NSMutableDictionary *fields,NSData *data,NSUInteger page,NSUInteger offset,NSUInteger limit) {
    PDFDocument *pdf=[[PDFDocument alloc] initWithData:data];
    if (!pdf) return @"attachment_unreadable";
    if (pdf.isLocked) return @"pdf_locked";
    if (page==0 || page>pdf.pageCount) return @"invalid_arguments";
    PDFPage *sheet=[pdf pageAtIndex:page-1];
    if (!sheet) return @"attachment_unreadable";
    NSString *text=sheet.string ?: @"";
    if (bytes(text)>8*MiB) return @"pdf_page_too_large";
    fields[@"representation"]=@"pdf_text";
    fields[@"page"]=@(page); fields[@"page_count"]=@(pdf.pageCount);
    fields[@"next_page"]=page<pdf.pageCount ? @(page+1) : NSNull.null;
    fields[@"needs_ocr"]=(![text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length ? @YES : @NO);
    return chunkText(fields,utf8(text),offset,limit);
}

static NSString *readFile(WARead *reply,int fd,NSString *path,NSDictionary *message,NSDictionary *options,
                          NSDictionary *item) {
    char final[PATH_MAX];
    struct stat st;
    if (fstat(fd,&st) || !S_ISREG(st.st_mode) || st.st_size<0 || fcntl(fd,F_GETPATH,final) ||
        ![path isEqual:[NSString stringWithUTF8String:final]] || !permitted(path)) return @"attachment_unreadable";
    uint64_t size=(uint64_t)st.st_size;
    NSString *mime=item[@"mime"];
    NSString *base=[mime componentsSeparatedByString:@";"].firstObject;
    NSMutableDictionary *fields=[@{@"chat_id":message[@"chat_id"],@"message_id":message[@"id"],
        @"file_name":message[@"content"][@"file_name"] ?: NSNull.null,@"local_path":path,@"mime":mime,
        @"size_bytes":@(size),@"representation":@"local_file"} mutableCopy];
    uint8_t header[16]={0};
    ssize_t n=pread(fd,header,sizeof header,0);
    if (n<0) return @"attachment_unreadable";
    NSString *ext=path.pathExtension.lowercaseString;
    uint64_t kind=desk_agent_kind(size,header,(size_t)n,(const uint8_t *)base.UTF8String,bytes(base),
                                  (const uint8_t *)ext.UTF8String,bytes(ext));
    if (kind>=8) return @"attachment_unreadable";
    BOOL pdf=kind==2 || kind==3;
    if (!kind || kind==3) {
        fields[@"note"]=pdf ? @"PDF exceeds the 32 MiB text-extraction limit. Use the local file with a PDF tool."
            : @"Use the local file with a suitable media/document tool. This reader does not transcribe audio/video, perform OCR, or decode other document formats.";
    } else {
        // Read only through the checked handle, even when PDFKit is used.
        NSMutableData *data=[NSMutableData dataWithLength:(NSUInteger)size];
        for (NSUInteger off=0;off<size;) {
            ssize_t got=read(fd,(uint8_t *)data.mutableBytes+off,size-off);
            if (got<0 && errno==EINTR) continue;
            if (got<=0) return @"attachment_unreadable";
            off+=(NSUInteger)got;
        }
        if (read(fd,header,1)!=0) return @"attachment_too_large";
        NSUInteger offset=[options[@"offset"] unsignedIntegerValue];
        NSUInteger limit=[options[@"max_chars"] unsignedIntegerValue] ?: 12000;
        NSString *error;
        if (pdf) error=pdfText(fields,data,[options[@"page"] unsignedIntegerValue] ?: 1,offset,limit);
        else if (kind>=4) {
            NSString *image=(@[@"image/png",@"image/jpeg",@"image/gif",@"image/webp"])[kind-4];
            error=inlineImage(reply,fields,data,image);
        }
        else {
            fields[@"representation"]=@"text";
            error=chunkText(fields,data,offset,limit);
        }
        if (error) return error;
    }
    reply.body=encode(fields);
    return nil;
}

static NSString *attachment(WARead *reply,NSDictionary *message,NSDictionary *options) {
    NSDictionary *item=object(object(message[@"content"])[@"media"]);
    if (!item) return @"no_attachment";
    NSString *path=resolve(string(item[@"local_path"]));
    if (!path) return @"attachment_unavailable";
    int fd=open(path.fileSystemRepresentation,O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC);
    if (fd<0) return @"attachment_unreadable";
    @try { return readFile(reply,fd,path,message,options,item); }
    @finally { close(fd); }
}
