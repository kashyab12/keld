// Test helper for the real Simulator (not part of Sable): inserted into an app
// with SIMCTL_CHILD_DYLD_INSERT_LIBRARIES, it logs (NSLog, "sim-probe:") what
// SpringBoard gave the app about its screen, so Sable's agent can be matched
// to it per device type: the display info provider (UISDisplayContext), its
// exclusion area, the status bar frame and the status bar visual provider
// UIKit picks for the screen.
// Build like scripts/sim-rotate.m; read with
//   xcrun simctl spawn DEVICE log show --last 1m --predicate 'eventMessage CONTAINS "sim-probe"'
#import <UIKit/UIKit.h>
#import <objc/message.h>
#import <objc/runtime.h>
#include <dlfcn.h>

static id call(id o, const char *sel) {
    SEL s = sel_registerName(sel);
    return [o respondsToSelector:s] ? ((id (*)(id, SEL))objc_msgSend)(o, s) : nil;
}

__attribute__((constructor)) static void sim_probe_init(void) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        UIScreen *screen = UIScreen.mainScreen;
        id provider = call(screen, "_displayInfoProvider");
        id ex = call(screen, "_exclusionArea");
        NSLog(@"sim-probe: provider %@", provider);
        id ldr = call(objc_getClass("_UIApplicationConfigurationLoader"), "sharedLoader");
        id dc = call(call(ldr, "applicationInitializationContext"), "deviceContext");
        NSString *dcs = [[dc description] stringByReplacingOccurrencesOfString:@"\n" withString:@" "];
        NSLog(@"sim-probe: device context %@ idiom %ld", dcs, (long)UIDevice.currentDevice.userInterfaceIdiom);
        id edge = call(provider, "displayEdgeInfo");
        for (NSString *k in @[@"safeAreaInsetsPortrait", @"safeAreaInsetsLandscapeLeft", @"safeAreaInsetsLandscapeRight", @"peripheryInsets", @"homeAffordanceOverlayAllowance"])
            NSLog(@"sim-probe: edge %@ %@", k, call(edge, k.UTF8String));
        Ivar iv = class_getInstanceVariable(objc_getClass("UISDisplayContext"), "_exclusionArea");
        NSLog(@"sim-probe: exclusion %@ class %@ ivar type %s", ex, [ex class], iv ? ivar_getTypeEncoding(iv) : "-");
        if ([ex respondsToSelector:sel_registerName("rect")])
            NSLog(@"sim-probe: exclusion rect %@", NSStringFromCGRect(((CGRect (*)(id, SEL))objc_msgSend)(ex, sel_registerName("rect"))));
        dlopen("/System/Library/PrivateFrameworks/SpringBoardUIServices.framework/SpringBoardUIServices", RTLD_LAZY);
        id m = call(objc_getClass("SBUISystemApertureLayoutMetrics"), "sharedInstanceForEmbeddedDisplay");
        for (NSString *name in @[@"sensorRegionSize", @"minimumScreenEdgeInsets", @"interSensorRegionInWindowSpace", @"sensorVariant"]) {
            const char *sel = name.UTF8String;
            Method mm = class_getInstanceMethod(object_getClass(m), sel_registerName(sel));
            NSLog(@"sim-probe: aperture %s type %s", sel, mm ? method_getTypeEncoding(mm) : "-");
        }
        if (m) {
            CGSize sz = ((CGSize (*)(id, SEL))objc_msgSend)(m, sel_registerName("sensorRegionSize"));
            NSDirectionalEdgeInsets in = ((NSDirectionalEdgeInsets (*)(id, SEL))objc_msgSend)(m, sel_registerName("minimumScreenEdgeInsets"));
            NSLog(@"sim-probe: aperture sensor %@ edge {%g %g %g %g}", NSStringFromCGSize(sz), in.top, in.leading, in.bottom, in.trailing);
        }
        for (UIScene *s in UIApplication.sharedApplication.connectedScenes) {
            if (![s isKindOfClass:UIWindowScene.class]) continue;
            UIWindowScene *ws = (UIWindowScene *)s;
            NSLog(@"sim-probe: status bar frame %@ safe %@", NSStringFromCGRect(ws.statusBarManager.statusBarFrame),
                  NSStringFromUIEdgeInsets(ws.keyWindow.safeAreaInsets));
            id sb = ((id (*)(id, SEL, long))objc_msgSend)([objc_getClass("_UIStatusBar") alloc], sel_registerName("initWithStyle:"), 0);
            ((void (*)(id, SEL, id))objc_msgSend)(sb, sel_registerName("setTargetScreen:"), screen);
            NSLog(@"sim-probe: status bar provider %@", call(sb, "visualProvider"));
            if (getenv("SIM_PROBE_STATUS_BAR")) {
                // the same status bar in the app, 120 pt down, fed like Sable's agent feeds it
                UIView *v = sb;
                v.frame = CGRectMake(0, 120, ws.screen.bounds.size.width, ws.statusBarManager.statusBarFrame.size.height);
                id d = [objc_getClass("_UIStatusBarData") new];
                id (^entry)(const char *, NSDictionary *) = ^id(const char *cls, NSDictionary *vals) {
                    id e = [objc_getClass(cls) new];
                    [e setValue:@YES forKey:@"enabled"];
                    for (NSString *k in vals) [e setValue:vals[k] forKey:k];
                    return e;
                };
                [d setValue:entry("_UIStatusBarDataStringEntry", @{@"stringValue" : @"9:41"}) forKey:@"timeEntry"];
                [d setValue:entry("_UIStatusBarDataStringEntry", @{@"stringValue" : @"9:41"}) forKey:@"shortTimeEntry"];
                [d setValue:entry("_UIStatusBarDataBatteryEntry", @{@"capacity" : @100, @"state" : @0}) forKey:@"mainBatteryEntry"];
                [d setValue:entry("_UIStatusBarDataWifiEntry", @{@"status" : @5, @"displayValue" : @3, @"rawValue" : @3}) forKey:@"wifiEntry"];
                ((void (*)(id, SEL, id))objc_msgSend)(v, sel_registerName("updateWithData:"), d);
                [ws.keyWindow addSubview:v];
            }
            id fbs = call(ws, "_FBSScene");
            id st = call(fbs, "settings");
            SEL av = sel_registerName("statusBarAvoidanceFrame");
            if ([st respondsToSelector:av])
                NSLog(@"sim-probe: status bar avoidance %@ height %g", NSStringFromCGRect(((CGRect (*)(id, SEL))objc_msgSend)(st, av)),
                      ((double (*)(id, SEL, long))objc_msgSend)(st, sel_registerName("defaultStatusBarHeightForOrientation:"), 1));
            id bar = call(call(ws, "statusBarManager"), "statusBar"); // nil unless UIKit made one
            NSLog(@"sim-probe: scene status bar %@", bar);
        }
    });
}
