#pragma once

#import <Foundation/Foundation.h>
#include <errno.h>
#include <fcntl.h>
#include <sqlite3.h>
#include <sys/stat.h>
#include <unistd.h>

// A migration marker is a local browsing opt-in, never a login credential.
static BOOL privateItem(NSString *path,BOOL directory) {
    struct stat st;
    return path && !lstat(path.fileSystemRepresentation,&st) && st.st_uid==getuid() &&
        !(st.st_mode&0077) && (directory?S_ISDIR(st.st_mode):(S_ISREG(st.st_mode)&&st.st_nlink==1));
}
static BOOL missingItem(NSString *path) {
    struct stat st;
    return lstat(path.fileSystemRepresentation,&st)!=0 && errno==ENOENT;
}
static BOOL validNumber(NSString *number) {
    return number.length && number.length<=24 &&
        [number rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"0123456789"].invertedSet].location==NSNotFound;
}
static NSString *savedNumber(NSString *profile) {
    if(!privateItem(profile,YES)||!missingItem([profile stringByAppendingPathComponent:@"current"]))return nil;
    NSString *path=[profile stringByAppendingPathComponent:@"migrated"];
    if(!privateItem(path,NO))return nil;
    int fd=open(path.fileSystemRepresentation,O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK);
    if(fd<0)return nil;
    char bytes[24];
    struct stat st;
    BOOL ok=!fstat(fd,&st)&&S_ISREG(st.st_mode)&&st.st_size>0&&st.st_size<=(off_t)sizeof bytes&&
        read(fd,bytes,sizeof bytes)==st.st_size;
    close(fd);
    if(!ok)return nil;
    NSString *number=[[NSString alloc] initWithBytes:bytes length:st.st_size encoding:NSUTF8StringEncoding];
    return validNumber(number)?number:nil;
}
static BOOL archiveOwner(sqlite3 *db,NSString *number) {
    if(!db||!validNumber(number))return NO;
    sqlite3_stmt *stmt=NULL;
    // Byte equality rejects embedded NULs and alternate text collations.
    NSString *expected=[number stringByAppendingString:@"@s.whatsapp.net"];
    BOOL matches=sqlite3_prepare_v2(db,"SELECT value FROM main.meta WHERE key='me_pn'",-1,&stmt,NULL)==SQLITE_OK&&
        sqlite3_step(stmt)==SQLITE_ROW&&sqlite3_column_type(stmt,0)==SQLITE_TEXT&&
        sqlite3_column_bytes(stmt,0)==(int)expected.length&&
        !memcmp(sqlite3_column_text(stmt,0),expected.UTF8String,expected.length)&&sqlite3_step(stmt)==SQLITE_DONE;
    sqlite3_finalize(stmt);
    return matches;
}

// The migration produces a closed, checkpointed archive. Refuse pending
// journals instead of serving a stale snapshot or creating SQLite sidecars.
static sqlite3 *savedSnapshot(NSString *folder,NSString *number) {
    if(!privateItem(folder,YES)||![folder.lastPathComponent isEqual:number])return NULL;
    NSString *path=[folder stringByAppendingPathComponent:@"archive.db"];
    if(!privateItem(path,NO))return NULL;
    for(NSString *suffix in @[@"-wal",@"-shm",@"-journal"])
        if(!missingItem([path stringByAppendingString:suffix]))return NULL;
    NSString *url=[[NSURL fileURLWithPath:path].absoluteString stringByAppendingString:@"?mode=ro&immutable=1"];
    sqlite3 *source=NULL,*copy=NULL;
    BOOL ok=sqlite3_open_v2(url.UTF8String,&source,SQLITE_OPEN_READONLY|SQLITE_OPEN_URI|SQLITE_OPEN_NOFOLLOW,NULL)==SQLITE_OK&&
        sqlite3_db_readonly(source,"main")==1&&archiveOwner(source,number)&&sqlite3_open(":memory:",&copy)==SQLITE_OK;
    if(ok){
        sqlite3_backup *backup=sqlite3_backup_init(copy,"main",source,"main");
        ok=backup&&sqlite3_backup_step(backup,-1)==SQLITE_DONE;
        if(backup&&sqlite3_backup_finish(backup)!=SQLITE_OK)ok=NO;
    }
    sqlite3_close(source);
    if(ok&&archiveOwner(copy,number)&&sqlite3_exec(copy,
        "PRAGMA temp_store=MEMORY;"
        "CREATE TEMP TABLE waiting_timers(dest TEXT,token TEXT,payload TEXT NOT NULL,PRIMARY KEY(dest,token));"
        "CREATE TABLE IF NOT EXISTS saved_media(chat TEXT,id TEXT,filename TEXT,PRIMARY KEY(chat,id));"
        "PRAGMA query_only=ON;",NULL,NULL,NULL)==SQLITE_OK)return copy;
    sqlite3_close(copy);
    return NULL;
}
static BOOL activateAccount(NSString *profile,sqlite3 *db,NSString *number) {
    if(!privateItem(profile,YES)||!archiveOwner(db,number))return NO;
    // Stage beside current. A failed publication must leave the offline
    // marker usable, and a failed marker removal must not publish a login.
    NSString *marker=[profile stringByAppendingPathComponent:@"migrated"];
    NSString *current=[profile stringByAppendingPathComponent:@"current"];
    NSString *staged=[profile stringByAppendingPathComponent:NSUUID.UUID.UUIDString];
    int fd=open(staged.fileSystemRepresentation,O_WRONLY|O_CREAT|O_EXCL|O_CLOEXEC|O_NOFOLLOW,0600);
    if(fd<0)return NO;
    BOOL ok=write(fd,number.UTF8String,number.length)==(ssize_t)number.length;
    if(close(fd)!=0)ok=NO;
    if(ok)ok=rename(staged.fileSystemRepresentation,current.fileSystemRepresentation)==0;
    if(!ok){unlink(staged.fileSystemRepresentation);return NO;}
    if(unlink(marker.fileSystemRepresentation)!=0&&errno!=ENOENT){
        unlink(current.fileSystemRepresentation);
        return NO;
    }
    return YES;
}
