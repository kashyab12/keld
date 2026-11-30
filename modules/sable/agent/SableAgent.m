// Sable's in-process agent for unmodified iOS Simulator apps (original code).
//
// Inserted with DYLD_INSERT_LIBRARIES by `sable sim --agent`. Under Sable
// there is no SpringBoard/FrontBoard process and no backboardd render
// server, so the agent plays the system's part inside the app:
//
//  0. Render server: CoreAnimation contexts are always local (in-process);
//     no backboardd render server is needed or contacted.
//  1. Scene: once UIApplicationMain has entered its run loop, it loads
//     Apple's FrontBoard.framework and creates one local foreground
//     application scene (FrontBoard's own "local workspace" path, the one
//     SpringBoard uses for scenes it hosts itself) with the device's display
//     configuration. UIKit then connects the scene to the app's delegate,
//     window and view controllers as usual.
//
//  2. Frames: after CoreAnimation commits, the key window's layer tree is
//     drawn on the CPU with -[CALayer renderInContext:] into a BGRA8 sRGB
//     bitmap at the screen's pixel size and handed to Sable (frame ring).
//
// Everything private is reached through the Objective-C runtime, so the
// agent builds against the public iphonesimulator SDK.
#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#import <UIKit/UIKit.h>
#include <dlfcn.h>
#include <xpc/xpc.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <stdio.h>

static id sable_xpc_to_plist(xpc_object_t o);
static xpc_object_t sable_plist_to_xpc(NSDictionary *p);

static void sable_log(NSString *s) {
    fprintf(stderr, "[sable-agent] %s\n", s.UTF8String);
}

// Sable agent calls: svc #0x80 with x16 = 0x0AB20000 + n (darwin/agent.rs).
static long sable_call(long n, long a0, long a1, long a2, long a3) {
    register long x16 __asm__("x16") = 0x0AB20000 + n;
    register long x0 __asm__("x0") = a0;
    register long x1 __asm__("x1") = a1;
    register long x2 __asm__("x2") = a2;
    register long x3 __asm__("x3") = a3;
    __asm__ volatile("svc #0x80" : "+r"(x0) : "r"(x16), "r"(x1), "r"(x2), "r"(x3) : "memory", "cc");
    return x0;
}

static double env_double(const char *k, double d) {
    const char *v = getenv(k);
    return v ? atof(v) : d;
}

static id cls(const char *name) {
    Class c = objc_getClass(name);
    if (!c) sable_log([NSString stringWithFormat:@"missing class %s", name]);
    return c;
}

#define MSG(ret, ...) ((ret(*)(id, SEL, ##__VA_ARGS__))objc_msgSend)

static id sable_display_configuration_build(double pw, double ph, double scale);
static id sable_display_configuration(double pw, double ph, double scale) {
    static id cfg;
    if (!cfg) cfg = sable_display_configuration_build(pw, ph, scale);
    return cfg;
}

static id sable_display_configuration_build(double pw, double ph, double scale) {
    // FBSDisplayConfigurationBuilder has no plain -init; start from a virtual
    // configuration and reshape it into a UIKit main-like display.
    id base = MSG(id, id)(cls("FBSDisplayConfiguration"), sel_registerName("_virtualDisplayConfigurationWithIdentifier:"), @"sable-main-display");
    sable_log([NSString stringWithFormat:@"virtual display %@", base]);
    id builder = MSG(id, id)([cls("FBSDisplayConfigurationBuilder") alloc], sel_registerName("initWithConfiguration:"), base);
    MSG(void)(builder, sel_registerName("setUIKitMainLike"));
    id mode = MSG(id, unsigned long, unsigned long, unsigned long, double, double, long, long, long, BOOL, long)(
        [cls("FBSDisplayMode") alloc],
        sel_registerName("_initWithWidth:height:preferredScale:scaleOverride:refreshRate:gamut:hdr:rotation:virtual:validityCheck:"),
        (unsigned long)pw, (unsigned long)ph, (unsigned long)scale, 0.0, 60.0, (long)env_double("SABLE_DISPLAY_GAMUT", 1), 0, 0, NO, 0);
    sable_log([NSString stringWithFormat:@"display mode %@", mode]);
    MSG(void, id, id, id)(builder, sel_registerName("setCurrentMode:preferredMode:otherModes:"), mode, mode, [NSSet set]);
    CGRect native = CGRectMake(0, 0, pw, ph);
    CGRect bounds = CGRectMake(0, 0, pw / scale, ph / scale);
    MSG(void, CGSize, CGRect, CGRect)(builder, sel_registerName("setPixelSize:nativeBounds:bounds:"), CGSizeMake(pw, ph), native, bounds);
    NSError *err = nil;
    id cfg = MSG(id, NSError **)(builder, sel_registerName("buildConfigurationWithError:"), &err);
    if (!cfg) {
        sable_log([NSString stringWithFormat:@"display configuration error %@", err]);
        return nil;
    }
    // The builder keeps the virtual display's identity, and UIKit treats a
    // virtual display as an external, rectangular, non-rotating screen.
    // Rebuild it with the identity of the device's built-in main display
    // (type main, display 1, as the Simulator reports it).
    id ident = MSG(id, long, BOOL, unsigned, long, unsigned, int, BOOL, id, BOOL, BOOL, id)(
        [cls("FBSDisplayIdentity") alloc],
        sel_registerName("_initWithType:UIKitMainLike:displayID:connectionType:connectionSeed:pid:external:uniqueIdentifier:secure:alwaysConnected:root:"),
        0, YES, 1, 0, 0, 0, NO, nil, NO, YES, nil);
    SEL full = sel_registerName("_initWithIdentity:hardwareIdentifier:name:deviceName:seed:comparable:tags:currentMode:preferredMode:otherModes:"
                                "cloningSupported:overscanned:overscanCompensation:safeOverscanRatio:pixelSize:nativeBounds:bounds:pixelDensity:"
                                "latency:originatingConfiguration:validityCheck:");
    id main = ident ? MSG(id, id, id, id, id, unsigned, BOOL, long, id, id, id, BOOL, BOOL, long, CGSize, CGSize, CGRect, CGRect, id, double, id, long)(
                          [cls("FBSDisplayConfiguration") alloc], full, ident, nil, @"LCD", @"primary", 1, NO, 0, mode, mode, [NSSet set], NO, NO, 0,
                          CGSizeMake(0.9, 0.9), CGSizeMake(pw, ph), native, bounds, nil, 0.0, nil, 0)
                    : nil;
    sable_log([NSString stringWithFormat:@"display configuration %@", main ?: cfg]);
    return main ?: cfg;
}

// runningboardd's part: without it +[RBSProcessHandle currentProcess] is an
// inert handle with pid -1, which FrontBoard rejects. Build the handle
// runningboardd would return (this pid, its application identity, its audit
// token) and answer currentProcess with it.
static id sable_current_process;
static id sable_current_process_imp(id self, SEL _cmd) {
    return sable_current_process;
}

static void sable_runningboard(void) {
    NSString *bundleID = NSBundle.mainBundle.bundleIdentifier ?: @"unknown";
    id identity = MSG(id, id)(cls("RBSProcessIdentity"), sel_registerName("identityForEmbeddedApplicationIdentifier:"), bundleID);
    id pid = MSG(id, int)([cls("RBSProcessIdentifier") alloc], sel_registerName("initWithPid:"), getpid());
    id instance = MSG(id, id, id)(cls("RBSProcessInstance"), sel_registerName("instanceWithIdentifier:identity:"), pid, identity);
    id bs = MSG(id)(cls("BSProcessHandle"), sel_registerName("processHandle"));
    id token = MSG(id)(bs, sel_registerName("auditToken"));
    NSString *exe = NSBundle.mainBundle.executablePath;
    sable_current_process = MSG(id, id, id, id, unsigned char, id, id, BOOL)(
        [cls("RBSProcessHandle") alloc],
        sel_registerName("initWithInstance:auditToken:bundleData:manageFlags:beforeTranslocationBundlePath:executablePath:cache:"),
        instance, token, nil, 0, nil, exe, NO);
    Method m = class_getClassMethod(objc_getClass("RBSProcessHandle"), sel_registerName("currentProcess"));
    method_setImplementation(m, (IMP)sable_current_process_imp);
    sable_log([NSString stringWithFormat:@"current process handle %@", sable_current_process]);
}

// --- 0. local CoreAnimation contexts ---
static id sable_remote_as_local(id self, SEL _cmd, id options) {
    return MSG(id, id)(self, sel_registerName("localContextWithOptions:"), options);
}
static id sable_remote_as_local0(id self, SEL _cmd) {
    return MSG(id)(self, sel_registerName("localContext"));
}
static void sable_local_contexts(void) {
    Class ca = objc_getClass("CAContext");
    method_setImplementation(class_getClassMethod(ca, sel_registerName("remoteContextWithOptions:")), (IMP)sable_remote_as_local);
    method_setImplementation(class_getClassMethod(ca, sel_registerName("remoteContext")), (IMP)sable_remote_as_local0);
}


// SpringBoard hands every app a launch context (UISApplicationInitializationContext)
// describing the main display's edges: safe areas, periphery, the home
// affordance allowance, the artwork subtype. UIKit sizes bars from it (the tab
// bar sits homeAffordanceOverlayAllowance above the bottom edge). Without
// SpringBoard UIKit falls back to an empty context; answer with the device's.
typedef struct { double top, left, bottom, right; } Insets;
static Insets sable_portrait_insets(void) {
    return (Insets){env_double("SABLE_SAFE_TOP", 62), 0, env_double("SABLE_SAFE_BOTTOM", 34), 0};
}
static Insets sable_landscape_insets(void) { return (Insets){0, 62, 20, 62}; }
static double sable_home_affordance_allowance(void) { return env_double("SABLE_HOME_AFFORDANCE_ALLOWANCE", 21); }
static double sable_periphery_top(void) { return env_double("SABLE_PERIPHERY_TOP", 50.666666666666664); }

static id sable_launch_display_context(void) {
    static id ctx;
    if (ctx) return ctx;
    double pw = env_double("SABLE_SCREEN_WIDTH", 1206), ph = env_double("SABLE_SCREEN_HEIGHT", 2622);
    id display = sable_display_configuration(pw, ph, env_double("SABLE_SCREEN_SCALE", 3));
    if (!display) return nil;
    id edge = [objc_getClass("UISApplicationSupportDisplayEdgeInfo") new];
    Insets p = sable_portrait_insets(), l = sable_landscape_insets(), per = {sable_periphery_top(), 0, 0, 0};
    id (^ui)(Insets) = ^id(Insets i) {
        return MSG(id, double, double, double, double)([objc_getClass("UISApplicationSupportDisplayEdgeInsetsWrapper") alloc],
                                                       sel_registerName("initWithTop:left:bottom:right:"), i.top, i.left, i.bottom, i.right);
    };
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsPortrait:"), ui(p));
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsPortraitUpsideDown:"), ui(p));
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsLandscapeLeft:"), ui(l));
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsLandscapeRight:"), ui(l));
    MSG(void, id)(edge, sel_registerName("setPeripheryInsets:"), ui(per));
    MSG(void, id)(edge, sel_registerName("setHomeAffordanceOverlayAllowance:"), @(sable_home_affordance_allowance()));
    id m = MSG(id, id)([objc_getClass("UISMutableDisplayContext") alloc], sel_registerName("initWithDisplayConfiguration:"), display);
    MSG(void, id)(m, sel_registerName("setDisplayEdgeInfo:"), edge);
    MSG(void, unsigned long)(m, sel_registerName("setArtworkSubtype:"), (unsigned long)env_double("SABLE_ARTWORK_SUBTYPE", ph));
    MSG(void, unsigned long)(m, sel_registerName("setUserInterfaceStyle:"), 1);
    ctx = [m copy];
    sable_log([NSString stringWithFormat:@"launch display context %@ allowance %g", ctx,
               MSG(double)(ctx, sel_registerName("homeAffordanceOverlayAllowance"))]);
    return ctx;
}

static id sable_loaded_initial_context_imp(id self, SEL _cmd) { return sable_launch_display_context(); }

static id (*sable_info_provider_orig)(id, SEL);
static id sable_info_provider_imp(id self, SEL _cmd) {
    // UIKit made the main screen's provider before any display existed (an
    // empty _UIDisplayInfoProvider); on the Simulator it is the launch context.
    if (MSG(BOOL)(self, sel_registerName("_isMainScreen"))) {
        id ctx = sable_launch_display_context();
        if (ctx) return ctx;
    }
    return sable_info_provider_orig(self, _cmd);
}

static void sable_launch_context(void) {
    Method ip = class_getInstanceMethod(objc_getClass("UIScreen"), sel_registerName("_displayInfoProvider"));
    if (ip) sable_info_provider_orig = (id (*)(id, SEL))method_setImplementation(ip, (IMP)sable_info_provider_imp);
    // class_getClassMethod does not run +initialize
    Method m = class_getClassMethod(objc_getClass("UISDisplayContext"), sel_registerName("_loadedInitialContext"));
    if (m) method_setImplementation(m, (IMP)sable_loaded_initial_context_imp);
}

// --- 2. CPU frames ---
static size_t sable_w, sable_h;
static uint8_t *sable_pixels, *sable_last;
static CGContextRef sable_ctx;
static unsigned long sable_frames;

static UIWindow *sable_key_window(void) {
    for (UIScene *sc in UIApplication.sharedApplication.connectedScenes) {
        if (![sc isKindOfClass:UIWindowScene.class]) continue;
        UIWindowScene *ws = (UIWindowScene *)sc;
        if (ws.keyWindow) return ws.keyWindow;
        for (UIWindow *w in ws.windows) if (!w.hidden) return w;
    }
    return nil;
}

static void sable_dump_home_affordance(UIWindow *w);
static void sable_render(void) {
    UIWindow *win = sable_key_window();
    if (!win) return;
    double scale = env_double("SABLE_SCREEN_SCALE", 3);
    if (!sable_ctx) {
        sable_w = (size_t)env_double("SABLE_SCREEN_WIDTH", 1206);
        sable_h = (size_t)env_double("SABLE_SCREEN_HEIGHT", 2622);
        sable_pixels = calloc(sable_w * sable_h, 4);
        sable_last = calloc(sable_w * sable_h, 4);
        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        sable_ctx = CGBitmapContextCreate(sable_pixels, sable_w, sable_h, 8, sable_w * 4, cs,
                                          kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
        CGColorSpaceRelease(cs);
    }
    memset(sable_pixels, 0, sable_w * sable_h * 4);
    CGContextSaveGState(sable_ctx);
    // UIKit's coordinate system: origin top-left, points scaled to pixels
    CGContextTranslateCTM(sable_ctx, 0, sable_h);
    CGContextScaleCTM(sable_ctx, scale, -scale);
    [win.layer renderInContext:sable_ctx];
    CGContextRestoreGState(sable_ctx);
    if (sable_frames && !memcmp(sable_pixels, sable_last, sable_w * sable_h * 4)) return;
    memcpy(sable_last, sable_pixels, sable_w * sable_h * 4);
    long n = sable_call(0, (long)sable_pixels, (long)sable_w, (long)sable_h, (long)(sable_w * 4));
    sable_frames++;
    if (sable_frames == 1) {
        sable_log([NSString stringWithFormat:@"first frame presented (#%ld, %zux%zu)", n, sable_w, sable_h]);
        if (getenv("SABLE_AGENT_DUMP")) {
            UIWindowScene *ws = win.windowScene;
            id fbs = MSG(id)(ws, sel_registerName("_FBSScene"));
            sable_log([NSString stringWithFormat:@"dump settings %@\nwindow %@ safeArea %@", MSG(id)(fbs, sel_registerName("settings")),
                       win, NSStringFromUIEdgeInsets(win.safeAreaInsets)]);
            sable_log([NSString stringWithFormat:@"dump traits %@", win.traitCollection]);
            sable_dump_home_affordance(win);
            {
                CFTypeRef (*mg)(CFStringRef, void *) = (CFTypeRef(*)(CFStringRef, void *))dlsym(RTLD_DEFAULT, "MGCopyAnswer");
                sable_log([NSString stringWithFormat:@"dump MG DeviceCornerRadius %@ env %s", mg ? (__bridge_transfer id)mg(CFSTR("DeviceCornerRadius"), NULL) : @"nosym",
                           getenv("SIMULATOR_CAPABILITIES")]);
            }
            sable_log([NSString stringWithFormat:@"dump screen corner %@ traits.corner %@", [UIScreen.mainScreen valueForKey:@"_displayCornerRadius"],
                       [win.traitCollection respondsToSelector:sel_registerName("displayCornerRadius")] ? [win.traitCollection valueForKey:@"displayCornerRadius"] : @"-"]);
            sable_log([NSString stringWithFormat:@"dump hierarchy %@", MSG(id)(win, sel_registerName("recursiveDescription"))]);
        }
    }
}


static void sable_dump_home_affordance(UIWindow *w) {
    id n = MSG(id)(w.windowScene, sel_registerName("_homeAffordanceSceneNotifier"));
    CGRect f = n ? MSG(CGRect, id)(n, sel_registerName("homeAffordanceSceneReferenceFrameForWindow:"), w) : CGRectNull;
    sable_log([NSString stringWithFormat:@"dump home affordance notifier %@ frame %@", n, NSStringFromCGRect(f)]);
    {
        NSMutableString *b = [NSMutableString string];
        for (NSString *k in @[@"_isEmbeddedScreen", @"_isExternal", @"_isMainLikeScreen", @"_isMainScreen", @"_isRotatable", @"_isWorkspaceCapable"])
            [b appendFormat:@" %@=%d", k, MSG(BOOL)(w.screen, NSSelectorFromString(k))];
        id ident = MSG(id)(MSG(id)(w.screen, sel_registerName("displayConfiguration")), sel_registerName("identity"));
        sable_log([NSString stringWithFormat:@"dump identity %@ type=%ld displayID=%u connectionType=%ld virtualized=%d main=%d mainLike=%d external=%d root=%d",
                   ident, MSG(long)(ident, sel_registerName("type")), MSG(unsigned)(ident, sel_registerName("displayID")),
                   MSG(long)(ident, sel_registerName("connectionType")), MSG(BOOL)(ident, sel_registerName("isVirtualized")),
                   MSG(BOOL)(ident, sel_registerName("isMainDisplay")), MSG(BOOL)(ident, sel_registerName("isUIKitMainLike")),
                   MSG(BOOL)(ident, sel_registerName("isExternal")), MSG(BOOL)(ident, sel_registerName("isRootIdentity"))]);
        {
            Class dc = objc_getClass("UISDisplayContext");
            id d0 = MSG(id)(dc, sel_registerName("defaultContext")), d1 = MSG(id)(dc, sel_registerName("_loadedInitialContext"));
            id ic = MSG(id)(objc_getClass("UISApplicationInitializationContext"), sel_registerName("defaultContext"));
            id sp = MSG(id)(w.screen, sel_registerName("_displayInfoProvider")), wp = MSG(id)(w.windowScene, sel_registerName("_displayInfoProvider"));
            sable_log([NSString stringWithFormat:@"dump info providers screen=%@ (%g) scene=%@ (%g)", sp, MSG(double)(sp, sel_registerName("homeAffordanceOverlayAllowance")),
                       wp, MSG(double)(wp, sel_registerName("homeAffordanceOverlayAllowance"))]);
            {
                unsigned int ni = 0;
                Ivar *iv = class_copyIvarList(objc_getClass("UIScreen"), &ni);
                NSMutableString *names = [NSMutableString string];
                for (unsigned int k = 0; k < ni; k++) {
                    const char *in = ivar_getName(iv[k]);
                    if (strcasestr(in, "context") || strcasestr(in, "provider") || strcasestr(in, "info"))
                        [names appendFormat:@" %s=%@", in, object_getIvar(w.screen, iv[k])];
                }
                free(iv);
                sable_log([NSString stringWithFormat:@"dump screen ivars%@", names]);
                id prov = MSG(id)(w.screen, sel_registerName("_displayInfoProvider"));
                iv = class_copyIvarList(object_getClass(prov), &ni);
                NSMutableString *pn = [NSMutableString string];
                for (unsigned int k = 0; k < ni; k++) {
                    const char *ty = ivar_getTypeEncoding(iv[k]);
                    [pn appendFormat:@" %s(%s)=%@", ivar_getName(iv[k]), ty, ty[0] == '@' ? object_getIvar(prov, iv[k]) : @"-"];
                }
                free(iv);
                sable_log([NSString stringWithFormat:@"dump provider ivars%@", pn]);
            }
            if (d1) {
                id e = MSG(id)(d1, sel_registerName("displayEdgeInfo"));
                id i = MSG(id)(e, sel_registerName("safeAreaInsetsPortrait")), a = MSG(id)(e, sel_registerName("homeAffordanceOverlayAllowance"));
                sable_log([NSString stringWithFormat:@"dump edge types inset=%@ %@ allowance=%@ %@", NSStringFromClass([i class]), i, NSStringFromClass([a class]), a]);
            }
            sable_log([NSString stringWithFormat:@"dump display context ptrs default=%p loaded=%p app.init=%p",
                       d0, d1, [UIApplication.sharedApplication respondsToSelector:sel_registerName("_initializationContext")] ? MSG(id)(UIApplication.sharedApplication, sel_registerName("_initializationContext")) : nil]);
            sable_log([NSString stringWithFormat:@"dump display contexts default=%@ (%g) loaded=%@ (%g) init.default=%@ edge=%@",
                       d0, MSG(double)(d0, sel_registerName("homeAffordanceOverlayAllowance")), d1, d1 ? MSG(double)(d1, sel_registerName("homeAffordanceOverlayAllowance")) : -1,
                       ic, MSG(id)(d0, sel_registerName("displayEdgeInfo"))]);
        }
        sable_log([NSString stringWithFormat:@"dump screens main=%@ window=%@ all=%@", UIScreen.mainScreen, w.screen, UIScreen.screens]);
        sable_log([NSString stringWithFormat:@"dump screen flags%@ display %@ cadisplay %@", b, MSG(id)(w.screen, sel_registerName("displayConfiguration")),
                   MSG(id)(w.screen, sel_registerName("_display"))]);
    }
    sable_log([NSString stringWithFormat:@"dump bounding path %@ utils %@", MSG(id)(w, sel_registerName("_boundingPath")),
               MSG(id)(w.screen, sel_registerName("_boundingPathUtilities"))]);
    Protocol *pr = objc_getProtocol("_UIHomeAffordanceHostSceneSettings");
    for (int req = 0; req < 2; req++) {
        unsigned int c = 0;
        struct objc_method_description *d = pr ? protocol_copyMethodDescriptionList(pr, req, YES, &c) : NULL;
        for (unsigned int i = 0; i < c; i++) sable_log([NSString stringWithFormat:@"dump protocol method %s", sel_getName(d[i].name)]);
        free(d);
    }
}

static void sable_start_frames(void) {
    // after CoreAnimation's own commit observer (order 2000000)
    CFRunLoopObserverRef o = CFRunLoopObserverCreateWithHandler(NULL, kCFRunLoopBeforeWaiting, true, 2000100,
        ^(CFRunLoopObserverRef obs, CFRunLoopActivity act) {
            @autoreleasepool { sable_render(); }
        });
    CFRunLoopAddObserver(CFRunLoopGetMain(), o, kCFRunLoopCommonModes);
}

static void sable_host_scene(void) {
    if (!dlopen("/System/Library/PrivateFrameworks/FrontBoard.framework/FrontBoard", RTLD_NOW)) {
        sable_log([NSString stringWithFormat:@"cannot load FrontBoard: %s", dlerror()]);
        return;
    }
    sable_runningboard();
    double pw = env_double("SABLE_SCREEN_WIDTH", 1206), ph = env_double("SABLE_SCREEN_HEIGHT", 2622);
    double scale = env_double("SABLE_SCREEN_SCALE", 3);
    id display = sable_display_configuration(pw, ph, scale);
    // UIKit made its main screen at launch from the (absent) hardware display;
    // give it this display so the scene's screen is the main, embedded screen.
    UIScreen *mainScreen = MSG(id)(objc_getClass("UIScreen"), sel_registerName("mainScreen"));
    sable_log([NSString stringWithFormat:@"main screen before %@ config %@", mainScreen, MSG(id)(mainScreen, sel_registerName("displayConfiguration"))]);
    if (display && [mainScreen respondsToSelector:sel_registerName("_updateDisplayConfiguration:")])
        MSG(void, id)(mainScreen, sel_registerName("_updateDisplayConfiguration:"), display);
    if ([mainScreen respondsToSelector:sel_registerName("_setInitialDisplayContext:")] && sable_launch_display_context())
        MSG(void, id)(mainScreen, sel_registerName("_setInitialDisplayContext:"), sable_launch_display_context());
    sable_log([NSString stringWithFormat:@"main screen %@", mainScreen]);

    id spec = MSG(id)(cls("UIApplicationSceneSpecification"), sel_registerName("specification"));
    id def = MSG(id)(cls("FBSMutableSceneDefinition"), sel_registerName("definition"));
    MSG(void, id)(def, sel_registerName("setIdentity:"),
                  MSG(id, id)(cls("FBSSceneIdentity"), sel_registerName("identityForIdentifier:"), @"sable-main-scene"));
    MSG(void, id)(def, sel_registerName("setClientIdentity:"), MSG(id)(cls("FBSSceneClientIdentity"), sel_registerName("localIdentity")));
    MSG(void, id)(def, sel_registerName("setSpecification:"), spec);

    id params = MSG(id, id)(cls("FBSMutableSceneParameters"), sel_registerName("parametersForSpecification:"), spec);
    id settings = [[cls("UIMutableApplicationSceneSettings") alloc] init];
    MSG(void, CGRect)(settings, sel_registerName("setFrame:"), CGRectMake(0, 0, pw / scale, ph / scale));
    MSG(void, BOOL)(settings, sel_registerName("setForeground:"), YES);
    MSG(void, long)(settings, sel_registerName("setInterfaceOrientation:"), 1);
    MSG(void, double)(settings, sel_registerName("setLevel:"), 1.0);
    // The rest of the device profile, as SpringBoard sends it to an app on an
    // iPhone 18 Pro (read from the real Simulator with SABLE_AGENT_PROBE=1).
    Insets portrait = sable_portrait_insets(), landscape = sable_landscape_insets();
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsPortrait:"), portrait);
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsPortraitUpsideDown:"), portrait);
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsLandscapeLeft:"), landscape);
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsLandscapeRight:"), landscape);
    MSG(void, Insets)(settings, sel_registerName("setPeripheryInsets:"), (Insets){sable_periphery_top(), 0, 0, 0});
    double sb = env_double("SABLE_STATUS_BAR_HEIGHT", 54);
    MSG(void, double, long)(settings, sel_registerName("setDefaultStatusBarHeight:forOrientation:"), sb, 1);
    MSG(void, double, long)(settings, sel_registerName("setDefaultStatusBarHeight:forOrientation:"), sb, 2);
    MSG(void, CGRect)(settings, sel_registerName("setStatusBarAvoidanceFrame:"), CGRectMake(163, 0, 76, sb));
    MSG(void, double)(settings, sel_registerName("setHomeAffordanceOverlayAllowance:"), sable_home_affordance_allowance());
    MSG(void, long)(settings, sel_registerName("setUserInterfaceStyle:"), 1); // light
    id corners = MSG(id, double)([cls("BSCornerRadiusConfiguration") alloc], sel_registerName("initWithCornerRadius:"),
                                 env_double("SABLE_CORNER_RADIUS", 62));
    MSG(void, id)(settings, sel_registerName("setCornerRadiusConfiguration:"), corners);
    MSG(void, BOOL)(settings, sel_registerName("setCanShowAlerts:"), YES);
    if ([settings respondsToSelector:sel_registerName("setDisplayConfiguration:")])
        MSG(void, id)(settings, sel_registerName("setDisplayConfiguration:"), display);
    const char *profilePath = getenv("SABLE_SCENE_PROFILE");
    if (profilePath) {
        // Settings captured from the real Simulator (probe mode): exactly what
        // SpringBoard sends, with Sable's display configuration swapped in.
        NSDictionary *profile = [NSPropertyListSerialization propertyListWithData:[NSData dataWithContentsOfFile:@(profilePath)]
                                                                         options:0 format:NULL error:NULL];
        xpc_object_t x = profile ? sable_plist_to_xpc(profile[@"settings"]) : NULL;
        Class sc = NSClassFromString(profile[@"settingsClass"]);
        id captured = x && sc ? MSG(id, xpc_object_t)([sc alloc], sel_registerName("initWithXPCDictionary:"), x) : nil;
        if (captured) {
            id m = [captured mutableCopy];
            if ([m respondsToSelector:sel_registerName("setDisplayConfiguration:")])
                MSG(void, id)(m, sel_registerName("setDisplayConfiguration:"), display);
            MSG(void, BOOL)(m, sel_registerName("setForeground:"), YES);
            // SpringBoard's "reconnect" policy is not valid for a local (direct) scene
            MSG(void, long)(m, sel_registerName("setInterruptionPolicy:"), 0);
            settings = m;
            sable_log([NSString stringWithFormat:@"using scene settings profile %s", profilePath]);
        } else {
            sable_log([NSString stringWithFormat:@"cannot load scene settings profile %s", profilePath]);
        }
    }
    MSG(void, id)(params, sel_registerName("setSettings:"), settings);
    if ([params respondsToSelector:sel_registerName("setDisplay:")])
        MSG(void, id)(params, sel_registerName("setDisplay:"), display);

    id manager = MSG(id)(cls("FBSceneManager"), sel_registerName("sharedInstance"));
    id scene = MSG(id, id, id)(manager, sel_registerName("createSceneWithDefinition:initialParameters:"), def, params);
    sable_log([NSString stringWithFormat:@"created scene %@", scene]);
    // createSceneWithDefinition:initialParameters: activates the scene itself
    sable_log(@"scene activated");
    sable_start_frames();
    sable_render();
}

// --- XPC object <-> typed property list (a device profile file) ---
static id sable_xpc_to_plist(xpc_object_t o) {
    xpc_type_t t = xpc_get_type(o);
    if (t == XPC_TYPE_DICTIONARY) {
        NSMutableDictionary *d = [NSMutableDictionary dictionary];
        xpc_dictionary_apply(o, ^bool(const char *k, xpc_object_t v) {
            id pv = sable_xpc_to_plist(v);
            if (pv) d[@(k)] = pv;
            return true;
        });
        return @{@"t" : @"dict", @"v" : d};
    }
    if (t == XPC_TYPE_ARRAY) {
        NSMutableArray *a = [NSMutableArray array];
        xpc_array_apply(o, ^bool(size_t i, xpc_object_t v) {
            id pv = sable_xpc_to_plist(v);
            [a addObject:pv ?: @{@"t" : @"null"}];
            return true;
        });
        return @{@"t" : @"array", @"v" : a};
    }
    if (t == XPC_TYPE_STRING) return @{@"t" : @"string", @"v" : @(xpc_string_get_string_ptr(o))};
    if (t == XPC_TYPE_INT64) return @{@"t" : @"int64", @"v" : @(xpc_int64_get_value(o))};
    if (t == XPC_TYPE_UINT64) return @{@"t" : @"uint64", @"v" : @(xpc_uint64_get_value(o))};
    if (t == XPC_TYPE_BOOL) return @{@"t" : @"bool", @"v" : @(xpc_bool_get_value(o))};
    if (t == XPC_TYPE_DOUBLE) return @{@"t" : @"double", @"v" : @(xpc_double_get_value(o))};
    if (t == XPC_TYPE_DATE) return @{@"t" : @"date", @"v" : @(xpc_date_get_value(o))};
    if (t == XPC_TYPE_DATA) return @{@"t" : @"data", @"v" : [NSData dataWithBytes:xpc_data_get_bytes_ptr(o) length:xpc_data_get_length(o)]};
    if (t == XPC_TYPE_UUID) return @{@"t" : @"uuid", @"v" : [NSData dataWithBytes:xpc_uuid_get_bytes(o) length:16]};
    if (t == XPC_TYPE_NULL) return @{@"t" : @"null"};
    sable_log([NSString stringWithFormat:@"profile: skipping xpc type %s", xpc_type_get_name(t)]);
    return nil;
}

static xpc_object_t sable_plist_to_xpc(NSDictionary *p) {
    NSString *t = p[@"t"];
    id v = p[@"v"];
    if ([t isEqual:@"dict"]) {
        xpc_object_t d = xpc_dictionary_create(NULL, NULL, 0);
        [(NSDictionary *)v enumerateKeysAndObjectsUsingBlock:^(NSString *k, NSDictionary *pv, BOOL *stop) {
            xpc_object_t x = sable_plist_to_xpc(pv);
            if (x) xpc_dictionary_set_value(d, k.UTF8String, x);
        }];
        return d;
    }
    if ([t isEqual:@"array"]) {
        xpc_object_t a = xpc_array_create(NULL, 0);
        for (NSDictionary *pv in (NSArray *)v) {
            xpc_object_t x = sable_plist_to_xpc(pv);
            if (x) xpc_array_append_value(a, x);
        }
        return a;
    }
    if ([t isEqual:@"string"]) return xpc_string_create([v UTF8String]);
    if ([t isEqual:@"int64"]) return xpc_int64_create([v longLongValue]);
    if ([t isEqual:@"uint64"]) return xpc_uint64_create([v unsignedLongLongValue]);
    if ([t isEqual:@"bool"]) return xpc_bool_create([v boolValue]);
    if ([t isEqual:@"double"]) return xpc_double_create([v doubleValue]);
    if ([t isEqual:@"date"]) return xpc_date_create([v longLongValue]);
    if ([t isEqual:@"data"]) return xpc_data_create([v bytes], [v length]);
    if ([t isEqual:@"uuid"]) return xpc_uuid_create([v bytes]);
    if ([t isEqual:@"null"]) return xpc_null_create();
    return NULL;
}

// Probe mode (SABLE_AGENT_PROBE=1, on the real Simulator): log the scene
// settings the system gives this app, then exit. Used to copy real values.
static void sable_probe(void) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 4 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        for (UIScene *sc in UIApplication.sharedApplication.connectedScenes) {
            id fbs = [sc respondsToSelector:sel_registerName("_FBSScene")] ? MSG(id)(sc, sel_registerName("_FBSScene")) : nil;
            id settings = fbs ? MSG(id)(fbs, sel_registerName("settings")) : nil;
            sable_log([NSString stringWithFormat:@"probe scene %@\nsettings %@", sc, settings]);
            const char *out = getenv("SABLE_AGENT_PROBE_OUT");
            if (out && settings) {
                xpc_object_t x = xpc_dictionary_create(NULL, NULL, 0);
                MSG(void, xpc_object_t)(settings, sel_registerName("encodeWithXPCDictionary:"), x);
                NSDictionary *profile = @{@"settingsClass" : NSStringFromClass([settings class]), @"settings" : sable_xpc_to_plist(x)};
                NSError *err = nil;
                NSData *d = [NSPropertyListSerialization dataWithPropertyList:profile format:NSPropertyListXMLFormat_v1_0 options:0 error:&err];
                BOOL ok = [d writeToFile:@(out) atomically:YES];
                sable_log([NSString stringWithFormat:@"probe saved scene settings profile (%lu bytes) to %s ok=%d err=%@",
                           (unsigned long)d.length, out, ok, err]);
            }
            if ([sc isKindOfClass:UIWindowScene.class])
                for (UIWindow *w in ((UIWindowScene *)sc).windows) {
                    sable_log([NSString stringWithFormat:@"probe window %@ safeArea %@", w, NSStringFromUIEdgeInsets(w.safeAreaInsets)]);
                    sable_log([NSString stringWithFormat:@"dump traits %@", w.traitCollection]);
                    sable_dump_home_affordance(w);
                    sable_log([NSString stringWithFormat:@"dump screen corner %@ traits.corner %@", [UIScreen.mainScreen valueForKey:@"_displayCornerRadius"],
                               [w.traitCollection respondsToSelector:sel_registerName("displayCornerRadius")] ? [w.traitCollection valueForKey:@"displayCornerRadius"] : @"-"]);
                    sable_log([NSString stringWithFormat:@"dump hierarchy %@", MSG(id)(w, sel_registerName("recursiveDescription"))]);
                }
        }
        exit(0);
    });
}


// The real Simulator's UIScreen reports the device's display corner radius
// (from the host's display description); without SimFramebuffer it is 0 and
// UIKit lays floating bars out for a square screen. UIKit caches the screen's
// bounding path early, so this runs at load. The value comes from
// SABLE_CORNER_RADIUS or DeviceCornerRadius in SIMULATOR_CAPABILITIES.
static void sable_display_corners(void) {
    static double radius = -1;
    radius = env_double("SABLE_CORNER_RADIUS", -1);
    const char *names[] = {"_displayCornerRadius", "_displayCornerRadiusIgnoringZoom"};
    for (int i = 0; i < 2; i++) {
        // objc_getClass: no +initialize of UIScreen at load time
        Method m = class_getInstanceMethod(objc_getClass("UIScreen"), sel_registerName(names[i]));
        if (!m) continue;
        double (*orig)(id, SEL) = (double (*)(id, SEL))method_getImplementation(m);
        SEL sel = method_getName(m);
        method_setImplementation(m, imp_implementationWithBlock(^double(id me) {
            if (radius < 0) {
                // the device type's capabilities, as the Simulator's MobileGestalt reads them
                const char *cp = getenv("SIMULATOR_CAPABILITIES");
                NSDictionary *caps = cp ? [NSDictionary dictionaryWithContentsOfFile:@(cp)][@"capabilities"] : nil;
                id v = caps[@"DeviceCornerRadius"];
                radius = [v respondsToSelector:@selector(doubleValue)] ? [v doubleValue] : 0;
            }
            return radius > 0 ? radius : orig(me, sel);
        }));
    }
}

// SABLE_AGENT_TRACE="Class:selector": log who calls a getter (debugging aid)
static void sable_trace_getter(void) {
    const char *t = getenv("SABLE_AGENT_TRACE");
    if (!t) return;
    NSArray *parts = [@(t) componentsSeparatedByString:@":"];
    Class c = NSClassFromString(parts[0]);
    Method m = c ? class_getInstanceMethod(c, NSSelectorFromString(parts[1])) : NULL;
    if (!m) { sable_log([NSString stringWithFormat:@"trace: no method %s", t]); return; }
    static double (*orig)(id, SEL);
    static NSMutableSet *seen;
    seen = [NSMutableSet set];
    orig = (double (*)(id, SEL))method_getImplementation(m);
    SEL sel = method_getName(m);
    method_setImplementation(m, imp_implementationWithBlock(^double(id me) {
        double v = orig(me, sel);
        NSArray *st = [NSThread callStackSymbols];
        NSString *key = st.count > 1 ? st[1] : @"";
        if (![seen containsObject:key]) {
            [seen addObject:key];
            sable_log([NSString stringWithFormat:@"trace %s = %g on %p from\n%@", t, v, me, [[st subarrayWithRange:NSMakeRange(1, MIN(st.count - 1, (NSUInteger)8))] componentsJoinedByString:@"\n"]]);
        }
        return v;
    }));
}

__attribute__((constructor)) static void sable_agent_init(void) {
    sable_log(@"loaded");
    sable_trace_getter();
    if (getenv("SABLE_AGENT_PROBE")) {
        sable_probe();
        return;
    }
    sable_local_contexts();
    sable_display_corners();
    sable_launch_context();
    __block BOOL done = NO;
    CFRunLoopObserverRef o = CFRunLoopObserverCreateWithHandler(
        NULL, kCFRunLoopBeforeWaiting, true, 0, ^(CFRunLoopObserverRef obs, CFRunLoopActivity act) {
            if (done) return;
            done = YES;
            @try {
                sable_host_scene();
            } @catch (NSException *e) {
                sable_log([NSString stringWithFormat:@"exception: %@ %@", e, e.callStackSymbols]);
            }
        });
    CFRunLoopAddObserver(CFRunLoopGetMain(), o, kCFRunLoopCommonModes);
}
