// One ordinary read-only SQLite snapshot per query. The SQL and column
// layout mirror the standalone CLI. Every user-supplied value is bound.
#import "AgentJSON.h"
#include <sys/event.h>

static NSString *const invalid=@"invalid_arguments";
static NSString *const failed=@"archive_query_failed";
static NSString *const messageSelect=
    @"SELECT m.chat,m.id,coalesce(l.pn || '@s.whatsapp.net',m.sender),"
     "CASE WHEN m.from_me THEN 'You' ELSE coalesce(nullif(n.full_name,''),nullif(m.sender_name,''),nullif(n.push_name,''),m.sender) END,"
     "m.from_me,m.timestamp,"
     "CASE WHEN length(CAST(m.content AS BLOB))<=1048576 THEN m.content END,"
     "CASE WHEN m.quoted IS NULL THEN NULL WHEN length(CAST(m.quoted AS BLOB))<=1048576 THEN m.quoted ELSE '' END,"
     "CASE WHEN length(CAST(m.reactions AS BLOB))<=1048576 THEN m.reactions END,"
     "CASE WHEN length(CAST(m.mentions AS BLOB))<=1048576 THEN m.mentions END,"
     "m.edited,m.forwarded,coalesce(c.name,m.chat) "
     "FROM messages m LEFT JOIN chats c ON c.id=m.chat "
     "LEFT JOIN lids l ON substr(m.sender,-4)='@lid' AND l.lid=substr(m.sender,1,length(m.sender)-4) "
     "LEFT JOIN contacts n ON n.id=coalesce(l.pn || '@s.whatsapp.net',m.sender)";

static int deadline(void *context) {
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) > *(uint64_t *)context;
}
static sqlite3_stmt *prepare(sqlite3 *db, NSString *sql,NSArray *args) {
    sqlite3_stmt *stmt=NULL;
    if (sqlite3_prepare_v2(db,sql.UTF8String,-1,&stmt,NULL)!=SQLITE_OK) return NULL;
    if (sqlite3_bind_parameter_count(stmt)!=(int)args.count) goto fail;
    for (NSUInteger i=0;i<args.count;++i) {
        id v=args[i];
        int rc;
        if (string(v)) {
            const char *s=[v UTF8String];
            NSUInteger length=bytes(v);
            if (!s || length>INT_MAX) goto fail;
            rc=sqlite3_bind_text(stmt,(int)i+1,s,(int)length,SQLITE_TRANSIENT);
        } else if (integer(v,YES,INT64_MAX)) rc=sqlite3_bind_int64(stmt,(int)i+1,[v longLongValue]);
        else goto fail;
        if (rc!=SQLITE_OK) goto fail;
    }
    return stmt;
fail:
    sqlite3_finalize(stmt);
    return NULL;
}
static NSString *column(sqlite3_stmt *stmt,int index) {
    if (sqlite3_column_type(stmt,index)!=SQLITE_TEXT) return nil;
    const void *ptr=sqlite3_column_text(stmt,index);
    return decode(ptr,sqlite3_column_bytes(stmt,index));
}
static BOOL numbers(sqlite3_stmt *stmt,const int *indices,size_t count) {
    for (size_t i=0;i<count;++i) if (sqlite3_column_type(stmt,indices[i])!=SQLITE_INTEGER) return NO;
    return YES;
}

static NSString *requireChat(sqlite3 *db,NSString *__strong *chat) {
    if (!string(*chat) || !(*chat).length || bytes(*chat)>256) return invalid;
    if ([*chat hasSuffix:@"@lid"]) {
        NSString *key=[*chat substringToIndex:(*chat).length-4];
        sqlite3_stmt *map=prepare(db,@"SELECT pn FROM lids WHERE lid=?1",@[key]);
        if (!map) return failed;
        int rc=sqlite3_step(map);
        NSString *phone=rc==SQLITE_ROW ? column(map,0) : nil;
        sqlite3_finalize(map);
        if (phone) *chat=[phone stringByAppendingString:@"@s.whatsapp.net"];
        else if (rc!=SQLITE_DONE) return failed;
    }
    sqlite3_stmt *test=prepare(db,@"SELECT 1 FROM chats WHERE id=?1",@[*chat]);
    if (!test) return failed;
    int rc=sqlite3_step(test);
    sqlite3_finalize(test);
    return rc==SQLITE_ROW ? nil : rc==SQLITE_DONE ? @"chat_not_found" : failed;
}

static NSDictionary *chatRow(sqlite3_stmt *stmt) {
    NSString *key=column(stmt,0), *name=column(stmt,1), *kind=column(stmt,2);
    if (!key || !name || !kind || !numbers(stmt,(int[]){3,4,5,6,7},5)) return nil;
    return @{@"id":key,@"name":name,@"kind":kind,@"last_activity":@(sqlite3_column_int64(stmt,3)),
             @"unread_count":@(sqlite3_column_int64(stmt,4)),@"archived":(sqlite3_column_int64(stmt,5)!=0 ? @YES : @NO),
             @"pinned":(sqlite3_column_int64(stmt,6)!=0 ? @YES : @NO),@"participant_count":@(sqlite3_column_int64(stmt,7))};
}
static NSDictionary *messageRow(sqlite3_stmt *stmt) {
    NSString *chat=column(stmt,0),*key=column(stmt,1),*sender=column(stmt,2),*name=column(stmt,3),*room=column(stmt,12);
    if (!chat || !key || !sender || !name || !room || !numbers(stmt,(int[]){4,5,10,11},4)) return nil;
    NSMutableArray *missing=[NSMutableArray array];
    id parts[4]={nil};
    for (int i=0;i<4;++i) {
        if (sqlite3_column_type(stmt,i+6)==SQLITE_NULL) {
            if (i==1) { parts[i]=NSNull.null; continue; }
        } else {
            if (sqlite3_column_type(stmt,i+6)!=SQLITE_TEXT) return nil;
            const uint8_t *ptr=sqlite3_column_text(stmt,i+6);
            int size=sqlite3_column_bytes(stmt,i+6);
            if (!ptr) return nil;
            if (i>=2 && size==2 && ptr[0]=='[' && ptr[1]==']') {
                parts[i]=@[];
                continue;
            }
            // Decode strictly while SQLite still owns this row. No text
            // pointer or wrapper survives this step of the statement.
            NSData *raw=[NSData dataWithBytesNoCopy:(void *)ptr length:(NSUInteger)size freeWhenDone:NO];
            id record=archiveRecord(raw,(ArchiveShape[]){ContentJSON,QuoteJSON,ReactionsJSON,MentionsJSON}[i]);
            if (!record && !decode(ptr,(NSUInteger)size)) return nil;
            switch (i) {
                case 0: parts[i]=content(record); break;
                case 1: parts[i]=quote(record); break;
                case 2: parts[i]=reactions(record); break;
                case 3: parts[i]=mentions(record); break;
            }
        }
        if (!parts[i]) {
            [missing addObject:(@[@"content (unreadable or larger than 1 MiB)",@"quoted",@"reactions",@"mentions"])[i]];
            parts[i]=NSNull.null;
        }
    }
    int64_t t=sqlite3_column_int64(stmt,5);
    return @{@"chat_id":chat,@"id":key,@"sender_id":sender,@"sender_name":name,@"chat_name":room,
             @"from_me":(sqlite3_column_int64(stmt,4)!=0 ? @YES : @NO),@"timestamp":@(t),@"timestamp_utc":timestamp(t,0) ?: NSNull.null,
             @"content":parts[0],@"quoted":parts[1],@"reactions":parts[2],@"mentions":parts[3],
             @"edited":(sqlite3_column_int64(stmt,10)!=0 ? @YES : @NO),@"forwarded":(sqlite3_column_int64(stmt,11)!=0 ? @YES : @NO),
             @"omitted_fields":missing};
}

static NSDictionary *decodeCursor(NSString *source,NSArray *scope) {
    if (!source.length || source.length>4096) return nil;
    uint8_t buf[4096];
    NSUInteger n=desk_agent_cursor(1,(const uint8_t *)source.UTF8String,bytes(source),buf,sizeof buf);
    if (!n || n>sizeof buf) return nil;
    NSData *data=[NSData dataWithBytesNoCopy:buf length:n freeWhenDone:NO];
    NSDictionary *c=object(archiveRecord(data,CursorJSON));
    if (c.count!=5 || !integer(c[@"version"],NO,1) || ![c[@"version"] isEqual:@1] ||
        !integer(c[@"timestamp"],YES,INT64_MAX) || !string(c[@"id"]) || !string(c[@"chat"]) ||
        bytes(c[@"id"])>256 || bytes(c[@"chat"])>256 || !list(c[@"scope"])) return nil;
    // Explicit encoded comparison distinguishes booleans from numbers and
    // canonically equivalent Unicode strings from byte-identical filters.
    if (![encode(c[@"scope"]) isEqual:encode(scope)]) return nil;
    return c;
}
static NSString *encodeCursor(NSArray *scope,NSDictionary *row,BOOL chats) {
    // Match the historical struct's field order and unpadded base64url.
    NSMutableData *s=[utf8(@"{\"version\":1,\"scope\":") mutableCopy];
    [s appendData:encode(scope)];
    [s appendData:utf8(@",\"timestamp\":")];
    [s appendData:encode(row[chats ? @"last_activity" : @"timestamp"])];
    [s appendData:utf8(@",\"chat\":")];
    [s appendData:encode(chats ? @"" : row[@"chat_id"])];
    [s appendData:utf8(@",\"id\":")]; [s appendData:encode(row[@"id"])];
    [s appendBytes:"}" length:1];
    NSMutableData *result=[NSMutableData dataWithLength:4*((s.length+2)/3)];
    uint64_t n=desk_agent_cursor(0,s.bytes,s.length,result.mutableBytes,result.length);
    return n && n<=result.length ? decode(result.bytes,n) : nil;
}

static NSString *page(WARead *out,sqlite3 *db,Operation op,NSDictionary *args,NSString *like,NSString *phrase) {
    BOOL chats=op==Chats,search=op==Search;
    NSUInteger limit=[args[@"limit"] unsignedIntegerValue] ?: 30;
    if (limit>100) return invalid;
    NSString *query=string(args[@"query"]);
    NSString *chat=string(args[@"chat_id"]);
    if (chats && args[@"query"] && !query) return invalid;
    if (search && (!query.length || !like.length)) return invalid;
    if (op==Messages && !chat) return invalid;
    if (chat) {
        NSString *error=requireChat(db,&chat);
        if (error) return error;
    }
    id since=args[@"since"] ?: NSNull.null, before=args[@"before"] ?: NSNull.null;
    NSArray *scope=chats ? @[@"chats",query ?: @""] :
        @[@"messages",@(search),chat ?: NSNull.null,query ?: NSNull.null,since,before];
    NSDictionary *cursor=nil;
    if (args[@"cursor"] && !(cursor=decodeCursor(string(args[@"cursor"]),scope))) return invalid;
    NSMutableArray *params=[NSMutableArray array];
    NSMutableString *sql;
    if (chats) {
        sql=[@"SELECT c.id,coalesce(nullif(n.full_name,''),nullif(c.name,''),nullif(n.push_name,''),c.id),"
            "c.kind,c.last_activity,c.unread,c.archived,c.pinned,"
            "CASE WHEN json_valid(c.participants) THEN json_array_length(c.participants) ELSE 0 END "
            "FROM chats c LEFT JOIN contacts n ON n.id=c.id WHERE 1=1" mutableCopy];
        if (query.length) {
            [sql appendString:@" AND (c.name LIKE ? ESCAPE '\\' OR c.id LIKE ? ESCAPE '\\' OR n.full_name LIKE ? ESCAPE '\\' OR n.push_name LIKE ? ESCAPE '\\')"];
            [params addObjectsFromArray:@[like,like,like,like]];
        }
        if (cursor) {
            [sql appendString:@" AND (c.last_activity,c.id)<(?,?)"];
            [params addObjectsFromArray:@[cursor[@"timestamp"],cursor[@"id"]]];
        }
        [sql appendString:@" ORDER BY c.last_activity DESC,c.id DESC LIMIT ?"];
    } else {
        sql=[messageSelect mutableCopy];
        [sql appendString:@" WHERE 1=1"];
        if (chat) { [sql appendString:@" AND m.chat=?"]; [params addObject:chat]; }
        if (!absent(since)) { [sql appendString:@" AND m.timestamp>=?"]; [params addObject:since]; }
        if (!absent(before)) { [sql appendString:@" AND m.timestamp<?"]; [params addObject:before]; }
        if (search) {
            if (phrase.length) {
                [sql appendString:@" AND m.rowid IN (SELECT rowid FROM message_search WHERE message_search MATCH ?)"];
                [params addObject:phrase];
            }
            [sql appendString:@" AND m.search_text LIKE ? ESCAPE '\\'"];
            [params addObject:like];
        }
        if (cursor) {
            [sql appendString:@" AND (m.timestamp,m.chat,m.id)<(?,?,?)"];
            [params addObjectsFromArray:@[cursor[@"timestamp"],cursor[@"chat"],cursor[@"id"]]];
        }
        [sql appendString:@" ORDER BY m.timestamp DESC,m.chat DESC,m.id DESC LIMIT ?"];
    }
    [params addObject:@(limit+1)];
    sqlite3_stmt *stmt=prepare(db,sql,params);
    if (!stmt) return failed;
    @try {
        NSMutableArray<NSData *> *rows=[NSMutableArray array];
        NSDictionary *last=nil;
        NSUInteger total=0;
        NSString *next=nil;
        for (;;) @autoreleasepool {
            int n=sqlite3_step(stmt);
            if (n==SQLITE_DONE) break;
            if (n!=SQLITE_ROW) return failed;
            NSDictionary *row=chats ? chatRow(stmt) : messageRow(stmt);
            NSData *encoded=encode(row);
            if (!encoded) return failed;
            if (rows.count>=limit || (rows.count && total+encoded.length>256*1024)) {
                next=encodeCursor(scope,last,chats);
                if (!next) return failed;
                break;
            }
            total+=encoded.length;
            [rows addObject:encoded];
            last=row;
        }
        NSMutableData *body=[NSMutableData dataWithCapacity:total+rows.count+2];
        [body appendBytes:"[" length:1];
        for (NSUInteger i=0;i<rows.count;++i) {
            if (i) [body appendBytes:"," length:1];
            [body appendData:rows[op==Messages ? rows.count-1-i : i]];
        }
        [body appendBytes:"]" length:1];
        out.body=body; out.next=encode(next ?: NSNull.null); out.chat=encode(chat ?: NSNull.null);
        return nil;
    } @finally { sqlite3_finalize(stmt); }
}

static NSString *snapshot(WARead *out,sqlite3 *db,Operation op,NSDictionary *args,NSString *like,
                          NSString *phrase, NSDictionary *__strong *item) {
    if (op==Status) {
        sqlite3_stmt *stmt=prepare(db,@"SELECT (SELECT count(*) FROM chats),(SELECT max(timestamp) FROM messages)",@[]);
        if (!stmt) return failed;
        int rc=sqlite3_step(stmt);
        if (rc==SQLITE_ROW && sqlite3_column_type(stmt,0)==SQLITE_INTEGER &&
            (sqlite3_column_type(stmt,1)==SQLITE_INTEGER || sqlite3_column_type(stmt,1)==SQLITE_NULL)) {
            out.body=encode(@(sqlite3_column_int64(stmt,0)));
            out.next=encode(sqlite3_column_type(stmt,1)==SQLITE_NULL ? NSNull.null : @(sqlite3_column_int64(stmt,1)));
        }
        sqlite3_finalize(stmt);
        return out.body ? nil : failed;
    }
    if (op==Chats || op==Messages || op==Search) return page(out,db,op,args,like,phrase);
    NSString *chat=string(args[@"chat_id"]),*key=string(args[@"message_id"]);
    if (!key.length || bytes(key)>256) return invalid;
    NSString *error=requireChat(db,&chat);
    if (error) return error;
    sqlite3_stmt *stmt=prepare(db,[messageSelect stringByAppendingString:@" WHERE m.chat=?1 AND m.id=?2"],@[chat,key]);
    if (!stmt) return failed;
    @try {
        int rc=sqlite3_step(stmt);
        if (rc==SQLITE_DONE) return @"message_not_found";
        if (rc!=SQLITE_ROW || !(*item=messageRow(stmt))) return failed;
        if (op==Message) out.body=encode(*item);
        return nil;
    } @finally { sqlite3_finalize(stmt); }
}

// Apple SQLite can return CANTOPEN on a checkpointed WAL database when the
// reader cannot create -wal and -shm. Immutable mode skips WAL and locking,
// so only use it on a monitored, sidecar-free checkpoint. Watch the main
// file even between the two sidecar checks: a writer can open, checkpoint
// and remove both files entirely while the SELECT is in flight.
static BOOL noJournal(NSString *path) {
    struct stat st;
    for (NSString *suffix in @[@"-wal",@"-shm",@"-journal"]) {
        NSString *file=[path stringByAppendingString:suffix];
        if (lstat(file.fileSystemRepresentation,&st)==0 || errno!=ENOENT) return NO;
    }
    return YES;
}

static BOOL watchCheckpoint(NSString *path,int fd,int queue) {
    if (fd<0 || queue<0) return NO;
    struct kevent change;
    EV_SET(&change,fd,EVFILT_VNODE,EV_ADD|EV_CLEAR,
           NOTE_WRITE|NOTE_DELETE|NOTE_RENAME|NOTE_EXTEND|NOTE_REVOKE|NOTE_ATTRIB,0,NULL);
    if (kevent(queue,&change,1,NULL,0,NULL)) return NO;
    unsigned char header[20];
    return pread(fd,header,sizeof header,0)==sizeof header && !memcmp(header,"SQLite format 3",16) &&
           header[18]==2 && header[19]==2 && noJournal(path);
}

static BOOL unchangedCheckpoint(NSString *path,int fd,int queue) {
    struct stat original,current;
    struct kevent change;
    struct timespec now={0,0};
    return noJournal(path) && !fstat(fd,&original) && !lstat(path.fileSystemRepresentation,&current) &&
           original.st_dev==current.st_dev && original.st_ino==current.st_ino &&
           kevent(queue,NULL,0,&change,1,&now)==0;
}

static void executeRead(WARead *out,Operation op,NSDictionary *options,NSString *like,NSString *phrase) {
    // Blood validates the wire schema and bounds. Keep the SQLite port
    // fail-closed as well, including typed nulls on legacy positional calls.
    NSMutableDictionary *args=[options mutableCopy];
    for (NSString *key in options) {
        id value=options[key];
        if (absent(value) && !(op==Chats && [key isEqual:@"query"])) { [args removeObjectForKey:key]; continue; }
        if ([(@[@"since",@"before"]) containsObject:key]) {
            if (!integer(value,YES,INT64_MAX)) { out.error=invalid; return; }
        } else if ([(@[@"limit",@"max_chars",@"offset",@"page"]) containsObject:key]) {
            if (!integer(value,NO,UINT32_MAX)) { out.error=invalid; return; }
        } else if (!string(value) && !(op==Chats && [key isEqual:@"query"])) {
            out.error=invalid; return;
        }
    }
    struct stat metadata;
    if (!database.length || stat(database.fileSystemRepresentation,&metadata) || !S_ISREG(metadata.st_mode)) {
        if (op==Status) out.body=utf8(@"null");
        else out.error=@"archive_unavailable";
        return;
    }
    NSDictionary *item=nil;
    uint64_t until=clock_gettime_nsec_np(CLOCK_UPTIME_RAW)+5*NSEC_PER_SEC;
    out.error=failed;
    BOOL checkpoint=NO;
    for (int attempt=0;attempt<5 && !deadline(&until);++attempt) {
        sqlite3 *db=NULL;
        int fd=-1,queue=-1;
        @try {
            NSString *path=database, *name=database;
            int flags=SQLITE_OPEN_READONLY|SQLITE_OPEN_NOMUTEX;
            if (checkpoint) {
                path=[database stringByResolvingSymlinksInPath];
                fd=open(path.fileSystemRepresentation,O_RDONLY|O_NOFOLLOW|O_CLOEXEC);
                queue=kqueue();
                if (!watchCheckpoint(path,fd,queue)) {
                    checkpoint=NO;
                    continue;
                }
                name=[[NSURL fileURLWithPath:path].absoluteString stringByAppendingString:@"?immutable=1"];
                flags|=SQLITE_OPEN_URI;
            }
            if (sqlite3_open_v2(name.fileSystemRepresentation,&db,flags,NULL)==SQLITE_OK &&
                sqlite3_db_readonly(db,"main")==1 && sqlite3_busy_timeout(db,500)==SQLITE_OK &&
                sqlite3_exec(db,"PRAGMA query_only=ON; BEGIN DEFERRED;",NULL,NULL,NULL)==SQLITE_OK) {
                sqlite3_progress_handler(db,10000,deadline,&until);
                out.error=snapshot(out,db,op,args,like,phrase,&item);
            }
            if (checkpoint) {
                if (unchangedCheckpoint(path,fd,queue)) break;
                checkpoint=NO;
            } else {
                if (!db || sqlite3_errcode(db)!=SQLITE_CANTOPEN) break;
                checkpoint=YES;
            }
            // No output or extracted attachment can escape a discarded read.
            out.error=failed;
            out.body=out.next=out.chat=nil;
            item=nil;
        } @finally {
            if (db) sqlite3_close_v2(db);
            if (queue>=0) close(queue);
            if (fd>=0) close(fd);
        }
    }
    // Never hold the SQLite snapshot during attachment extraction or delivery.
    if (!out.error && op==Attachment) out.error=attachment(out,item,args);
}
