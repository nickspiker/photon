// macOS notifications posted as Photon itself (owner, 2026-12-26: a click on a Photon alert opened Script Editor).
//
// `osascript -e 'display notification …'` posts on Script Editor's behalf: the alert carries its icon, a click opens it, and Photon never hears of the click.
// UNUserNotificationCenter posts on the app bundle's behalf and hands a click back to its delegate, which is this shim; Rust calls the two C entry points below and receives the click thru `photon_notify_clicked`.
// What a click opens rides the notification's userInfo as typed values: `kind` an unsigned number (0 the window, 1 a conversation, 2 the Fleet page) and `id` 32 bytes of data, never text.

#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>

// Rust's side of a click (src/platform/desktop_notify.rs). `id` points at 32 bytes.
extern void photon_notify_clicked(uint8_t kind, const uint8_t *id);

@interface PhotonNotify : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation PhotonNotify

// Photon is frontmost but its window may be on another conversation, or unfocused on another screen: the alert shows anyway, since Rust already withheld it wherever the person is looking.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
    completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList | UNNotificationPresentationOptionSound);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))completionHandler {
    NSDictionary *info = response.notification.request.content.userInfo;
    NSNumber *kind = info[@"kind"];
    NSData *ident = info[@"id"];
    // The values come back from the system's store: anything that is not the shape we wrote opens the window alone.
    if ([kind isKindOfClass:[NSNumber class]] && [ident isKindOfClass:[NSData class]] && ident.length == 32) {
        photon_notify_clicked((uint8_t)kind.unsignedCharValue, (const uint8_t *)ident.bytes);
    } else {
        uint8_t none[32] = {0};
        photon_notify_clicked(0, none);
    }
    completionHandler();
}

@end

static PhotonNotify *g_notify = nil;
static BOOL g_ready = NO;

// The centre exists only for a process running from an app bundle; asking for it from a bare binary raises.
// The Info.plist is linked into the binary itself, so the bundle identifier is there either way and the bundle's path is what tells the two apart.
static BOOL photon_notify_setup(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        if (![[[NSBundle mainBundle] bundlePath] hasSuffix:@".app"]) {
            return;
        }
        @try {
            UNUserNotificationCenter *center = [UNUserNotificationCenter currentNotificationCenter];
            g_notify = [PhotonNotify new];
            center.delegate = g_notify;
            // Asked once by the system; a refusal leaves posts silently dropped, which is the person's answer.
            [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound)
                                  completionHandler:^(BOOL granted, NSError *error) {
                (void)granted;
                (void)error;
            }];
            g_ready = YES;
        } @catch (NSException *e) {
            g_ready = NO;
        }
    });
    return g_ready;
}

// Take the delegate seat at launch, so a click that itself launched Photon is delivered. Returns 1 when notifications go out as Photon, 0 when the caller keeps its fallback.
int photon_notify_init(void) {
    return photon_notify_setup() ? 1 : 0;
}

// Post one alert. `title` and `body` are UTF-8, NUL-terminated; `id` points at 32 bytes. Returns 1 when handed to the system, 0 when the caller should fall back.
int photon_notify_post(const char *title, const char *body, uint8_t kind, const uint8_t *id) {
    if (!photon_notify_setup()) {
        return 0;
    }
    NSString *t = [NSString stringWithUTF8String:title];
    NSString *b = [NSString stringWithUTF8String:body];
    if (t == nil || b == nil) {
        return 0;
    }
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = t;
    content.body = b;
    content.sound = [UNNotificationSound defaultSound];
    content.userInfo = @{ @"kind": @(kind), @"id": [NSData dataWithBytes:id length:32] };
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:[[NSUUID UUID] UUIDString] content:content trigger:nil];
    [[UNUserNotificationCenter currentNotificationCenter] addNotificationRequest:request withCompletionHandler:nil];
    return 1;
}
