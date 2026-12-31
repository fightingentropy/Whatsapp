// No application instance, system notification center, delivery or consent
// dialogs. The synthetic center records only in-memory requests.
#import "../desktop/Alerts.h"
#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>
#include <assert.h>

@interface TestCenter : NSObject
@property(nonatomic) NSUInteger requests, delivered, cleared, withdrawn;
@property(nonatomic, strong) UNNotificationRequest *last;
@property(nonatomic, copy) void (^completion)(NSError *);
@end
@implementation TestCenter
- (void)requestAuthorizationWithOptions:(UNAuthorizationOptions)options completionHandler:(void (^)(BOOL,NSError *))done {
    assert(options & UNAuthorizationOptionAlert);
    self.requests++;
    done(YES,nil);
}
- (void)addNotificationRequest:(UNNotificationRequest *)request withCompletionHandler:(void (^)(NSError *))completion {
    self.delivered++;
    self.last=request;
    self.completion=completion;
}
- (void)removeAllPendingNotificationRequests { self.cleared++; }
- (void)removeAllDeliveredNotifications { self.cleared++; }
- (void)removePendingNotificationRequestsWithIdentifiers:(NSArray *)ids {
    assert(ids.count==1 && [ids.firstObject isEqual:self.last.identifier]);
    self.withdrawn++;
}
- (void)removeDeliveredNotificationsWithIdentifiers:(NSArray *)ids {
    assert(ids.count==1 && [ids.firstObject isEqual:self.last.identifier]);
    self.withdrawn++;
}
@end

static TestCenter *mock;
static BOOL active;
static NSUInteger centerCalls;
UNUserNotificationCenter *WAAlertTestCenter(void) {
    centerCalls++;
    return (UNUserNotificationCenter *)mock;
}
BOOL WAAlertTestActive(void) { return active; }

static void submit(void) {
    WAQueueAlert(@"Example",@"Body",NO,NO,NO);
    WACommitAlerts();
}
int main(void) {
    @autoreleasepool {
        mock=[TestCenter new];
        submit();
        WAConfigureAlerts(YES,YES,YES,YES);
        submit();
        WAClearAlerts();
        assert(!centerCalls);
        WAConfigureAlerts(YES,NO,NO,NO);
        assert(!mock.requests);
        WAConfigureAlerts(YES,NO,NO,YES);
        assert(mock.requests==1);
        active=YES;
        submit();
        active=NO;
        WAQueueAlert(@"A",@"Old",YES,NO,NO);
        WAQueueAlert(@"B",@"Muted",NO,YES,NO);
        WAQueueAlert(@"C",@"Own",NO,NO,YES);
        WACommitAlerts();
        WAQueueAlert(@"A",@"Never",NO,NO,NO);
        WADiscardAlerts();
        WACommitAlerts();
        WAQueueAlert(@"A",@"Switched",NO,NO,NO);
        active=YES;
        WACommitAlerts();
        active=NO;
        assert(mock.delivered==0);
        submit();
        assert(mock.delivered==1);
        assert([mock.last.content.title isEqual:@"Whatsapp"] && [mock.last.content.body isEqual:@"New message"]);
        assert(mock.last.content.userInfo.count==0 && mock.last.trigger==nil);
        WAConfigureAlerts(YES,YES,NO,NO);
        assert(mock.requests==1 && mock.cleared==2);
        WAQueueAlert(@"Example",@"Line\nTwo",NO,NO,NO);
        WACommitAlerts();
        assert([mock.last.content.title isEqual:@"Example"] && [mock.last.content.body isEqual:@"Line Two"]);
        WAQueueAlert(@"Example",@"One",NO,NO,NO);
        WAQueueAlert(@"Other",@"Two",NO,NO,NO);
        WACommitAlerts();
        assert([mock.last.content.title isEqual:@"Whatsapp"] && [mock.last.content.body isEqual:@"2 new messages"]);
        WAClearAlerts();
        submit();
        assert(mock.delivered==3 && mock.cleared==4);
        mock.completion(nil);
        NSDate *until=[NSDate dateWithTimeIntervalSinceNow:1];
        while(mock.withdrawn!=2 && until.timeIntervalSinceNow>0) {
            [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
        }
        assert(mock.withdrawn==2);
        puts("Offline notification checks passed including opt-in, privacy, rollback, focus and late logout delivery.");
    }
    return 0;
}
