// Private synthetic files only. Exercise the exact native snapshot and ownership checks.
#import "../desktop/SavedHistory.h"
#import <sys/file.h>
#include <assert.h>

int main(int argc, char **argv) {
    @autoreleasepool {
        assert(argc==2);
        umask(077);
        NSString *root=[NSString stringWithUTF8String:argv[1]];
        assert([root.lastPathComponent hasPrefix:@"wa-history."]);
        NSFileManager *fm=NSFileManager.defaultManager;
        NSString *profile=[root stringByAppendingPathComponent:@"private ? # profile"];
        NSString *folder=[profile stringByAppendingPathComponent:@"12345"];
        assert([fm createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions:@0700} error:NULL]);
        int fd=open(profile.fileSystemRepresentation,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
        assert(fd>=0&&flock(fd,LOCK_EX|LOCK_NB)==0);
        NSString *path=[folder stringByAppendingPathComponent:@"archive.db"];
        NSString *marker=[profile stringByAppendingPathComponent:@"migrated"];
        NSString *current=[profile stringByAppendingPathComponent:@"current"];
        assert(!savedNumber(profile));
        for(NSString *invalid in @[@"", @"12345\n", @"../12345", @"１２３", @"1234567890123456789012345"]){
            assert([invalid writeToFile:marker atomically:NO encoding:NSUTF8StringEncoding error:NULL]);
            assert(!savedNumber(profile));
        }
        assert([@"12345" writeToFile:marker atomically:NO encoding:NSUTF8StringEncoding error:NULL]);
        assert(chmod(marker.fileSystemRepresentation,0644)==0&&!savedNumber(profile));
        assert(chmod(marker.fileSystemRepresentation,0600)==0);
        assert([savedNumber(profile) isEqual:@"12345"]);
        assert(!savedSnapshot(folder,@"12345"));
        sqlite3 *db=NULL;
        assert(sqlite3_open(path.fileSystemRepresentation,&db)==SQLITE_OK);
        assert(sqlite3_exec(db,"CREATE TABLE meta(key TEXT,value TEXT);"
            "INSERT INTO meta VALUES('me_pn','999@s.whatsapp.net');",NULL,NULL,NULL)==SQLITE_OK);
        assert(!activateAccount(profile,db,@"12345"));
        assert(missingItem(current)&&[savedNumber(profile) isEqual:@"12345"]);
        sqlite3_close(db);
        assert(!savedSnapshot(folder,@"12345"));
        assert(sqlite3_open(path.fileSystemRepresentation,&db)==SQLITE_OK);
        assert(sqlite3_exec(db,"UPDATE meta SET value='12345@s.whatsapp.net';"
            "CREATE TABLE chats(id TEXT,unread INTEGER);INSERT INTO chats VALUES('demo',3);",NULL,NULL,NULL)==SQLITE_OK);
        sqlite3_close(db);
        NSString *wal=[path stringByAppendingString:@"-wal"];
        assert([@"pending" writeToFile:wal atomically:NO encoding:NSUTF8StringEncoding error:NULL]);
        assert(!savedSnapshot(folder,@"12345"));
        assert(unlink(wal.fileSystemRepresentation)==0);
        NSData *before=[NSData dataWithContentsOfFile:path];
        assert(!savedSnapshot(folder,@"999"));
        sqlite3 *snapshot=savedSnapshot(folder,savedNumber(profile));
        assert(snapshot&&archiveOwner(snapshot,@"12345"));
        assert(sqlite3_exec(snapshot,"SELECT c.unread FROM chats c LEFT JOIN temp.waiting_timers t ON c.id=t.dest",NULL,NULL,NULL)==SQLITE_OK);
        assert(sqlite3_exec(snapshot,"UPDATE chats SET unread=0",NULL,NULL,NULL)==SQLITE_READONLY);
        sqlite3_close(snapshot);
        assert([before isEqual:[NSData dataWithContentsOfFile:path]]);
        assert([fm contentsOfDirectoryAtPath:folder error:NULL].count==1&&missingItem(current));
        assert([savedNumber(profile) isEqual:@"12345"]);
        assert(sqlite3_open(path.fileSystemRepresentation,&db)==SQLITE_OK);
        assert(activateAccount(profile,db,@"12345"));
        sqlite3_close(db);
        assert(missingItem(marker)&&!savedNumber(profile));
        assert([[NSString stringWithContentsOfFile:current encoding:NSUTF8StringEncoding error:NULL] isEqual:@"12345"]);
        close(fd);
        puts("Private marker, immutable snapshot, account ownership and login transition passed.");
    }
    return 0;
}
