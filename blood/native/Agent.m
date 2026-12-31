// Native ports for Blood's read-only agent. No calls to the GUI core, network
// worker, writable archive, settings, instance guard, migrations or logger.
#import "Agent.h"
#import "AgentVersion.h"
#import <ImageIO/ImageIO.h>
#import <PDFKit/PDFKit.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <sqlite3.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

typedef enum : uint64_t { Invalid, Unknown, Status, Chats, Messages, Search, Message, Attachment } Operation;
static const NSUInteger MiB = 1024*1024;

static NSString *string(id value) { return [value isKindOfClass:NSString.class] ? value : nil; }
static NSDictionary *object(id value) { return [value isKindOfClass:NSDictionary.class] ? value : nil; }
static NSArray *list(id value) { return [value isKindOfClass:NSArray.class] ? value : nil; }
static BOOL absent(id value) { return !value || value==NSNull.null; }
static NSString *decode(const void *ptr, size_t n) {
    if (!n) return @"";
    return ptr ? [[NSString alloc] initWithBytes:ptr length:n encoding:NSUTF8StringEncoding] : nil;
}
static NSData *utf8(NSString *s) { return [s dataUsingEncoding:NSUTF8StringEncoding]; }
static NSUInteger bytes(NSString *s) { return [s lengthOfBytesUsingEncoding:NSUTF8StringEncoding]; }
static NSData *encode(id value) {
    if (!value) return nil;
    if (value==NSNull.null) return utf8(@"null");
    return [NSJSONSerialization dataWithJSONObject:value
        options:NSJSONWritingFragmentsAllowed|NSJSONWritingWithoutEscapingSlashes|NSJSONWritingSortedKeys error:NULL];
}
static id parse(NSData *data) {
    if (!data.length) return nil;
    return [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
}
static BOOL boolean(id value) {
    return value && CFGetTypeID((__bridge CFTypeRef)value)==CFBooleanGetTypeID();
}
static BOOL integer(id value, BOOL signedValue, uint64_t max) {
    NSNumber *n=value;
    if (![n isKindOfClass:NSNumber.class] || boolean(n) || !strchr("cislqCISLQ",*n.objCType)) return NO;
    if ([n compare:@0]==NSOrderedAscending) return signedValue;
    return n.unsignedLongLongValue<=max;
}
static NSString *timestamp(int64_t seconds, long fraction) {
    if (seconds < -377705023201LL || seconds > 253402207200LL) return nil;
    time_t value=seconds;
    struct tm t;
    if (!gmtime_r(&value,&t)) return nil;
    int year=t.tm_year+1900;
    char tail[12]="";
    if (fraction) {
        snprintf(tail,sizeof tail,".%09ld",fraction);
        for (int i=9;i>0 && tail[i]=='0';--i) tail[i]=0;
    }
    char buf[48];
    int n=snprintf(buf,sizeof buf,"%0*d-%02d-%02dT%02d:%02d:%02d%sZ",year<0 ? 7 : 4,
                   year,t.tm_mon+1,t.tm_mday,t.tm_hour,t.tm_min,t.tm_sec,tail);
    return n>0 && n<(int)sizeof buf ? decode(buf,n) : nil;
}

@interface WARead : NSObject
@property(nonatomic,copy) NSString *error;
@property(nonatomic,strong) NSData *body, *image, *mime, *next, *chat, *observed;
@end
@implementation WARead
@end

// Explicit roots contain state/ and cache/. Follow only the active Blood
// account by default. Never create directories or fall back to an older profile.
static NSString *database;
static NSArray<NSString *> *mediaRoots;
static void profile(NSString *root) {
    NSString *state=nil, *cache=nil;
    if (root) {
        if (!root.isAbsolutePath) root=[NSFileManager.defaultManager.currentDirectoryPath stringByAppendingPathComponent:root];
        state=[root stringByAppendingPathComponent:@"state"];
        cache=[root stringByAppendingPathComponent:@"cache"];
    } else {
        const char *home=getenv("HOME");
        NSString *path=home && *home ? [NSString stringWithUTF8String:home] : NSHomeDirectory();
        if (path.length) {
            NSString *base=[path stringByAppendingPathComponent:@"Library/Application Support/org.erlin.whatsapp.blood"];
            NSString *active=[NSString stringWithContentsOfFile:[base stringByAppendingPathComponent:@"current"] encoding:NSUTF8StringEncoding error:NULL];
            if(active.length<1||active.length>24||[active rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"0123456789"].invertedSet].location!=NSNotFound){
                database=@"";mediaRoots=@[];return;
            }
            state=[base stringByAppendingPathComponent:active];
            cache=[state stringByAppendingPathComponent:@"cache"];
        } else {
            database=@""; mediaRoots=@[]; return;
        }
    }
    database=[state stringByAppendingPathComponent:@"archive.db"];
    mediaRoots=@[[cache stringByAppendingPathComponent:@"media"], [cache stringByAppendingPathComponent:@"stickers"],
                 [state stringByAppendingPathComponent:@"stickers"]];
}

extern uint64_t desk_launch(const uint8_t *,size_t,const uint8_t *,size_t,uint8_t *,size_t,uint64_t *,size_t);
extern uint64_t desk_agent_cursor(uint64_t,const uint8_t *,size_t,uint8_t *,size_t);
extern uint64_t desk_agent_chunk(const uint8_t *,size_t,uint64_t,uint64_t,uint64_t *,size_t);
extern uint64_t desk_agent_kind(uint64_t,const uint8_t *,size_t,const uint8_t *,size_t,const uint8_t *,size_t);

#import "AgentMedia.h"
#import "AgentStore.h"

static uint64_t mode;
static NSData *tool, *arguments, *chunk;
static WARead *reply;
static int wake[2];
static BOOL running;

// The Blood parser selects exactly one path. Rejected syntax returns before
// resolving a profile, creating a renderer, or attempting any database read.
uint32_t WALaunch(NSArray<NSString *> *args,NSData **plan) {
    if (!args.count || !plan) return 64;
    NSArray *words=[args subarrayWithRange:NSMakeRange(1,args.count-1)];
    NSData *source=encode(words);
    if (!source || source.length>(NSUIntegerMax-4096)/2) return 64;
    NSMutableData *out=[NSMutableData dataWithLength:4096+2*source.length];
    uint64_t idx[6]={0};
    uint64_t rc=desk_launch(source.bytes,source.length,(const uint8_t *)WA_AGENT_VERSION,
        sizeof(WA_AGENT_VERSION)-1,out.mutableBytes,out.length,idx,6);
    if (idx[5]>out.length || rc>255) return 70;
    if (rc==255) {
        if (!idx[5]) return 70;
        out.length=idx[5];
        *plan=out;
        return 255;
    }
    if (rc!=254) {
        if (idx[5] && fwrite(out.bytes,1,idx[5],rc?stderr:stdout)!=idx[5]) return 1;
        return (uint32_t)rc;
    }
    mode=idx[4];
    if (idx[0]>words.count || idx[2]>words.count || idx[3]>words.count || mode<2 || mode>4) return 64;
    NSString *path=idx[0] ? words[idx[0]-1] : nil;
    if (idx[1]) {
        if (idx[1]!=11 || ![path hasPrefix:@"--data-dir="]) return 64;
        path=[path substringFromIndex:11];
    }
    if (mode==2) {
        tool=utf8(idx[2] ? words[idx[2]-1] : @"status");
        arguments=utf8(idx[3] ? words[idx[3]-1] : @"{}");
    } else if (mode==4 && pipe(wake)) return 1;
    signal(SIGPIPE,SIG_IGN);
    if (mode!=3) profile(path);
    return 254;
}

static WARead *readArchive(uint64_t op,NSData *input,NSString *literal,NSString *phrase) {
    WARead *out=[WARead new];
    @try {
        NSDictionary *fields=object(parse(input));
        if (!op || op>Attachment || !fields || !literal || !phrase) out.error=@"invalid_arguments";
        else if (op==Unknown) out.error=@"unknown_tool";
        else executeRead(out,op,fields,literal,phrase);
        if (!out.error && !out.body) out.error=@"archive_query_failed";
        if (!out.error) {
            struct timespec now={0};
            clock_gettime(CLOCK_REALTIME,&now);
            out.observed=utf8(timestamp(now.tv_sec,now.tv_nsec));
        }
    } @catch (NSException *e) {
        // No archive content or platform diagnostics are written to stderr.
        out.error=@"archive_query_failed";
    }
    return out;
}

// The queue and cancellation policy belong to Blood. There is at most one
// background read, so one byte wakes the main thread even under backpressure.
// The pipe is unidirectional and never carries message or attachment data.
uint64_t desk_answer(uint64_t op,const uint8_t *name,uintptr_t n,const uint8_t *args,uintptr_t m,
                     const uint8_t *pattern,uintptr_t p,const uint8_t *trigram,uintptr_t q) {
    (void)name; (void)n;
    @autoreleasepool {
        if (running || (mode!=2 && mode!=4)) return 1;
        NSData *data=(args && m<=16384) ? [NSData dataWithBytes:args length:m] : nil;
        NSString *like=p<=1026 ? decode(pattern,p) : nil;
        NSString *phrase=q<=1026 ? decode(trigram,q) : nil;
        reply=nil;
        if (mode==2) reply=readArchive(op,data,like,phrase);
        else {
            running=YES;
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
                @autoreleasepool {
                    WARead *answer=readArchive(op,data,like,phrase);
                    @synchronized (database) { reply=answer; }
                    while (write(wake[1],"!",1)<0 && errno==EINTR) {}
                }
            });
        }
        return 0;
    }
}

uint64_t desk_receive(uint64_t wait) {
    if (!wait) return mode;
    if (mode==2) return !reply ? 1 : reply.error ? 7 : 6;
    if (mode!=4 || (wait==2 && !running)) return 1;
    // The previous completion was consumed or cancelled. Release its image
    // and archive bytes before the next idle wait, never during an active job.
    if (!running) reply=nil;
    struct pollfd fds[2]={{wake[0],POLLIN,0},{STDIN_FILENO,POLLIN,0}};
    for (;;) {
        int count=poll(fds,wait==2 ? 1 : 2,-1);
        if (count<0 && errno==EINTR) continue;
        if (count<=0) return 1;
        if (fds[0].revents) {
            char token;
            ssize_t got;
            do got=read(wake[0],&token,1); while (got<0 && errno==EINTR);
            if (got!=1) return 1;
            running=NO;
            @synchronized (database) { return reply.error ? 7 : 6; }
        }
        if (fds[1].revents) {
            uint8_t buf[16384];
            ssize_t n=read(STDIN_FILENO,buf,sizeof buf);
            if (n<0 && (errno==EINTR || errno==EAGAIN)) continue;
            if (n<=0) return 0;
            chunk=[[NSData alloc] initWithBytes:buf length:n];
            return 5;
        }
    }
}

uint64_t desk_request(uint64_t field,uint8_t *output,uintptr_t cap) {
    @autoreleasepool {
        NSData *data=nil;
        switch (field) {
            case 0: data=tool; break;
            case 1: data=arguments; break;
            case 2: data=chunk; break;
            case 3: data=reply.body; break;
            case 4: data=reply.image; break;
            case 5: data=reply.mime; break;
            case 6: data=utf8(@WA_AGENT_VERSION); break;
            case 8: data=utf8(reply.error); break;
            case 9: data=reply.observed; break;
            case 10: data=reply.next; break;
            case 11: data=reply.chat; break;
        }
        if (output && data.length && cap>=data.length) memcpy(output,data.bytes,data.length);
        return data.length;
    }
}

uint64_t desk_write(const uint8_t *line,uintptr_t n) {
    if (!line || !n) {
        fputs("Whatsapp agent transport closed with an error.\n",stderr);
        return 1;
    }
    for (;;) {
        ssize_t k=write(STDOUT_FILENO,line,n);
        if (k<0 && errno==EINTR) continue;
        if (k<=0) return 1;
        n-=k; line+=k;
        if (!n) break;
    }
    ssize_t end;
    do end=write(STDOUT_FILENO,"\n",1); while (end<0 && errno==EINTR);
    return end==1 ? 0 : 1;
}
