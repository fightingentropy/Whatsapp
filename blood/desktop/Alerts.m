// Alerts are opt-in per account. Keep identifiers, userInfo and diagnostics
// free of contacts, message identifiers and message bodies.
#import "Alerts.h"
#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>

#if defined(WA_ALERT_TESTING)
extern UNUserNotificationCenter *WAAlertTestCenter(void);
extern BOOL WAAlertTestActive(void);
static UNUserNotificationCenter *center(void) { return WAAlertTestCenter(); }
static BOOL foreground(void) { return WAAlertTestActive(); }
#else
static UNUserNotificationCenter *center(void) {
    // This target is bundled. Command-line tools and fixture runners should
    // never try to obtain a center outside the app's own bundle identity.
    if (![NSBundle.mainBundle.bundleIdentifier isEqualToString:@"org.erlin.whatsapp.blood"]) return nil;
    return UNUserNotificationCenter.currentNotificationCenter;
}
static BOOL foreground(void) { return NSApp.isActive; }
#endif

static BOOL alertsEnabled, includePreview;
static NSUInteger generation, count;
static NSString *pendingName, *pendingBody;

void WADiscardAlerts(void) {
    count = 0;
    pendingName = nil;
    pendingBody = nil;
}

static void withdraw(UNUserNotificationCenter *service) {
    generation++;
    WADiscardAlerts();
    [service removeAllPendingNotificationRequests];
    [service removeAllDeliveredNotifications];
}

void WAClearAlerts(void) {
    if (alertsEnabled) withdraw(center());
    else WADiscardAlerts();
    alertsEnabled = includePreview = NO;
}

void WAConfigureAlerts(BOOL enabled, BOOL previews, BOOL demo, BOOL requestPermission) {
    if (demo) {
        alertsEnabled = includePreview = NO;
        WADiscardAlerts();
        return;
    }
    if (alertsEnabled && (!enabled || includePreview != previews)) withdraw(center());
    alertsEnabled = enabled;
    includePreview = enabled && previews;
    if (enabled && requestPermission) {
        [center() requestAuthorizationWithOptions:UNAuthorizationOptionAlert|UNAuthorizationOptionSound
                                completionHandler:^(BOOL granted, NSError *error) {
            // A refusal is final for this request. OS settings remain authoritative.
            (void)granted;
            (void)error;
        }];
    }
}

// Avoid carrying potentially large attachments or long chat histories into
// the notification center, even when previews have been enabled.
static NSString *excerpt(NSString *value, NSUInteger limit) {
    if (![value isKindOfClass:NSString.class]) return @"";
    NSRange range = NSMakeRange(0, MIN(limit, value.length));
    if (range.length && range.length < value.length && CFStringIsSurrogateHighCharacter([value characterAtIndex:range.length-1])) {
        range.length--;
    }
    NSString *prefix = [value substringWithRange:range];
    NSArray *parts = [prefix componentsSeparatedByCharactersInSet:NSCharacterSet.controlCharacterSet];
    NSString *clean = [[parts componentsJoinedByString:@" "] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    return range.length < value.length ? [clean stringByAppendingString:@"…"] : clean;
}

void WAQueueAlert(NSString *name, NSString *body, BOOL history, BOOL muted, BOOL own) {
    if (!alertsEnabled || history || muted || own || foreground()) return;
    if (++count == 1 && includePreview) {
        pendingName = excerpt(name, 80);
        pendingBody = excerpt(body, 200);
    } else {
        pendingName = pendingBody = nil;
    }
}

void WACommitAlerts(void) {
    if (!count || !alertsEnabled || foreground()) {
        WADiscardAlerts();
        return;
    }
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = pendingName.length ? pendingName : @"Whatsapp";
    if (count > 1) content.body = [NSString stringWithFormat:@"%lu new messages", (unsigned long)count];
    else content.body = pendingBody.length ? pendingBody : @"New message";
    content.sound = UNNotificationSound.defaultSound;
    WADiscardAlerts();

    NSString *identifier = NSUUID.UUID.UUIDString;
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:identifier content:content trigger:nil];
    NSUInteger version = generation;
    __weak UNUserNotificationCenter *service = center();
    [service addNotificationRequest:request withCompletionHandler:^(NSError *error) {
        if (error) return;
        dispatch_async(dispatch_get_main_queue(), ^{
            // The OS can acknowledge delivery after logout. Remove only that
            // stale request, so a newly linked account keeps its own alerts.
            if (version != generation) {
                [service removePendingNotificationRequestsWithIdentifiers:@[identifier]];
                [service removeDeliveredNotificationsWithIdentifiers:@[identifier]];
            }
        });
    }];
}
