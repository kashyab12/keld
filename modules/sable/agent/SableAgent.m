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
#include <mach/mach_time.h>
#include <malloc/malloc.h>
#include <pthread.h>
#include <sys/sysctl.h>
#include <stdatomic.h>

static id sable_xpc_to_plist(xpc_object_t o);
static xpc_object_t sable_plist_to_xpc(NSDictionary *p);

static void sable_log(NSString *s) {
    fprintf(stderr, "[sable-agent] %s\n", s.UTF8String);
}

// Sable agent calls: svc #0x80 with x16 = 0x0AB20000 + n (darwin/agent.rs).
static long sable_call8(long n, long a0, long a1, long a2, long a3, long a4, long a5, long a6, long a7) {
    register long x16 __asm__("x16") = 0x0AB20000 + n;
    register long x0 __asm__("x0") = a0;
    register long x1 __asm__("x1") = a1;
    register long x2 __asm__("x2") = a2;
    register long x3 __asm__("x3") = a3;
    register long x4 __asm__("x4") = a4;
    register long x5 __asm__("x5") = a5;
    register long x6 __asm__("x6") = a6;
    register long x7 __asm__("x7") = a7;
    __asm__ volatile("svc #0x80"
                     : "+r"(x0)
                     : "r"(x16), "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x6), "r"(x7)
                     : "memory", "cc");
    return x0;
}
static long sable_call(long n, long a0, long a1, long a2, long a3) { return sable_call8(n, a0, a1, a2, a3, 0, 0, 0, 0); }

#include <sys/time.h>
// milliseconds since `sable sim` started (SABLE_T0_US), for the launch timeline
static double sable_ms(void) {
    struct timeval tv;
    gettimeofday(&tv, NULL);
    const char *t0 = getenv("SABLE_T0_US");
    return t0 ? ((double)tv.tv_sec * 1e6 + tv.tv_usec - atof(t0)) / 1000.0 : -1;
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
// -init… through objc_msgSend: the receiver ([X alloc]) is consumed and the
// result is returned retained, as ARC expects of the init family. A plain MSG
// cast makes ARC release the alloc'd object again, which over-releases it
// whenever an initializer returns a different (cached) object.
#define INIT(...) ((id __attribute__((ns_returns_retained)) (*)(id __attribute__((ns_consumed)), SEL, ##__VA_ARGS__))objc_msgSend)

static NSString *const sable_main_display_name = @"LCD";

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
    id builder = INIT(id)([cls("FBSDisplayConfigurationBuilder") alloc], sel_registerName("initWithConfiguration:"), base);
    MSG(void)(builder, sel_registerName("setUIKitMainLike"));
    id mode = INIT(unsigned long, unsigned long, unsigned long, double, double, long, long, long, BOOL, long)(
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
    // The initializers differ by runtime version; use the one the class has.
    // iOS 27 added alwaysConnected: to the identity and pixelDensity: to the
    // configuration.
    Class identityClass = cls("FBSDisplayIdentity"), configurationClass = cls("FBSDisplayConfiguration");
    SEL ident27 = sel_registerName("_initWithType:UIKitMainLike:displayID:connectionType:connectionSeed:pid:external:uniqueIdentifier:secure:alwaysConnected:root:");
    SEL ident26 = sel_registerName("_initWithType:UIKitMainLike:displayID:connectionType:connectionSeed:pid:external:uniqueIdentifier:secure:root:");
    id ident = nil;
    if ([identityClass instancesRespondToSelector:ident27])
        ident = INIT(long, BOOL, unsigned, long, unsigned, int, BOOL, id, BOOL, BOOL, id)([identityClass alloc], ident27, 0, YES, 1, 0, 0, 0, NO, nil, NO, YES, nil);
    else if ([identityClass instancesRespondToSelector:ident26])
        ident = INIT(long, BOOL, unsigned, long, unsigned, int, BOOL, id, BOOL, id)([identityClass alloc], ident26, 0, YES, 1, 0, 0, 0, NO, nil, NO, nil);
    else
        sable_log(@"probe: no known FBSDisplayIdentity initializer; using the virtual display's identity");
    SEL full27 = sel_registerName("_initWithIdentity:hardwareIdentifier:name:deviceName:seed:comparable:tags:currentMode:preferredMode:otherModes:"
                                  "cloningSupported:overscanned:overscanCompensation:safeOverscanRatio:pixelSize:nativeBounds:bounds:pixelDensity:"
                                  "latency:originatingConfiguration:validityCheck:");
    SEL full26 = sel_registerName("_initWithIdentity:hardwareIdentifier:name:deviceName:seed:comparable:tags:currentMode:preferredMode:otherModes:"
                                  "cloningSupported:overscanned:overscanCompensation:safeOverscanRatio:pixelSize:nativeBounds:bounds:"
                                  "latency:originatingConfiguration:validityCheck:");
    id main = nil;
    if (ident && [configurationClass instancesRespondToSelector:full27])
        main = INIT(id, id, id, id, unsigned, BOOL, long, id, id, id, BOOL, BOOL, long, CGSize, CGSize, CGRect, CGRect, id, double, id, long)(
            [configurationClass alloc], full27, ident, nil, sable_main_display_name, @"primary", 1, NO, 0, mode, mode, [NSSet set], NO, NO, 0,
            CGSizeMake(0.9, 0.9), CGSizeMake(pw, ph), native, bounds, nil, 0.0, nil, 0);
    else if (ident && [configurationClass instancesRespondToSelector:full26])
        main = INIT(id, id, id, id, unsigned, BOOL, long, id, id, id, BOOL, BOOL, long, CGSize, CGSize, CGRect, CGRect, double, id, long)(
            [configurationClass alloc], full26, ident, nil, sable_main_display_name, @"primary", 1, NO, 0, mode, mode, [NSSet set], NO, NO, 0,
            CGSizeMake(0.9, 0.9), CGSizeMake(pw, ph), native, bounds, 0.0, nil, 0);
    else if (ident)
        sable_log(@"probe: no known FBSDisplayConfiguration initializer; using the builder's configuration");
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
    id pid = INIT(int)([cls("RBSProcessIdentifier") alloc], sel_registerName("initWithPid:"), getpid());
    id instance = MSG(id, id, id)(cls("RBSProcessInstance"), sel_registerName("instanceWithIdentifier:identity:"), pid, identity);
    id bs = MSG(id)(cls("BSProcessHandle"), sel_registerName("processHandle"));
    id token = MSG(id)(bs, sel_registerName("auditToken"));
    NSString *exe = NSBundle.mainBundle.executablePath;
    sable_current_process = INIT(id, id, id, unsigned char, id, id, BOOL)(
        [cls("RBSProcessHandle") alloc],
        sel_registerName("initWithInstance:auditToken:bundleData:manageFlags:beforeTranslocationBundlePath:executablePath:cache:"),
        instance, token, nil, 0, nil, exe, NO);
    Method m = class_getClassMethod(objc_getClass("RBSProcessHandle"), sel_registerName("currentProcess"));
    method_setImplementation(m, (IMP)sable_current_process_imp);
    sable_log([NSString stringWithFormat:@"current process handle %@", sable_current_process]);
}

// --- 0. local CoreAnimation contexts ---
// The app's contexts, weakly held: their commit ids tell the renderer
// whether anything changed since the last frame.
static NSHashTable *sable_contexts;
static id sable_keep_context(id ctx) {
    @synchronized(objc_getClass("CAContext")) {
        if (!sable_contexts) sable_contexts = [NSHashTable weakObjectsHashTable];
        if (ctx) [sable_contexts addObject:ctx];
    }
    return ctx;
}
// sum of the live contexts' commit ids: changes whenever one of them commits
static unsigned long sable_commit_seed(void) {
    unsigned long seed = 0;
    @synchronized(objc_getClass("CAContext")) {
        for (id c in sable_contexts) seed += MSG(unsigned)(c, sel_registerName("commitId")) + ((unsigned long)(__bridge void *)c >> 4);
    }
    return seed;
}
static id (*sable_local_opts_orig)(id, SEL, id);
static id (*sable_local_orig)(id, SEL);
static id sable_local_opts(id self, SEL _cmd, id options) {
    return sable_keep_context(sable_local_opts_orig(self, sel_registerName("localContextWithOptions:"), options));
}
static id sable_local0(id self, SEL _cmd) { return sable_keep_context(sable_local_orig(self, sel_registerName("localContext"))); }
static id sable_remote_as_local(id self, SEL _cmd, id options) { return sable_local_opts(self, _cmd, options); }
// -[CAContext initRemoteWithOptions:] (UIKit's text effects and keyboard
// windows use it): a local context too. With the in-process window server a
// remote context would try to commit through it and QuartzCore aborts.
static id (*sable_init_local_orig)(id, SEL, id, BOOL);
static id sable_init_remote_as_local(id self, SEL _cmd, id options) {
    return sable_keep_context(sable_init_local_orig(self, sel_registerName("initWithOptions:localContext:"), options, YES));
}
static id sable_remote_as_local0(id self, SEL _cmd) { return sable_local0(self, _cmd); }
static void sable_local_contexts(void) {
    Class ca = objc_getClass("CAContext");
    sable_local_opts_orig = (id (*)(id, SEL, id))method_setImplementation(
        class_getClassMethod(ca, sel_registerName("localContextWithOptions:")), (IMP)sable_local_opts);
    sable_local_orig = (id (*)(id, SEL))method_setImplementation(class_getClassMethod(ca, sel_registerName("localContext")), (IMP)sable_local0);
    method_setImplementation(class_getClassMethod(ca, sel_registerName("remoteContextWithOptions:")), (IMP)sable_remote_as_local);
    method_setImplementation(class_getClassMethod(ca, sel_registerName("remoteContext")), (IMP)sable_remote_as_local0);
    Method il = class_getInstanceMethod(ca, sel_registerName("initWithOptions:localContext:"));
    Method ir = class_getInstanceMethod(ca, sel_registerName("initRemoteWithOptions:"));
    if (il && ir) {
        sable_init_local_orig = (id (*)(id, SEL, id, BOOL))method_getImplementation(il);
        method_setImplementation(ir, (IMP)sable_init_remote_as_local);
    }
}


// SpringBoard hands every app a launch context (UISApplicationInitializationContext)
// describing the main display's edges: safe areas, periphery, the home
// affordance allowance, the artwork subtype. UIKit sizes bars from it (the tab
// bar sits homeAffordanceOverlayAllowance above the bottom edge). Without
// SpringBoard UIKit falls back to an empty context; answer with the device's.
typedef struct { double top, left, bottom, right; } Insets;

// The device: what the device type (CoreSimulator's capabilities.plist,
// passed by `sable sim --device-type` as SIMULATOR_CAPABILITIES) says about
// its main screen. SABLE_SCREEN_WIDTH/HEIGHT/SCALE and SABLE_CORNER_RADIUS
// override; without a device type the defaults are an iPhone 18 Pro.
typedef struct {
    double pw, ph, scale, corner, artwork;
    BOOL island, home_button, pad;
    long home_button_type;
} SableDevice;
static SableDevice sable_device(void) {
    static SableDevice d;
    static BOOL done;
    if (done) return d;
    done = YES;
    d = (SableDevice){1206, 2622, 3, 62, 2622, YES, NO, NO, 2};
    const char *cp = getenv("SIMULATOR_CAPABILITIES");
    NSDictionary *caps = cp ? [NSDictionary dictionaryWithContentsOfFile:@(cp)][@"capabilities"] : nil;
    if (caps) {
        double (^num)(NSString *, double) = ^double(NSString *k, double dflt) {
            id v = caps[k];
            return [v respondsToSelector:@selector(doubleValue)] ? [v doubleValue] : dflt;
        };
        NSDictionary *dims = caps[@"ScreenDimensionsCapability"];
        if ([dims isKindOfClass:NSDictionary.class]) {
            d.pw = [dims[@"main-screen-width"] doubleValue] ?: d.pw;
            d.ph = [dims[@"main-screen-height"] doubleValue] ?: d.ph;
            d.scale = [dims[@"main-screen-scale"] doubleValue] ?: d.scale;
        }
        d.corner = num(@"DeviceCornerRadius", 0);
        d.island = [caps[@"DeviceSupportsDynamicIsland"] boolValue];
        d.home_button_type = (long)num(@"HomeButtonType", 2);
        d.home_button = d.home_button_type != 2;
        id art = caps[@"ArtworkTraits"];
        d.artwork = [art isKindOfClass:NSDictionary.class] && art[@"ArtworkDeviceSubType"] ? [art[@"ArtworkDeviceSubType"] doubleValue] : d.ph;
        d.pad = [art isKindOfClass:NSDictionary.class] && [art[@"ArtworkDeviceIdiom"] isEqual:@"pad"];
    }
    d.pw = env_double("SABLE_SCREEN_WIDTH", d.pw);
    d.ph = env_double("SABLE_SCREEN_HEIGHT", d.ph);
    d.scale = env_double("SABLE_SCREEN_SCALE", d.scale);
    d.corner = env_double("SABLE_CORNER_RADIUS", d.corner);
    sable_log([NSString stringWithFormat:@"device: %s %.0fx%.0f @%.0fx, corner %.0f, %s, %s", d.pad ? "iPad" : "iPhone", d.pw, d.ph, d.scale, d.corner,
               d.island ? "Dynamic Island" : "no island", d.home_button ? "home button" : "home indicator"]);
    return d;
}

// The display's edges as UIKit computes them for this device from its
// MobileGestalt answers (+[UISApplicationSupportDisplayEdgeInfo
// defaultDisplayEdgeInfo]): the values SpringBoard would send.
static Insets sable_insets_of(id wrapper) {
    if (!wrapper) return (Insets){0, 0, 0, 0};
    return (Insets){MSG(double)(wrapper, sel_registerName("topInset")), MSG(double)(wrapper, sel_registerName("leftInset")),
                    MSG(double)(wrapper, sel_registerName("bottomInset")), MSG(double)(wrapper, sel_registerName("rightInset"))};
}
static id sable_edge_info(void) {
    static id e;
    if (!e) e = MSG(id)(objc_getClass("UISApplicationSupportDisplayEdgeInfo"), sel_registerName("defaultDisplayEdgeInfo"));
    return e;
}
static Insets sable_portrait_insets(void) {
    Insets i = sable_insets_of(MSG(id)(sable_edge_info(), sel_registerName("safeAreaInsetsPortrait")));
    // UIKit has no edge info for iPads; on home-indicator iPads SpringBoard's
    // gives apps a 20 pt bottom safe area (the Simulator, iPadOS 27.2)
    if (!i.top && !i.bottom && sable_device().pad && !sable_device().home_button) i.bottom = 20;
    i.top = env_double("SABLE_SAFE_TOP", i.top);
    i.bottom = env_double("SABLE_SAFE_BOTTOM", i.bottom);
    return i;
}
static Insets sable_landscape_insets(void) {
    return sable_insets_of(MSG(id)(sable_edge_info(), sel_registerName("safeAreaInsetsLandscapeLeft")));
}
static Insets sable_landscape_right_insets(void) {
    return sable_insets_of(MSG(id)(sable_edge_info(), sel_registerName("safeAreaInsetsLandscapeRight")));
}
static double sable_home_affordance_allowance(void) {
    id v = MSG(id)(sable_edge_info(), sel_registerName("homeAffordanceOverlayAllowance"));
    // UIKit has no edge info for iPads; SpringBoard gives home-indicator iPads 20 pt
    double dflt = [v respondsToSelector:@selector(doubleValue)] ? [v doubleValue] : sable_device().pad && !sable_device().home_button ? 20 : 0;
    return env_double("SABLE_HOME_AFFORDANCE_ALLOWANCE", dflt);
}
static double sable_periphery_top(void) {
    return env_double("SABLE_PERIPHERY_TOP", sable_insets_of(MSG(id)(sable_edge_info(), sel_registerName("peripheryInsets"))).top);
}
// Status bar: SpringBoard's height is the top inset, less the gap below the
// Dynamic Island on island devices; the island is what bars avoid.
// UIKit's own height for the status bar of this screen (from the layout it
// picks for it) once the main screen exists; before that the top inset rule.
static double sable_status_bar_height(void) {
    if (getenv("SABLE_STATUS_BAR_HEIGHT")) return env_double("SABLE_STATUS_BAR_HEIGHT", 20);
    static double h;
    if (h > 0) return h;
    // SpringBoard's status bar on home-indicator iPads is 32 pt (iPadOS 27.2
    // in the Simulator), taller than UIKit's own layout for them (24 pt)
    if (sable_device().pad && !sable_device().home_button) return h = 32;
    Class c = objc_getClass("_UIStatusBar");
    SEL sel = sel_registerName("intrinsicContentSizeForTargetScreen:orientation:onLockScreen:");
    UIScreen *screen = objc_getClass("UIScreen") ? MSG(id)(objc_getClass("UIScreen"), sel_registerName("mainScreen")) : nil;
    if (c && screen && [c respondsToSelector:sel]) {
        CGSize sz = MSG(CGSize, id, long, BOOL)(c, sel, screen, 1, NO);
        if (sz.height > 0) {
            h = sz.height;
            sable_log([NSString stringWithFormat:@"status bar height %g (UIKit's for this screen)", h]);
            return h;
        }
    }
    double top = sable_portrait_insets().top;
    // home-button devices have no top inset; their status bar is 20 pt
    return sable_device().island ? top - 8 : fmax(top, 20);
}
// The display's exclusion area (the sensor housing the Dynamic Island sits
// over), in portrait points, as SpringBoard sends it: SpringBoard's own
// system-aperture metrics (SpringBoardUIServices, which know each device,
// the Simulator's included) give the sensor region's size and its inset from
// the top edge; it is centred. UIKit picks the status bar's layout from it
// (a split status bar around the island) and the status bar avoids it.
// SABLE_EXCLUSION_AREA="x,y,w,h" overrides; empty on devices without one.
static CGRect sable_exclusion_area(void) {
    static CGRect r;
    static BOOL done;
    if (done) return r;
    done = YES;
    const char *o = getenv("SABLE_EXCLUSION_AREA");
    if (o) {
        double x, y, w, h;
        if (sscanf(o, "%lf,%lf,%lf,%lf", &x, &y, &w, &h) == 4) r = CGRectMake(x, y, w, h);
        return r;
    }
    SableDevice d = sable_device();
    if (!d.island && !d.home_button && !d.pad) {
        // a notch: SpringBoard's rectangles for each sensor-bar class (the
        // device type's profile.plist), measured in the Simulator (iOS 27.2):
        // 01 iPhone 11 and XR, 02 X, XS and 11 Pro, 03-05 iPhone 12 to 16e
        const char *cp = getenv("SIMULATOR_CAPABILITIES");
        NSString *profile = cp ? [[@(cp) stringByDeletingLastPathComponent] stringByAppendingPathComponent:@"profile.plist"] : nil;
        NSString *bar = profile ? [NSDictionary dictionaryWithContentsOfFile:profile][@"sensorBarImage"] : nil;
        CGSize sz = [bar hasSuffix:@"_01"] ? CGSizeMake(227, 32) : [bar hasSuffix:@"_02"] ? CGSizeMake(209, 30) : CGSizeMake(161.33333333333334, 33.666666666666664);
        if (bar || sable_portrait_insets().top > 20) r = CGRectMake((d.pw / d.scale - sz.width) / 2, 0, sz.width, sz.height);
        sable_log([NSString stringWithFormat:@"exclusion area %@ (notch, %@)", NSStringFromCGRect(r), bar ?: @"no sensor bar class"]);
        return r;
    }
    if (!d.island) return r;
    // Measured with SBUISystemApertureLayoutMetrics on this profile and build.
    // Loading SpringBoardUIServices for this lookup cost 2.15 s before frame 1.
    const char *model = getenv("SIMULATOR_MODEL_IDENTIFIER");
    const char *build = getenv("SIMULATOR_RUNTIME_BUILD_VERSION");
    if (model && !strcmp(model, "iPhone19,2") && build && !strcmp(build, "24B8117")
        && d.pw == 1206 && d.ph == 2622 && d.scale == 3) {
        r = CGRectMake(153.66666666666666, 14.000000000000004, 94.666666666666671, 36.666666666666664);
        return r;
    }
    dlopen("/System/Library/PrivateFrameworks/SpringBoardUIServices.framework/SpringBoardUIServices", RTLD_LAZY);
    Class c = objc_getClass("SBUISystemApertureLayoutMetrics");
    id m = c ? MSG(id)(c, sel_registerName("sharedInstanceForEmbeddedDisplay")) : nil;
    if (!m) {
        sable_log(@"exclusion area: no system aperture metrics");
        return r;
    }
    CGSize sz = MSG(CGSize)(m, sel_registerName("sensorRegionSize"));
    NSDirectionalEdgeInsets in = MSG(NSDirectionalEdgeInsets)(m, sel_registerName("minimumScreenEdgeInsets"));
    double w = d.pw / d.scale;
    if (sz.width > 0 && sz.height > 0) r = CGRectMake((w - sz.width) / 2, in.top, sz.width, sz.height);
    sable_log([NSString stringWithFormat:@"exclusion area %@ (sensor region %@, top %g)", NSStringFromCGRect(r), NSStringFromCGSize(sz), in.top]);
    return r;
}
static CGRect sable_status_bar_avoidance(void) {
    SableDevice d = sable_device();
    if (!d.island) return CGRectZero;
    double w = d.pw / d.scale;
    return CGRectMake((w - 76) / 2, 0, 76, sable_status_bar_height());
}


// SpringBoard also sends the device's context (UISDeviceContext): its idiom,
// class, corner radius and home button. UIKit's idiom comes from it; without
// it every device is a phone.
static id sable_device_context_imp(id self, SEL _cmd) {
    static id ctx;
    if (!ctx) {
        SableDevice d = sable_device();
        // UIKit reads the class as idiom + 1 (1 phone, 2 pad). SpringBoard sends
        // the idiom key as 0 on iPhones and iPads alike (measured in the
        // Simulator); 1 made UIKit run iPad apps with the phone idiom.
        NSDictionary *values = @{@"UISDeviceContextDeviceClassKey" : @(d.pad ? 2 : 1), @"UISDeviceContextDeviceIdiomKey" : @0,
                                 @"UISDeviceContextDeviceCornerRadiusKey" : @(d.corner),
                                 @"UISDeviceContextHomeButtonTypeKey" : @(d.home_button_type)};
        ctx = INIT(id)([objc_getClass("UISDeviceContext") alloc], sel_registerName("initWithDeviceInfoValues:"), values);
        sable_log([NSString stringWithFormat:@"device context %@ first asked by %@", ctx,
                   getenv("SABLE_AGENT_DUMP") ? [[NSThread callStackSymbols] subarrayWithRange:NSMakeRange(1, 6)] : @""]);
    }
    return ctx;
}
static id sable_initial_device_context_imp(id self, SEL _cmd) { return sable_device_context_imp(nil, _cmd); }
static void sable_device_context(void) {
    if (getenv("SABLE_NO_DEVICE_CONTEXT")) return;
    // UIKit reads the idiom from this loader's initial device context
    Method l = class_getInstanceMethod(objc_getClass("_UIDeviceInitialDeviceConfigurationLoader"), sel_registerName("initialDeviceContext"));
    if (l) method_setImplementation(l, (IMP)sable_initial_device_context_imp);
    const char *sels[] = {"_loadedInitialContext", "defaultContext"};
    for (int i = 0; i < 2; i++) {
        Method m = class_getClassMethod(objc_getClass("UISDeviceContext"), sel_registerName(sels[i]));
        if (m) method_setImplementation(m, (IMP)sable_device_context_imp);
    }
}

static id sable_launch_display_context(void) {
    static id ctx;
    if (ctx) return ctx;
    SableDevice dev = sable_device();
    double pw = dev.pw, ph = dev.ph;
    id display = sable_display_configuration(pw, ph, dev.scale);
    if (!display) return nil;
    id edge = [objc_getClass("UISApplicationSupportDisplayEdgeInfo") new];
    Insets p = sable_portrait_insets(), l = sable_landscape_insets(), per = {sable_periphery_top(), 0, 0, 0};
    id (^ui)(Insets) = ^id(Insets i) {
        return INIT(double, double, double, double)([objc_getClass("UISApplicationSupportDisplayEdgeInsetsWrapper") alloc],
                                                       sel_registerName("initWithTop:left:bottom:right:"), i.top, i.left, i.bottom, i.right);
    };
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsPortrait:"), ui(p));
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsPortraitUpsideDown:"), ui(p));
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsLandscapeLeft:"), ui(l));
    MSG(void, id)(edge, sel_registerName("setSafeAreaInsetsLandscapeRight:"), ui(sable_landscape_right_insets()));
    MSG(void, id)(edge, sel_registerName("setPeripheryInsets:"), ui(per));
    MSG(void, id)(edge, sel_registerName("setHomeAffordanceOverlayAllowance:"), @(sable_home_affordance_allowance()));
    id m = INIT(id)([objc_getClass("UISMutableDisplayContext") alloc], sel_registerName("initWithDisplayConfiguration:"), display);
    MSG(void, id)(m, sel_registerName("setDisplayEdgeInfo:"), edge);
    CGRect ex = sable_exclusion_area();
    if (!CGRectIsEmpty(ex) && objc_getClass("UISDisplaySingleRectShape"))
        MSG(void, id)(m, sel_registerName("setExclusionArea:"),
                      INIT(CGRect)([objc_getClass("UISDisplaySingleRectShape") alloc], sel_registerName("initWithRect:"), ex));
    MSG(void, unsigned long)(m, sel_registerName("setArtworkSubtype:"), (unsigned long)env_double("SABLE_ARTWORK_SUBTYPE", dev.artwork));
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


// --- display links without a display ---
// CADisplayLink ticks from the render server's vsync; without CARenderServer
// the screen has no CADisplay and +[CADisplayLink _displayLinkWithDisplay:...]
// crashes. Sable's display link is a CADisplayLink subclass (so type checks
// hold) whose callbacks come from a run-loop timer at the display's refresh
// rate, which is what drives animations on CPU frames.
@interface SableLinkState : NSObject {
  @public
    id target;
    SEL selector;
    BOOL paused, invalid;
    double timestamp, targetTimestamp, duration;
    NSMutableArray *timers; // CFRunLoopTimerRef, one per (run loop, mode)
    id scheduled;           // the link itself: a run loop retains a scheduled display link
}
@end
@implementation SableLinkState
@end

static Class sable_link_class;
static void sable_render(void);
// Animations can run on other threads (SwiftUI's AsyncRenderer has its own
// display link): ask the main thread for a frame after every tick.
static void sable_request_frame(void) {
    static atomic_flag pending = ATOMIC_FLAG_INIT;
    if (atomic_flag_test_and_set(&pending)) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        atomic_flag_clear(&pending);
        @autoreleasepool { sable_render(); }
    });
}
static const char sable_link_key = 0;
static SableLinkState *sable_link_state(id link) { return objc_getAssociatedObject(link, &sable_link_key); }

static id sable_link_create(id target, SEL selector) {
    id link = class_createInstance(sable_link_class, 0);
    SableLinkState *st = [SableLinkState new];
    st->target = target;
    st->selector = selector;
    st->duration = 1.0 / env_double("SABLE_REFRESH_RATE", 60);
    st->timers = [NSMutableArray array];
    objc_setAssociatedObject(link, &sable_link_key, st, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    sable_log([NSString stringWithFormat:@"display link %p for %@ %p %s", link, [target class], target, sel_getName(selector)]);
    return link;
}

static void sable_link_add(id self, SEL _cmd, NSRunLoop *rl, NSRunLoopMode mode) {
    SableLinkState *st = sable_link_state(self);
    if (!st || st->invalid) return;
    __unsafe_unretained id weakSelf = self;
    CFRunLoopTimerRef t = CFRunLoopTimerCreateWithHandler(NULL, CFAbsoluteTimeGetCurrent() + st->duration, st->duration, 0, 0,
        ^(CFRunLoopTimerRef timer) {
            SableLinkState *s = sable_link_state(weakSelf);
            if (!s || s->paused || s->invalid || !s->target) return;
            s->timestamp = CACurrentMediaTime();
            s->targetTimestamp = s->timestamp + s->duration;
            static NSCountedSet *fired;
            if (getenv("SABLE_AGENT_LOG_EVENTS")) {
                @synchronized(objc_getClass("CADisplayLink")) {
                    if (!fired) fired = [NSCountedSet set];
                    NSValue *k = [NSValue valueWithPointer:(__bridge void *)weakSelf];
                    [fired addObject:k];
                    NSUInteger c = [fired countForObject:k];
                    if (c == 1 || c % 30 == 0) {
                        NSString *extra = @"";
                        if ([s->target isKindOfClass:objc_getClass("UIScrollView")])
                            extra = [NSString stringWithFormat:@" offset=%@ decelerating=%d", NSStringFromCGPoint([s->target contentOffset]),
                                                               (int)[s->target isDecelerating]];
                        sable_log([NSString stringWithFormat:@"display link %p fire %lu on %@ t=%.2f%@", weakSelf, (unsigned long)c,
                                   NSThread.currentThread.name, CACurrentMediaTime(), extra]);
                    }
                }
            }
            if (s->selector == sel_registerName("_smoothScrollDisplayLink:") &&
                [s->target respondsToSelector:sel_registerName("_smoothScrollWithUpdateTime:")])
                // UIScrollView's handler steps deceleration by the time of the
                // update cycle that drives display links on a device (a UIKit
                // global). This link fires from a run-loop timer, outside that
                // cycle, where the time is 0: every step would advance nothing
                // and a fling would never stop. Step with the link's own time.
                ((void (*)(id, SEL, double))objc_msgSend)(s->target, sel_registerName("_smoothScrollWithUpdateTime:"), s->timestamp);
            else
                ((void (*)(id, SEL, id))objc_msgSend)(s->target, s->selector, weakSelf);
            if (getenv("SABLE_AGENT_LOG_EVENTS") && [fired countForObject:[NSValue valueWithPointer:(__bridge void *)weakSelf]] == 1)
                sable_log([NSString stringWithFormat:@"display link %p first callback returned", weakSelf]);
            sable_request_frame();
        });
    if (st->paused) CFRunLoopTimerSetNextFireDate(t, 1e30);
    CFRunLoopAddTimer(rl.getCFRunLoop, t, (__bridge CFStringRef)mode);
    [st->timers addObject:(__bridge_transfer id)t];
    st->scheduled = self;
    if (getenv("SABLE_AGENT_LOG_EVENTS"))
        sable_log([NSString stringWithFormat:@"display link %p scheduled in %@ on %@", self, mode, [NSThread currentThread]]);
}

static void sable_link_stop_timers(SableLinkState *st) {
    for (id t in st->timers) CFRunLoopTimerInvalidate((__bridge CFRunLoopTimerRef)t);
    [st->timers removeAllObjects];
}

static void sable_link_invalidate(id self, SEL _cmd) {
    SableLinkState *st = sable_link_state(self);
    if (!st || st->invalid) return;
    st->invalid = YES;
    sable_link_stop_timers(st);
    // SwiftUI invalidates and replaces its link from inside that link's own
    // callback and can message it after dropping its last reference (a real
    // CADisplayLink is owned by CoreAnimation). Retired links are kept: they
    // hold no timers and no target, a few dozen bytes each. The target is
    // released after the callback has returned.
    static NSMutableSet *retired;
    if (!retired) retired = [NSMutableSet set];
    [retired addObject:self];
    id target = st->target;
    st->target = nil;
    st->scheduled = nil;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_main_queue(), ^{ (void)target; });
}

static void sable_link_remove(id self, SEL _cmd, NSRunLoop *rl, NSRunLoopMode mode) { sable_link_invalidate(self, _cmd); }
static BOOL sable_link_paused(id self, SEL _cmd) { return sable_link_state(self)->paused; }
static void sable_link_set_paused(id self, SEL _cmd, BOOL p) {
    // a paused link must not wake its run loop 60 times a second
    SableLinkState *st = sable_link_state(self);
    if (getenv("SABLE_AGENT_LOG_EVENTS")) sable_log([NSString stringWithFormat:@"display link %p paused=%d (on %@)", self, p, NSThread.currentThread.name]);
    if (st->paused == p) return;
    st->paused = p;
    CFAbsoluteTime next = p ? 1e30 : CFAbsoluteTimeGetCurrent() + st->duration;
    for (id t in st->timers) CFRunLoopTimerSetNextFireDate((__bridge CFRunLoopTimerRef)t, next);
}
static double sable_link_timestamp(id self, SEL _cmd) { return sable_link_state(self)->timestamp; }
static double sable_link_target_timestamp(id self, SEL _cmd) { return sable_link_state(self)->targetTimestamp; }
static double sable_link_duration(id self, SEL _cmd) { return sable_link_state(self)->duration; }
static void sable_link_ignore(id self, SEL _cmd, ...) {}
static id sable_link_nil(id self, SEL _cmd) { return nil; }
static Class sable_display_class;
// The placeholder display answers CADisplay's API itself (its instance has no
// render-server display behind it): the refresh rate and frame rates are the
// device's. BacklightServices encodes the display ID, connection seed and
// name in UIKit's motion-effect reference. Other values default to zero, NO
// or nil, by return type.
// CADisplay's "rates" are frame durations in seconds
static double sable_disp_rate(id self, SEL _cmd) { return 1.0 / env_double("SABLE_REFRESH_RATE", 60); }
static long sable_disp_one(id self, SEL _cmd) { return 1; }
static double sable_disp_scale(id self, SEL _cmd) { return env_double("SABLE_SCREEN_SCALE", 3); }
static unsigned long sable_disp_point_scale(id self, SEL _cmd) { return (unsigned long)env_double("SABLE_SCREEN_SCALE", 3); }
static long sable_disp_fps(id self, SEL _cmd) { return (long)env_double("SABLE_REFRESH_RATE", 60); }
static unsigned sable_disp_uint_one(id self, SEL _cmd) { return 1; }
static NSString *sable_disp_name(id self, SEL _cmd) { return sable_main_display_name; }
static long sable_disp_zero(id self, SEL _cmd, ...) { return 0; }
static double sable_disp_zero_d(id self, SEL _cmd, ...) { return 0; }
static id sable_disp_nil(id self, SEL _cmd, ...) { return nil; }
static void sable_disp_void(id self, SEL _cmd, ...) {}
static CGRect sable_disp_rect(id self, SEL _cmd, ...) { return CGRectZero; }
static CGSize sable_disp_size(id self, SEL _cmd, ...) { return CGSizeZero; }
static CGPoint sable_disp_point(id self, SEL _cmd, ...) { return CGPointZero; }
static CAFrameRateRange sable_disp_range(id self, SEL _cmd, ...) {
    float r = (float)env_double("SABLE_REFRESH_RATE", 60);
    return CAFrameRateRangeMake(r, r, r);
}
static void sable_display_answers(Class cls) {
    unsigned n = 0;
    Method *ms = class_copyMethodList(objc_getClass("CADisplay"), &n);
    for (unsigned i = 0; i < n; i++) {
        SEL sel = method_getName(ms[i]);
        const char *name = sel_getName(sel), *types = method_getTypeEncoding(ms[i]);
        if (!types || !strcmp(name, "dealloc") || !strncmp(name, ".cxx", 4)) continue;
        char ret[64];
        method_getReturnType(ms[i], ret, sizeof ret);
        IMP imp = NULL;
        if (!strcmp(name, "refreshRate") || !strcmp(name, "hardwareRefreshRate") || !strcmp(name, "heartbeatRate") ||
            !strcmp(name, "latency"))
            imp = (IMP)sable_disp_rate;
        else if (!strcmp(name, "minimumFrameDuration") || !strcmp(name, "isSupported")) imp = (IMP)sable_disp_one;
        else if (!strcmp(name, "maximumLogicalScale") || !strcmp(name, "minimumLogicalScale")) imp = (IMP)sable_disp_scale;
        else if (!strcmp(name, "pointScale")) imp = (IMP)sable_disp_point_scale;
        else if (strstr(name, "FramesPerSecond")) imp = (IMP)sable_disp_fps;
        else if (!strcmp(name, "displayId") || !strcmp(name, "connectionSeed")) imp = (IMP)sable_disp_uint_one;
        else if (!strcmp(name, "name")) imp = (IMP)sable_disp_name;
        else if (strchr("BcCsSiIlLqQ", ret[0]) && ret[1] == 0) imp = (IMP)sable_disp_zero;
        else if ((ret[0] == 'd' || ret[0] == 'f') && ret[1] == 0) imp = (IMP)sable_disp_zero_d;
        else if (ret[0] == '@' || ret[0] == '#' || ret[0] == '*' || ret[0] == '^') imp = (IMP)sable_disp_nil;
        else if (ret[0] == 'v') imp = (IMP)sable_disp_void;
        else if (!strncmp(ret, "{CGRect", 7)) imp = (IMP)sable_disp_rect;
        else if (!strncmp(ret, "{CGSize", 7)) imp = (IMP)sable_disp_size;
        else if (!strncmp(ret, "{CGPoint", 8)) imp = (IMP)sable_disp_point;
        else if (!strncmp(ret, "{CAFrameRateRange", 17)) imp = (IMP)sable_disp_range;
        else if (ret[0] == '{') sable_log([NSString stringWithFormat:@"placeholder display: no answer for -%s (%s)", name, ret]);
        if (imp) class_addMethod(cls, sel, imp, types);
    }
    free(ms);
}

static id sable_display_placeholder(void) {
    static id display;
    if (!display && sable_display_class) display = class_createInstance(sable_display_class, 0);
    return display;
}
static id sable_link_display(id self, SEL _cmd) {
    return sable_display_placeholder();
    static id display;
    // SwiftUI requires a display object; this one stands for the main display
    if (!display) display = class_createInstance(sable_display_class, 0);
    return display;
}
static long sable_link_zero(id self, SEL _cmd) { return 0; }
static long sable_link_one(id self, SEL _cmd) { return 1; }
static double sable_link_zero_d(id self, SEL _cmd) { return 0; }
static BOOL sable_link_active(id self, SEL _cmd) { SableLinkState *st = sable_link_state(self); return !st->paused && !st->invalid; }
static id sable_link_user_info(id self, SEL _cmd) { return objc_getAssociatedObject(self, &sable_link_class); }
static void sable_link_set_user_info(id self, SEL _cmd, id v) { objc_setAssociatedObject(self, &sable_link_class, v, OBJC_ASSOCIATION_RETAIN_NONATOMIC); }
static CAFrameRateRange sable_link_range(id self, SEL _cmd) { return CAFrameRateRangeDefault; }
static long sable_link_fps(id self, SEL _cmd) { return lround(1.0 / sable_link_state(self)->duration); }
static void sable_link_dealloc(id self, SEL _cmd) {
    {
        // scoped: the state goes away with the associated objects below
        SableLinkState *st = sable_link_state(self);
        if (st) sable_link_stop_timers(st);
    }
    // skip CADisplayLink's dealloc: there is no render-server link behind this one
    ((void (*)(id, SEL))class_getMethodImplementation(objc_getClass("NSObject"), sel_registerName("dealloc")))(self, _cmd);
}

static id sable_screen_link_imp(id self, SEL _cmd, id target, SEL sel) { return sable_link_create(target, sel); }
static id sable_class_link_imp(id self, SEL _cmd, id target, SEL sel) { return sable_link_create(target, sel); }

// No dictation service runs under Sable. AssistantServices still reports a
// dictation "availability change" again and again once a text field has
// focus, and UIKit answers each one by rebuilding the keyboard dock (probing
// the app bundle for its glyph images): thousands of times a second, which
// held the main thread for seconds after typing and kept a CPU busy. The
// availability never changes here, so UIKit is not told.
static void sable_no_dictation_churn(void) {
    SEL sel = sel_registerName("dictationConnnectionDidChangeAvailability:"); // sic, UIKit's spelling
    Method m = class_getInstanceMethod(objc_getClass("UIDictationController"), sel);
    if (m) method_setImplementation(m, imp_implementationWithBlock(^(id me, id connection) {}));
}

// --- Liquid Glass on the software renderer ---
// QuartzCore's CPU backend (CA::OGL::SWContext) lacks the texture functions
// of glass: a layer whose filter it cannot run is left out, so the tab bar's
// icons and labels (vibrantColorMatrix), its glass platter (a backdrop with
// glassBackground over SDF shapes) and the selection lens did not appear, and
// its backdrop sampling came out sheared. Without a GPU, Sable draws what
// those layers stand for, from the same layer tree:
//  - vibrantColorMatrix becomes a colorMatrix with the same matrix, under the
//    same name, so UIKit's later "filters.vibrantColorMatrix..." updates land;
//  - SDF layers (shapes for the glass shaders) are not drawn;
//  - a backdrop is not sampled: a material backdrop (blur and color matrix)
//    becomes a flat fill, its color matrix applied to white (a light-mode
//    backdrop), and a glass backdrop draws nothing itself;
//  - each glass shape (an SDF element that match-animates another layer, such
//    as the tab bar platter) gives that layer a light fill, a hairline border
//    and a soft shadow, as the glass shows on a white background.
// The colors are the Simulator's own tab bar over white (iOS 27.2).
static BOOL sable_glass_off;
static id sable_color_matrix_like(id vibrant) {
    id m = MSG(id, id)((id)objc_getClass("CAFilter"), sel_registerName("filterWithType:"), @"colorMatrix");
    MSG(void, id)(m, sel_registerName("setName:"), [vibrant valueForKey:@"name"]);
    id v = [vibrant valueForKey:@"inputColorMatrix"];
    if (v) [m setValue:v forKey:@"inputColorMatrix"];
    return m;
}
static NSArray *sable_soft_filters(NSArray *fs) {
    if (!fs.count) return fs;
    NSMutableArray *out = nil;
    for (NSUInteger i = 0; i < fs.count; i++) {
        id f = fs[i];
        if ([f respondsToSelector:sel_registerName("type")] && [[f valueForKey:@"type"] isEqual:@"vibrantColorMatrix"]) {
            if (!out) out = [fs mutableCopy];
            out[i] = sable_color_matrix_like(f);
        }
    }
    return out ?: fs;
}
// a color matrix (CAColorMatrix: 4 rows of 5 floats) applied to opaque white
static CGColorRef sable_matrix_on_white(id value) {
    float m[20] = {1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0};
    if ([value isKindOfClass:NSData.class] && [value length] >= sizeof m) [value getBytes:m length:sizeof m];
    else if ([value isKindOfClass:NSValue.class]) [value getValue:m size:sizeof m];
    CGFloat c[4];
    for (int r = 0; r < 4; r++) c[r] = fmin(1, fmax(0, m[r * 5] + m[r * 5 + 1] + m[r * 5 + 2] + m[r * 5 + 3] + m[r * 5 + 4]));
    CGColorSpaceRef srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGColorRef col = CGColorCreate(srgb, c);
    CGColorSpaceRelease(srgb);
    return col;
}
// A standalone glass shape (a floating glass button: a glass backdrop over one
// SDF element of its own size, not match-animated to another layer, unlike
// the tab bar's platter) gets the same fill, border and shadow on the
// backdrop itself. Checked once the backdrop's filters and the element's
// radius are both set (after the transaction that builds them).
static void sable_glass_shape(CALayer *shape);
static const char sable_glass_key = 0;
static void sable_glass_elements(CALayer *l, int depth, NSMutableArray *out) {
    for (CALayer *c in l.sublayers) {
        if ([c isKindOfClass:objc_getClass("CASDFElementLayer")]) [out addObject:c];
        else if (depth < 3) sable_glass_elements(c, depth + 1, out);
    }
}
static void sable_glass_check_backdrop(CALayer *backdrop) {
    if (!backdrop || !objc_getAssociatedObject(backdrop, &sable_glass_key)) return;
    NSMutableArray *els = [NSMutableArray array];
    sable_glass_elements(backdrop, 0, els);
    if (els.count != 1) return;
    CALayer *e = els[0];
    if ([e animationForKey:@"match-bounds"]) return; // a shape drawn on its source layer
    CGSize b = backdrop.bounds.size, s = e.bounds.size;
    if (s.width <= 0 || fabs(s.width - b.width) > 1 || fabs(s.height - b.height) > 1) return;
    sable_glass_shape(backdrop);
    if (e.cornerRadius > 0) backdrop.cornerRadius = MIN(e.cornerRadius, MIN(b.width, b.height) / 2);
}
static void sable_glass_check_later(CALayer *l) {
    __weak CALayer *w = l;
    dispatch_async(dispatch_get_main_queue(), ^{
        CALayer *x = w;
        // the backdrop itself, or the backdrop an element sits in
        for (int i = 0; x && i < 4; i++, x = x.superlayer)
            if (objc_getAssociatedObject(x, &sable_glass_key)) {
                sable_glass_check_backdrop(x);
                return;
            }
    });
}
static void sable_backdrop_filters(CALayer *l, NSArray *fs) {
    BOOL glass = NO;
    id matrix = nil;
    for (id f in fs) {
        NSString *t = [f valueForKey:@"type"];
        if ([t hasPrefix:@"glass"]) glass = YES;
        if ([t isEqual:@"colorMatrix"] || [t isEqual:@"vibrantColorMatrix"]) matrix = [f valueForKey:@"inputColorMatrix"];
    }
    if ([l respondsToSelector:sel_registerName("setEnabled:")]) MSG(void, BOOL)(l, sel_registerName("setEnabled:"), NO);
    if (glass) {
        objc_setAssociatedObject(l, &sable_glass_key, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        sable_glass_check_later(l);
    }
    if (!glass && matrix) {
        CGColorRef c = sable_matrix_on_white(matrix);
        l.backgroundColor = c;
        CGColorRelease(c);
    }
}
static void sable_glass_shape(CALayer *shape) {
    if (!shape || shape.bounds.size.height <= 0) return;
    CGFloat w = shape.bounds.size.width, h = shape.bounds.size.height;
    shape.backgroundColor = [UIColor colorWithWhite:252 / 255.0 alpha:1].CGColor;
    // the layer's own corners (an alert's 34 points) where it has them; a
    // capsule where it has none (the tab bar platter)
    if (shape.cornerRadius <= 0) shape.cornerRadius = MIN(w, h) / 2;
    shape.cornerCurve = kCACornerCurveContinuous;
    shape.borderWidth = 2 / sable_device().scale;
    shape.borderColor = [UIColor colorWithWhite:0 alpha:0.09].CGColor;
    shape.shadowColor = UIColor.blackColor.CGColor;
    shape.shadowOpacity = 0.06;
    shape.shadowRadius = 8;
    shape.shadowOffset = CGSizeMake(0, 2);
}
// Glass shapes SwiftUI and UIKit draw as SDF elements with their own frames
// (a search field, a floating button): the SDF layer holding them is not
// drawn, so each gets a companion layer behind it in the backdrop that hosts
// the glass, with the element's frame and corners and the same glass look.
// Synced before every render (a few elements per screen).
static NSHashTable *sable_sdf_elements;
static const char sable_companion_key = 0;
static id (*sable_element_init_orig)(id, SEL);
static id sable_element_init(__attribute__((ns_consumed)) id self, SEL _cmd) __attribute__((ns_returns_retained));
static id sable_element_init(__attribute__((ns_consumed)) id self, SEL _cmd) {
    id r = sable_element_init_orig(self, _cmd);
    if (r) @synchronized(sable_sdf_elements) { [sable_sdf_elements addObject:r]; }
    return r;
}
static void sable_glass_sync(void) {
    if (sable_glass_off || !sable_sdf_elements) return;
    NSArray *elements;
    @synchronized(sable_sdf_elements) { elements = sable_sdf_elements.allObjects; }
    if (!elements.count) return;
    Class backdrop = objc_getClass("CABackdropLayer");
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    for (CALayer *e in elements) {
        CALayer *companion = objc_getAssociatedObject(e, &sable_companion_key);
        CALayer *host = nil;
        for (CALayer *l = e.superlayer; l; l = l.superlayer)
            if ([l isKindOfClass:backdrop]) { host = l; break; }
        BOOL matched = [e animationForKey:@"match-bounds"] != nil;
        CGRect r = host ? [e convertRect:e.bounds toLayer:host] : CGRectNull;
        if (!host || matched || CGRectIsEmpty(r) || e.hidden || e.opacity <= 0) {
            if (companion) companion.hidden = YES;
            continue;
        }
        if (!companion || companion.superlayer != host) {
            [companion removeFromSuperlayer];
            companion = [CALayer layer];
            objc_setAssociatedObject(e, &sable_companion_key, companion, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
            [host insertSublayer:companion atIndex:0];
        }
        companion.hidden = NO;
        companion.frame = r;
        companion.cornerRadius = e.cornerRadius;
        sable_glass_shape(companion);
    }
    [CATransaction commit];
}

static void sable_glass_fallback(void) {
    if (getenv("SABLE_VDISPLAY") || getenv("SABLE_GLASS_OFF")) { sable_glass_off = YES; return; }
    sable_sdf_elements = [NSHashTable weakObjectsHashTable];
    {
        Class element = objc_getClass("CASDFElementLayer");
        Method in = element ? class_getInstanceMethod(element, @selector(init)) : NULL;
        if (in) {
            sable_element_init_orig = (id (*)(id, SEL))method_getImplementation(in);
            class_addMethod(element, @selector(init), (IMP)sable_element_init, method_getTypeEncoding(in)) ||
                (method_setImplementation(class_getInstanceMethod(element, @selector(init)), (IMP)sable_element_init), YES);
        }
    }
    // filters on any layer
    Method m = class_getInstanceMethod(CALayer.class, @selector(setFilters:));
    __block void (*set_filters)(id, SEL, NSArray *) = (void (*)(id, SEL, NSArray *))method_getImplementation(m);
    Class backdrop = objc_getClass("CABackdropLayer");
    method_setImplementation(m, imp_implementationWithBlock(^(CALayer *me, NSArray *fs) {
        if (backdrop && [me isKindOfClass:backdrop]) {
            sable_backdrop_filters(me, fs);
            set_filters(me, @selector(setFilters:), nil);
            return;
        }
        set_filters(me, @selector(setFilters:), sable_soft_filters(fs));
    }));
    // SDF shapes are inputs of the glass shaders, not drawn themselves
    Class sdf = objc_getClass("CASDFLayer");
    if (sdf) {
        Method h = class_getInstanceMethod(sdf, @selector(setHidden:));
        __block void (*set_hidden)(id, SEL, BOOL) = (void (*)(id, SEL, BOOL))method_getImplementation(h);
        class_addMethod(sdf, @selector(setHidden:), imp_implementationWithBlock(^(id me, BOOL hide) {
            set_hidden(me, @selector(setHidden:), YES);
        }), method_getTypeEncoding(h));
        Method in = class_getInstanceMethod(sdf, @selector(init));
        __block id (*init_imp)(id, SEL) = (id (*)(id, SEL))method_getImplementation(in);
        class_addMethod(sdf, @selector(init), imp_implementationWithBlock(^id(id me) {
            id r = init_imp(me, @selector(init));
            set_hidden(r, @selector(setHidden:), YES);
            return r;
        }), method_getTypeEncoding(in));
    }
    // glass shapes: an SDF element matching another layer's bounds
    Class element = objc_getClass("CASDFElementLayer");
    if (element) {
        Method a = class_getInstanceMethod(CALayer.class, @selector(addAnimation:forKey:));
        __block void (*add)(id, SEL, id, NSString *) = (void (*)(id, SEL, id, NSString *))method_getImplementation(a);
        class_addMethod(element, @selector(addAnimation:forKey:), imp_implementationWithBlock(^(CALayer *me, CAAnimation *anim, NSString *key) {
            add(me, @selector(addAnimation:forKey:), anim, key);
            if ([key isEqual:@"match-bounds"] && [anim respondsToSelector:sel_registerName("sourceLayer")])
                sable_glass_shape([(id)anim valueForKey:@"sourceLayer"]);
        }), method_getTypeEncoding(a));
        Method r = class_getInstanceMethod(CALayer.class, @selector(setCornerRadius:));
        __block void (*set_radius)(id, SEL, CGFloat) = (void (*)(id, SEL, CGFloat))method_getImplementation(r);
        class_addMethod(element, @selector(setCornerRadius:), imp_implementationWithBlock(^(CALayer *me, CGFloat radius) {
            set_radius(me, @selector(setCornerRadius:), radius);
            sable_glass_check_later(me);
        }), method_getTypeEncoding(r));
    }
}

// SABLE_AGENT_TRACE_UPDATE_TIME=1 (debugging): log UIKit's update-cycle model time
static void sable_trace_update_time(void) {
    if (!getenv("SABLE_AGENT_TRACE_UPDATE_TIME")) return;
    double (*model)(void) = dlsym(RTLD_DEFAULT, "_UIUpdateModelMediaTime");
    void *cur = dlsym(RTLD_DEFAULT, "_UIUpdateCurrentTiming");
    sable_log([NSString stringWithFormat:@"update time: model fn %p, current timing fn %p", model, cur]);
    if (!model) return;
    dispatch_source_t t = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
    dispatch_source_set_timer(t, DISPATCH_TIME_NOW, NSEC_PER_SEC / 2, 0);
    dispatch_source_set_event_handler(t, ^{
        sable_log([NSString stringWithFormat:@"update time: model %.3f now %.3f", model(), CACurrentMediaTime()]);
    });
    dispatch_resume(t);
    static id keep;
    keep = t;
}

// SABLE_AGENT_COUNT=sym,sym,... (debugging): count calls of C functions in the
// guest (local symbols too), by patching each entry with a branch to a
// trampoline that counts, runs the four displaced instructions and returns.
// A thread logs the counts every second. Only for functions whose first four
// instructions do not depend on their address.
#include <sys/mman.h>
static long sable_counts[16][4]; // count, last x0, last x1
static const char *sable_count_names[16];
static int sable_ncounts;
static BOOL sable_position_independent(uint32_t w) {
    if ((w & 0x1f000000) == 0x10000000) return NO;  // adr, adrp
    if ((w & 0x7c000000) == 0x14000000) return NO;  // b, bl
    if ((w & 0x7e000000) == 0x34000000) return NO;  // cbz, cbnz
    if ((w & 0x7e000000) == 0x36000000) return NO;  // tbz, tbnz
    if ((w & 0xff000010) == 0x54000000) return NO;  // b.cond
    if ((w & 0x3b000000) == 0x18000000) return NO;  // ldr (literal)
    if ((w & 0xfffffc1f) == 0xd65f0000) return NO;  // ret
    return YES;
}
static void sable_count_install(void) {
    const char *list = getenv("SABLE_AGENT_COUNT");
    if (!list) return;
    NSArray *names = [@(list) componentsSeparatedByString:@","];
    uint32_t *tramps = mmap(NULL, 0x4000, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    int t = 0;
    for (NSString *name0 in names) {
        NSString *name = name0;
        if (sable_ncounts >= 16) break;
        // "label=0xADDR" for local symbols (the simulator's shared cache sits at its unslid address)
        NSArray *kv = [name componentsSeparatedByString:@"="];
        uint32_t *f = kv.count == 2 ? (uint32_t *)strtoull([kv[1] UTF8String], NULL, 16) : dlsym(RTLD_DEFAULT, name.UTF8String);
        if (kv.count == 2) name = kv[0];
        if (!f) { sable_log([NSString stringWithFormat:@"count: no symbol %@", name]); continue; }
        BOOL ok = YES;
        for (int i = 0; i < 4; i++) ok = ok && sable_position_independent(f[i]);
        if (!ok) { sable_log([NSString stringWithFormat:@"count: %@ starts with address-dependent code, skipped", name]); continue; }
        int k = sable_ncounts++;
        sable_count_names[k] = strdup(name.UTF8String);
        uint32_t *tr = tramps + t * 32;
        t++;
        int i = 0;
        tr[i++] = 0xa9bf07e0;            // stp x0, x1, [sp, #-16]!
        tr[i++] = 0x58000000 | (10 << 5) | 0; // ldr x0, lit_counter (patched below)
        tr[i++] = 0xf9400001;            // ldr x1, [x0]
        tr[i++] = 0x91000421;            // add x1, x1, #1
        tr[i++] = 0xf9000001;            // str x1, [x0]
        tr[i++] = 0xf94003e1;            // ldr x1, [sp]       (the call's x0)
        tr[i++] = 0xf9000401;            // str x1, [x0, #8]
        tr[i++] = 0xf94007e1;            // ldr x1, [sp, #8]   (the call's x1)
        tr[i++] = 0xf9000801;            // str x1, [x0, #16]
        tr[i++] = 0xa8c107e0;            // ldp x0, x1, [sp], #16
        for (int j = 0; j < 4; j++) tr[i++] = f[j];
        int ldr_back = i;
        tr[i++] = 0x58000000 | (0 << 5) | 16; // ldr x16, lit_back (patched below)
        tr[i++] = 0xd61f0200;            // br x16
        int lit_counter = i; *(uint64_t *)&tr[i] = (uint64_t)&sable_counts[k][0]; i += 2;
        int lit_back = i; *(uint64_t *)&tr[i] = (uint64_t)(f + 4); i += 2;
        tr[1] = 0x58000000 | (uint32_t)(((lit_counter - 1)) << 5) | 0;
        tr[ldr_back] = 0x58000000 | (uint32_t)(((lit_back - ldr_back)) << 5) | 16;
        // the patch at the entry: ldr x16, #8; br x16; .quad trampoline
        uintptr_t page = (uintptr_t)f & ~0x3fffUL;
        size_t len = ((uintptr_t)(f + 4) - page + 0x3fff) & ~0x3fffUL;
        if (mprotect((void *)page, len, PROT_READ | PROT_WRITE) != 0) { sable_log([NSString stringWithFormat:@"count: mprotect failed for %@", name]); continue; }
        f[0] = 0x58000050;  // ldr x16, #8
        f[1] = 0xd61f0200;  // br x16
        *(uint64_t *)&f[2] = (uint64_t)tr;
        mprotect((void *)page, len, PROT_READ | PROT_EXEC);
        __builtin___clear_cache((char *)f, (char *)(f + 4));
        sable_log([NSString stringWithFormat:@"count: hooked %@ at %p", name, f]);
    }
    mprotect(tramps, 0x4000, PROT_READ | PROT_EXEC);
    __builtin___clear_cache((char *)tramps, (char *)tramps + 0x4000);
    if (!sable_ncounts) return;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        long last[16] = {0};
        for (;;) {
            sleep(1);
            NSMutableString *m = [NSMutableString stringWithFormat:@"count: now=%#llx", mach_absolute_time()];
            for (int k = 0; k < sable_ncounts; k++) {
                long c = sable_counts[k][0];
                [m appendFormat:@" %s=%ld(+%ld)[%#lx,%#lx]", sable_count_names[k], c, c - last[k], sable_counts[k][1], sable_counts[k][2]];
                last[k] = c;
            }
            sable_log(m);
        }
    });
}

// The Simulator's locale: a new device is en_US with en-US first (Sable
// writes those global preferences, darwin/loader.rs). CoreFoundation under
// Sable settled the locale before it read them (en_001: weeks start on
// Monday, other number and date formats), so the agent puts them in the
// argument domain, as Xcode's App Region and App Language options do, unless
// the app was launched with its own (-AppleLocale ...). SABLE_LOCALE names
// another locale.
static void sable_locale(void) {
    NSUserDefaults *d = NSUserDefaults.standardUserDefaults;
    NSMutableDictionary *args = [[d volatileDomainForName:NSArgumentDomain] mutableCopy] ?: [NSMutableDictionary dictionary];
    const char *env = getenv("SABLE_LOCALE");
    NSString *locale = env && *env ? @(env) : @"en_US";
    if (!args[@"AppleLocale"]) args[@"AppleLocale"] = locale;
    if (!args[@"AppleLanguages"]) args[@"AppleLanguages"] = @[ [locale stringByReplacingOccurrencesOfString:@"_" withString:@"-"] ];
    [d setVolatileDomain:args forName:NSArgumentDomain];
}

// SABLE_AGENT_LOG_METHODS="Class:sel,+Class:sel,..." (debugging): log calls of
// Objective-C methods that take and return pointer-sized values, with their
// first argument and the caller. Retries for classes loaded later.
static void sable_log_methods(void) {
    const char *list = getenv("SABLE_AGENT_LOG_METHODS");
    if (!list) return;
    static NSMutableSet *done;
    if (!done) done = [NSMutableSet set];
    int pending = 0;
    for (NSString *item in [@(list) componentsSeparatedByString:@","]) {
        if ([done containsObject:item]) continue;
        BOOL meta = [item hasPrefix:@"+"];
        NSArray *kv = [[item stringByReplacingOccurrencesOfString:@"+" withString:@""] componentsSeparatedByString:@":"];
        if (kv.count < 2) continue;
        Class c = NSClassFromString(kv[0]);
        NSString *selname = [[kv subarrayWithRange:NSMakeRange(1, kv.count - 1)] componentsJoinedByString:@":"];
        SEL sel = NSSelectorFromString(selname);
        Method m = c ? (meta ? class_getClassMethod(c, sel) : class_getInstanceMethod(c, sel)) : NULL;
        if (!m) { pending++; continue; }
        [done addObject:item];
        __block void *(*orig)(id, SEL, void *, void *, void *, void *) = (void *(*)(id, SEL, void *, void *, void *, void *))method_getImplementation(m);
        NSString *label = item;
        method_setImplementation(m, imp_implementationWithBlock(^void *(id me, void *a, void *b, void *c2, void *d) {
            void *ret = __builtin_return_address(0);
            Dl_info info;
            NSString *caller = ret && dladdr(ret, &info) && info.dli_sname ? @(info.dli_sname) : [NSString stringWithFormat:@"%p", ret];
            sable_log([NSString stringWithFormat:@"method %@ on %@ arg %p from %@", label, [me class], a, caller]);
            return orig(me, sel, a, b, c2, d);
        }));
        sable_log([NSString stringWithFormat:@"method: logging %@", label]);
    }
    if (pending) {
        static int tries;
        if (tries++ < 60) dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC / 2), dispatch_get_main_queue(), ^{ sable_log_methods(); });
    }
}

// SABLE_AGENT_DLOPEN=path (experiment): dlopen an image at startup and report
static void sable_dlopen_experiment(void) {
    const char *p = getenv("SABLE_AGENT_DLOPEN");
    if (!p) return;
    double t0 = CACurrentMediaTime();
    struct timespec c0, c1;
    clock_gettime(CLOCK_THREAD_CPUTIME_ID, &c0);
    void *h = dlopen(p, RTLD_NOW);
    clock_gettime(CLOCK_THREAD_CPUTIME_ID, &c1);
    sable_log([NSString stringWithFormat:@"dlopen %s -> %p %s in %.0f ms (cpu %.0f ms); class %@", p, h, h ? "" : dlerror(), (CACurrentMediaTime() - t0) * 1000,
                                         ((c1.tv_sec - c0.tv_sec) * 1e9 + (c1.tv_nsec - c0.tv_nsec)) / 1e6,
                                         NSClassFromString(@"_UIColorPickerContentViewController")]);
    // SABLE_AGENT_DUMP_CLASSES=A,B,@Proto: methods, properties and ivars (debugging)
    const char *list = getenv("SABLE_AGENT_DUMP_CLASSES");
    for (NSString *n in list ? [@(list) componentsSeparatedByString:@","] : @[]) {
        NSMutableString *out = [NSMutableString stringWithFormat:@"class %@:", n];
        if ([n hasPrefix:@"@"]) {
            Protocol *pr = NSProtocolFromString([n substringFromIndex:1]);
            for (int req = 0; req < 2 && pr; req++)
                for (int inst = 0; inst < 2; inst++) {
                    unsigned k = 0;
                    struct objc_method_description *d = protocol_copyMethodDescriptionList(pr, req, inst, &k);
                    for (unsigned i = 0; i < k; i++) [out appendFormat:@"\n  %s%s %s %s", req ? "req " : "opt ", inst ? "-" : "+", sel_getName(d[i].name), d[i].types];
                    free(d);
                }
        } else {
            Class c = NSClassFromString(n);
            [out appendFormat:@" super %@", class_getSuperclass(c)];
            for (int meta = 0; meta < 2 && c; meta++) {
                unsigned k = 0;
                Method *ms = class_copyMethodList(meta ? object_getClass(c) : c, &k);
                for (unsigned i = 0; i < k; i++) [out appendFormat:@"\n  %s%s %s", meta ? "+" : "-", sel_getName(method_getName(ms[i])), method_getTypeEncoding(ms[i])];
                free(ms);
            }
            unsigned k = 0;
            Ivar *iv = c ? class_copyIvarList(c, &k) : NULL;
            for (unsigned i = 0; i < k; i++) [out appendFormat:@"\n  ivar %s %s", ivar_getName(iv[i]), ivar_getTypeEncoding(iv[i])];
            free(iv);
            Protocol *__unsafe_unretained *ps = c ? class_copyProtocolList(c, &k) : NULL;
            for (unsigned i = 0; i < k; i++) [out appendFormat:@"\n  conforms %s", protocol_getName(ps[i])];
            free(ps);
        }
        sable_log(out);
    }
}

// --- View services, in process ---
// System view services (the color picker, the share sheet) are apps of their
// own on a device; UIKit hosts their scene in the app (scene hosting) and the
// app never sees their process. Sable has no second process for them yet:
// a service host loads the service's executable into the app (Sable presents
// it to dyld as a bundle, darwin/mem.rs) and puts the service's own view
// controller where UIKit would show the remote scene, wired to the same
// delegate protocol, so what the app observes (delegate callbacks, results,
// dismissal) is the same. One host per service, behind this table, so an
// out-of-process host can replace one later. Services that must stay out of
// process (the photo and document pickers: the app may only see what the
// user picked) are refused with a clear not_supported log line instead.
static BOOL sable_service_load(const char *executable) {
    static NSMutableDictionary *loaded;
    if (!loaded) loaded = [NSMutableDictionary dictionary];
    NSString *k = @(executable);
    if (loaded[k]) return [loaded[k] boolValue];
    const char *root = getenv("DYLD_ROOT_PATH");
    // Frameworks the service soft-links (dlopen on first use) are loaded
    // first: once the service image (outside the shared cache) is loaded,
    // each later dlopen walks its dependency graph, and the color picker's
    // cells soft-link AccessibilityUIUtilities while laying out.
    dlopen("/System/Library/PrivateFrameworks/AccessibilityUIUtilities.framework/AccessibilityUIUtilities", RTLD_NOW);
    NSString *path = [NSString stringWithFormat:@"%s%s", root ? root : "", executable];
    void *h = dlopen(path.UTF8String, RTLD_NOW);
    Dl_info info = {0};
    void *sym = h ? dlsym(h, "_mh_execute_header") : NULL;
    if (sym) dladdr(sym, &info);
    sable_log([NSString stringWithFormat:@"service host: loaded %@ in process: %s (image at %p)", path, h ? "yes" : dlerror(), info.dli_fbase ?: sym]);
    loaded[k] = @(h != NULL);
    return h != NULL;
}

// The color picker (UIColorPickerViewController): its hosting impl
// (_UIColorPickerSceneHostingImpl) gets the service's
// _UIColorPickerContentViewController as the picker's child, with the impl
// as its _UIColorPickerViewProvidingDelegate (as the remote scene's actions
// arrive there on a device).
static const char sable_cp_content_key = 0;
static void sable_cp_set_color(id impl, SEL _cmd, UIColor *color);
static void sable_cp_set_configuration(id impl, SEL _cmd, id configuration);
static id sable_cp_content(id impl) { return objc_getAssociatedObject(impl, &sable_cp_content_key); }
static void sable_cp_setup(id impl, SEL _cmd) {
    UIViewController *picker = MSG(id)(impl, sel_registerName("delegateColorPickerViewController"));
    // the service scene's root view controller: a navigation controller
    // around the picker (title, close and eyedropper buttons, the content)
    Class cls = sable_service_load("/Applications/ColorPickerUIService.app/ColorPickerUIService")
                    ? NSClassFromString(@"_UIColorPickerUIServiceViewController")
                    : Nil;
    if (!cls || !picker) {
        sable_log(@"service host: color picker not available in process");
        return;
    }
    UIViewController *content = [[cls alloc] init];
    [content loadViewIfNeeded];
    id container = nil;
    @try { container = [content valueForKey:@"_containerViewController"]; } @catch (id e) {}
    if (!container || ![container respondsToSelector:sel_registerName("_setDelegate:")]) {
        sable_log(@"service host: color picker: no container to wire");
        return;
    }
    // what the service sends its host (selection, finish) reaches UIKit's
    // hosting impl directly, as the remote scene's actions do on a device
    MSG(void, id)(container, sel_registerName("_setDelegate:"), impl);
    objc_setAssociatedObject(impl, &sable_cp_content_key, content, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    MSG(void, id)(picker, sel_registerName("_setChildViewController:"), content);
    // what -clientIsReady sends the service once its scene connects: the
    // configuration and the color selected now
    id configuration = MSG(id)(picker, sel_registerName("_remoteConfiguration"));
    if (configuration) sable_cp_set_configuration(impl, NULL, configuration);
    sable_cp_set_color(impl, NULL, MSG(id)(picker, sel_registerName("_selectedColor")));
    // and again once the sheet is on screen: the service's view applies the
    // selection after it appears (a remote scene connects after that too)
    __weak id weak_impl = impl;
    __weak UIViewController *weak_picker = picker;
    for (int i = 1; i <= 2; i++)
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, i * 300 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
            if (weak_impl && weak_picker) sable_cp_set_color(weak_impl, NULL, MSG(id)(weak_picker, sel_registerName("_selectedColor")));
        });
    sable_log(@"service host: color picker in process");
}
static void sable_cp_set_color(id impl, SEL _cmd, UIColor *color) {
    id content = sable_cp_content(impl);
    if (getenv("SABLE_AGENT_LOG_SERVICES")) sable_log([NSString stringWithFormat:@"service host: color picker: selected color %@ (content %p)", color, content]);
    if (!content || !color) return;
    // on a device the color crosses to the service process encoded: a
    // concrete color, not a dynamic (catalog) one
    color = [UIColor colorWithCGColor:color.CGColor];
    CGColorSpaceRef space = CGColorGetColorSpace(color.CGColor);
    NSString *name = space ? (__bridge NSString *)CGColorSpaceGetName(space) : nil;
    MSG(void, id, id)(content, sel_registerName("_setSelectedColor:colorSpace:"), color, name);
}
static void sable_cp_set_configuration(id impl, SEL _cmd, id configuration) {
    id content = sable_cp_content(impl);
    if (content && configuration) MSG(void, id)(content, sel_registerName("_setConfiguration:"), configuration);
}
static void sable_cp_dismiss_eyedropper(id impl, SEL _cmd, BOOL animated) {
    id content = sable_cp_content(impl);
    if (content) MSG(void, BOOL)(content, sel_registerName("dismissEyedropper:"), animated);
}
static id sable_cp_remote_sheet(id impl, SEL _cmd) { return nil; }
// On a device the service sends the start and end of a selection across
// processes. In process they can reach UIKit's color queue in the same
// display update. Deliver those boundaries before another selection or
// dismissal can replace the queue's last value. UIKit still coalesces moves.
static const char sable_cp_tracking_key = 0;
static void (*sable_cp_original_pick)(id, SEL, id, id, BOOL);
static void sable_cp_pick(id impl, SEL cmd, id color, id space, BOOL changing) {
    BOOL began = changing && !objc_getAssociatedObject(impl, &sable_cp_tracking_key);
    objc_setAssociatedObject(impl, &sable_cp_tracking_key, changing ? @YES : nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    sable_cp_original_pick(impl, cmd, color, space, changing);
    if (began || !changing) {
        UIColorPickerViewController *picker = MSG(id)(impl, sel_registerName("delegateColorPickerViewController"));
        // A color well already shows the starting color. Its first queued
        // value coalesces with the touch, so it sends valueChanged only for
        // the chosen swatch.
        if (began && [picker.delegate isKindOfClass:UIColorWell.class]) return;
        SEL getQueue = sel_registerName("colorQueue");
        id queue = [picker respondsToSelector:getQueue] ? MSG(id)(picker, getQueue) : nil;
        SEL fire = sel_registerName("_updateLinkFired");
        if ([queue respondsToSelector:fire]) MSG(void)(queue, fire);
    }
}
static void sable_cp_install(void) {
    Class impl = objc_getClass("_UIColorPickerSceneHostingImpl");
    SEL selected = sel_registerName("_pickerDidSelectColor:colorSpace:isVolatile:");
    Method pick = class_getInstanceMethod(impl, selected);
    if (pick) sable_cp_original_pick = (void *)method_setImplementation(pick, (IMP)sable_cp_pick);
    struct { const char *sel; IMP imp; } m[] = {
        {"setupRemoteHosting", (IMP)sable_cp_setup},
        {"setRemoteSelectedColor:", (IMP)sable_cp_set_color},
        {"setRemoteConfiguration:", (IMP)sable_cp_set_configuration},
        {"dismissEyedropper:", (IMP)sable_cp_dismiss_eyedropper},
        {"_remoteSheet", (IMP)sable_cp_remote_sheet},
    };
    for (size_t i = 0; i < sizeof m / sizeof m[0]; i++) {
        Method x = impl ? class_getInstanceMethod(impl, sel_registerName(m[i].sel)) : NULL;
        if (x) method_setImplementation(x, m[i].imp);
        else sable_log([NSString stringWithFormat:@"service host: color picker: no -%s", m[i].sel]);
    }
}

// ShareSheet already has a local content controller. Ask the session to
// use it when UIKit builds the presentation context.
static BOOL sable_bool_no(id self, SEL _cmd);
// The local view model consumes the same action proxies that sharingd
// normally returns. Keep UIKit's activity matching and execution paths.
static void sable_share_update(id interactor, SEL _cmd) {
    id session = MSG(id)(interactor, sel_registerName("session"));
    id manager = MSG(id)(session, sel_registerName("activitiesManager"));
    id context = MSG(id)(session, sel_registerName("_createActivityMatchingContext"));
    MSG(void, id)(manager, sel_registerName("updateActivitiesWithContext:"), context);
    NSMutableArray *actions = [NSMutableArray array], *shares = [NSMutableArray array];
    for (UIActivity *activity in MSG(id)(manager, sel_registerName("orderedActivities"))) {
        // AirDrop requires the system transfer service and a destination.
        if ([activity.activityType isEqualToString:UIActivityTypeAirDrop]) continue;
        id proxy = MSG(id, id)([objc_getClass("_UIHostActivityProxy") alloc],
                               sel_registerName("initWithActivity:"), activity);
        if (!proxy) continue;
        id title = MSG(id, id)([objc_getClass("SFProxyText") alloc], sel_registerName("initWithText:"), activity.activityTitle);
        MSG(void, id)(proxy, sel_registerName("setActivityTitle:"), title);
        NSMutableArray *group = [[activity class] activityCategory] == UIActivityCategoryShare ? shares : actions;
        [group addObject:proxy];
    }
    id config = [objc_getClass("UISDShareSheetSessionConfiguration") new];
    MSG(void, id)(config, sel_registerName("setActionProxies:"), actions);
    MSG(void, id)(config, sel_registerName("setShareProxies:"), shares);
    MSG(void, id)(config, sel_registerName("setPeopleProxies:"), @[]);
    MSG(void, id)(session, sel_registerName("setConfiguration:"), config);
    sable_log([NSString stringWithFormat:@"service host: share sheet, %lu actions, %lu shares", (unsigned long)actions.count, (unsigned long)shares.count]);
}
static void sable_share_perform(id interactor, SEL _cmd, id identifier) {
    id session = MSG(id)(interactor, sel_registerName("session"));
    id manager = MSG(id)(session, sel_registerName("activitiesManager"));
    id activity = MSG(id, id)(manager, sel_registerName("activityForIdentifier:"), identifier);
    if (activity) MSG(void, id)(interactor, sel_registerName("performActivity:"), activity);
}
// UIKit's Copy activity reports success even if its pasteboard connection
// failed. Until each phone has a working pasteboard, finish the real
// activity through UIKit's failure path, preserving its completion handler.
static void sable_share_copy(id activity, SEL cmd) {
    sable_call(6, 3, 0, 0, 0);
    NSError *error = [NSError errorWithDomain:@"SableViewServiceError" code:3
        userInfo:@{NSLocalizedDescriptionKey: @"not_supported: Copy requires this phone's pasteboard service"}];
    MSG(void, BOOL, id, id)(activity, sel_registerName("activityDidFinish:items:error:"), NO, nil, error);
}

static void sable_share_install(void) {
    Class context = objc_getClass("SHSheetContext"), interactor = objc_getClass("SHSheetInteractor");
    Method remote = class_getInstanceMethod(context, sel_registerName("useRemoteUIService"));
    Method update = class_getInstanceMethod(interactor, sel_registerName("requestServiceUpdate"));
    Method action = class_getInstanceMethod(interactor, sel_registerName("performActionActivityWithIdentifier:"));
    Method share = class_getInstanceMethod(interactor, sel_registerName("performShareActivityWithIdentifier:"));
    Method copy = class_getInstanceMethod(objc_getClass("UICopyToPasteboardActivity"), @selector(performActivity));
    if (!remote || !update || !action || !share || !copy) {
        sable_log(@"not_supported: this ShareSheet framework has no local activity presenter");
        return;
    }
    class_replaceMethod(objc_getClass("UICopyToPasteboardActivity"), @selector(performActivity),
                        (IMP)sable_share_copy, method_getTypeEncoding(copy));
    method_setImplementation(remote, (IMP)sable_bool_no);
    method_setImplementation(update, (IMP)sable_share_update);
    method_setImplementation(action, (IMP)sable_share_perform);
    method_setImplementation(share, (IMP)sable_share_perform);
}

// Install when the class is loaded. Some pickers set up their host during
// initialization, before the app asks to present them.
static struct {
    const char *controller;
    void (*install)(void);
    dispatch_once_t once;
} sable_services[] = {
    {"UIColorPickerViewController", sable_cp_install, 0},
    {"UIActivityViewController", sable_share_install, 0},
};

static void sable_prepare_services(UIViewController *controller) {
    if (getenv("SABLE_NO_SERVICE_HOSTS")) return;
    for (size_t i = 0; i < sizeof sable_services / sizeof sable_services[0]; i++) {
        Class cls = objc_lookUpClass(sable_services[i].controller);
        if (cls && (!controller || [controller isKindOfClass:cls])) {
            dispatch_once(&sable_services[i].once, ^{ sable_services[i].install(); });
        }
    }
}

// These controllers broker access to user files or photos. They cannot
// share an address space with the requesting app.
static void (*sable_present)(id, SEL, UIViewController *, BOOL, void (^)(void));
static void sable_present_service(id self, SEL cmd, UIViewController *controller, BOOL animated, void (^completion)(void)) {
    int service = 0;
    if ([controller isKindOfClass:NSClassFromString(@"UIDocumentPickerViewController")]) service = 1;
    else if ([controller isKindOfClass:NSClassFromString(@"PHPickerViewController")]) service = 2;
    else if ([controller isKindOfClass:UIImagePickerController.class] &&
             ((UIImagePickerController *)controller).sourceType != UIImagePickerControllerSourceTypeCamera) service = 2;
    if (service) {
        sable_call(6, service, 0, 0, 0);
        return;
    }
    sable_prepare_services(controller);
    sable_present(self, cmd, controller, animated, completion);
}

static void sable_service_hosts(void) {
    Method present = class_getInstanceMethod(UIViewController.class, @selector(presentViewController:animated:completion:));
    sable_present = (void *)method_setImplementation(present, (IMP)sable_present_service);
    sable_prepare_services(nil);
}

static void sable_display_links(void) {
    Class base = objc_getClass("CADisplayLink");
    if (!base || getenv("SABLE_VDISPLAY")) return; // with a display server, CADisplayLink is real
    sable_link_class = objc_allocateClassPair(base, "SableDisplayLink", 0);
    struct { const char *sel; IMP imp; const char *types; } m[] = {
        {"addToRunLoop:forMode:", (IMP)sable_link_add, "v32@0:8@16@24"},
        {"removeFromRunLoop:forMode:", (IMP)sable_link_remove, "v32@0:8@16@24"},
        {"invalidate", (IMP)sable_link_invalidate, "v16@0:8"},
        {"isPaused", (IMP)sable_link_paused, "B16@0:8"},
        {"setPaused:", (IMP)sable_link_set_paused, "v20@0:8B16"},
        {"timestamp", (IMP)sable_link_timestamp, "d16@0:8"},
        {"targetTimestamp", (IMP)sable_link_target_timestamp, "d16@0:8"},
        {"duration", (IMP)sable_link_duration, "d16@0:8"},
        {"setPreferredFramesPerSecond:", (IMP)sable_link_ignore, "v24@0:8q16"},
        {"preferredFramesPerSecond", (IMP)sable_link_fps, "q16@0:8"},
        {"setFrameInterval:", (IMP)sable_link_ignore, "v24@0:8q16"},
        {"setPreferredFrameRateRange:", (IMP)sable_link_ignore, "v28@0:8{CAFrameRateRange=fff}16"},
        {"setHighFrameRateReason:", (IMP)sable_link_ignore, "v20@0:8I16"},
        {"dealloc", (IMP)sable_link_dealloc, "v16@0:8"},
        {"display", (IMP)sable_link_display, "@16@0:8"},
        {"userInfo", (IMP)sable_link_user_info, "@16@0:8"},
        {"setUserInfo:", (IMP)sable_link_set_user_info, "v24@0:8@16"},
        {"priority", (IMP)sable_link_zero, "q16@0:8"},
        {"setPriority:", (IMP)sable_link_ignore, "v24@0:8q16"},
        {"active", (IMP)sable_link_active, "B16@0:8"},
        {"actualFramesPerSecond", (IMP)sable_link_fps, "q16@0:8"},
        {"frameInterval", (IMP)sable_link_one, "q16@0:8"},
        {"heartbeatRate", (IMP)sable_link_duration, "d16@0:8"},
        {"highFrameRateReason", (IMP)sable_link_zero, "I16@0:8"},
        {"localEarlyWakeupOffset", (IMP)sable_link_zero_d, "d16@0:8"},
        {"setLocalEarlyWakeupOffset:", (IMP)sable_link_ignore, "v24@0:8d16"},
        {"maximumRefreshRate", (IMP)sable_link_duration, "d16@0:8"},
        {"minimumFrameDuration", (IMP)sable_link_one, "q16@0:8"},
        {"preferredFrameRateRange", (IMP)sable_link_range, "{CAFrameRateRange=fff}16@0:8"},
        {"setHighFrameRateReasons:count:", (IMP)sable_link_ignore, "v32@0:8r^I16Q24"},
        {"updateTimingUsingSystemIdentifier:", (IMP)sable_link_ignore, "v24@0:8@16"},
        {"_swapToDisplay:", (IMP)sable_link_ignore, "v24@0:8^v16"},
    };
    for (size_t i = 0; i < sizeof m / sizeof m[0]; i++) class_addMethod(sable_link_class, sel_registerName(m[i].sel), m[i].imp, m[i].types);
    objc_registerClassPair(sable_link_class);
    sable_display_class = objc_allocateClassPair(objc_getClass("CADisplay"), "SableDisplay", 0);
    sable_display_answers(sable_display_class);
    objc_registerClassPair(sable_display_class);
    Method sm = class_getInstanceMethod(objc_getClass("UIScreen"), sel_registerName("displayLinkWithTarget:selector:"));
    if (sm) method_setImplementation(sm, (IMP)sable_screen_link_imp);
    Method cm = class_getClassMethod(base, sel_registerName("displayLinkWithTarget:selector:"));
    if (cm) method_setImplementation(cm, (IMP)sable_class_link_imp);
    // the display-specific constructors: (display, target, selector[, skipsOverrides])
    const char *withDisplay[] = {"displayLinkWithDisplay:target:selector:", "displayLinkWithSystemIdentifier:target:selector:",
                                 "_displayLinkWithDisplay:target:selector:skipsOverrides:"};
    for (int i = 0; i < 3; i++) {
        Method dm = class_getClassMethod(base, sel_registerName(withDisplay[i]));
        if (dm) method_setImplementation(dm, imp_implementationWithBlock(^id(id cls, id display, id target, SEL sel) {
            return sable_link_create(target, sel);
        }));
    }
}


// +[CADisplay displays] asks CARenderServer for the display list and polls
// (usleep) for about 5 s before giving up when there is none: that was most of
// a launch. There is no render server here by design, so answer at once.
static id sable_no_displays(id self, SEL _cmd) { return @[]; }
static id sable_no_display(id self, SEL _cmd) { return nil; }
// An in-process CoreAnimation window server with one virtual display at the
// device's size and refresh rate (CAWindowServerVirtualDisplay), as backboardd
// has a hardware one: CADisplay, CADisplayLink and the vsync that UIKit's
// update cycle and AnimationKit run on exist as on a device. Without it
// AnimationKit found no CADisplay for the screen and UIKit's update sequence
// spun forever on the first tab switch. Opt-in with SABLE_VDISPLAY=1: with a
// running server every local context also commits to it, and a synchronizing
// commit (text-field focus) aborts; QuartzCore's display query also aborts
// with Sable's own libsystem. By default the screen's CADisplay is a
// placeholder (below) and display links are timer-driven.
static id (*sable_displays_orig)(id, SEL);
static id (*sable_main_display_orig)(id, SEL);
static id sable_window_server, sable_virtual_display;
static void sable_make_virtual_display(void) {
    if (sable_window_server) return;
    // no hardware or Simulator framebuffer to detect: only our virtual display
    const char *detect[] = {"_detectSimDisplays", "_detectDisplays"};
    for (int i = 0; i < 2; i++) {
        Method dm = class_getInstanceMethod(objc_getClass("CAWindowServer"), sel_registerName(detect[i]));
        if (dm) method_setImplementation(dm, imp_implementationWithBlock(^(id me) {}));
    }
    NSString *(^key)(const char *) = ^NSString *(const char *n) {
        NSString *__strong *p = (NSString *__strong *)dlsym(RTLD_DEFAULT, n);
        return p ? *p : @(n);
    };
    double pw = sable_device().pw, ph = sable_device().ph;
    sable_window_server = MSG(id, id)(objc_getClass("CAWindowServer"), sel_registerName("serverWithOptions:"), nil);
    NSDictionary *opts = @{key("kCAVirtualDisplayWidth") : @(pw), key("kCAVirtualDisplayHeight") : @(ph),
                           key("kCAVirtualDisplayUpdateRate") : @(env_double("SABLE_REFRESH_RATE", 60))};
    sable_virtual_display = INIT(id)([objc_getClass("CAWindowServerVirtualDisplay") alloc], sel_registerName("initWithOptions:"), opts);
    if (sable_window_server && sable_virtual_display)
        MSG(void, id)(sable_window_server, sel_registerName("addDisplay:"), sable_virtual_display);
    sable_log([NSString stringWithFormat:@"virtual display: server %@ display %@", sable_window_server, sable_virtual_display]);
}
static id sable_vdisplays(id self, SEL _cmd) {
    sable_make_virtual_display();
    id d = sable_displays_orig(self, _cmd);
    static int logged;
    if (!logged++) sable_log([NSString stringWithFormat:@"virtual display: +[CADisplay displays] = %@", d]);
    return d;
}
static id sable_vmain_display(id self, SEL _cmd) {
    sable_make_virtual_display();
    return sable_main_display_orig(self, _cmd);
}
// UIKit's update scheduler paces frames by a frame source for the main
// display: +[_UIUpdateTarget targetWithCADisplay:[CADisplay mainDisplay]] and
// its CADynamicFrameRateSource. With no display it had no target, so every
// update ran with a model time of 0 (_UIUpdateSetCurrentTiming never ran):
// UIKit's springs (the tab bar's lens) never advanced and the update sequence
// re-ran without end on the first tab press. UIKit's scheduler gets the
// placeholder display, whose CADynamicFrameRateSource answers from the frame
// grid (SABLE_REFRESH_RATE) instead of a render server.
static id sable_display_placeholder(void);
static double sable_frame_grid_after(double t) {
    double d = 1.0 / env_double("SABLE_REFRESH_RATE", 60);
    return (floor(t / d) + 1) * d;
}
static id sable_main_display_for_uikit(id self, SEL _cmd) {
    // only for UIKit's own frame scheduling: callers in UIKitCore
    void *ret = __builtin_return_address(0);
    Dl_info info;
    if (ret && dladdr(ret, &info) && info.dli_fname && strstr(info.dli_fname, "/UIKitCore")) return sable_display_placeholder();
    return nil;
}
// an init method: consumes the receiver, returns it retained (NSObject's -init is the identity)
static id sable_frame_source_init(__attribute__((ns_consumed)) id self, SEL _cmd, id display) __attribute__((ns_returns_retained));
static id sable_frame_source_init(__attribute__((ns_consumed)) id self, SEL _cmd, id display) { return self; }
static double sable_fs_deadline(__unsafe_unretained id self, SEL _cmd) { return sable_frame_grid_after(CACurrentMediaTime()); }
static double sable_fs_deadline_after(__unsafe_unretained id self, SEL _cmd, double t) {
    double now = CACurrentMediaTime(), r = sable_frame_grid_after(fmax(t, now));
    static long n;
    static int trace = -1;
    if (trace < 0) trace = getenv("SABLE_AGENT_TRACE_FRAME_SOURCE") != NULL;
    if (trace && (++n < 40 || n % 500 == 0))
        sable_log([NSString stringWithFormat:@"frame source #%ld: after %.4f (now %+.4f) -> %+.4f", n, t, now - t, r - now]);
    return r;
}
static void sable_fs_ignore(__unsafe_unretained id self, SEL _cmd, ...) {}
static BOOL sable_fs_no(__unsafe_unretained id self, SEL _cmd) { return NO; }
static void sable_update_frame_source(void) {
    if (getenv("SABLE_NO_UPDATE_FRAME_SOURCE")) return;
    Class c = objc_getClass("CADisplay");
    Method mm = class_getClassMethod(c, sel_registerName("mainDisplay"));
    if (mm) method_setImplementation(mm, (IMP)sable_main_display_for_uikit);
    Class fs = objc_getClass("CADynamicFrameRateSource");
    if (!fs) return;
    struct { const char *sel; IMP imp; } m[] = {
        {"commitDeadline", (IMP)sable_fs_deadline},
        {"commitDeadlineAfterTimestamp:", (IMP)sable_fs_deadline_after},
        {"setPaused:", (IMP)sable_fs_ignore},
        {"isPaused", (IMP)sable_fs_no},
        {"shiftFramePhaseBy:", (IMP)sable_fs_ignore},
        {"setHighFrameRateReasons:count:", (IMP)sable_fs_ignore},
        {"setPreferredFrameRateRange:", (IMP)sable_fs_ignore},
    };
    for (size_t i = 0; i < sizeof m / sizeof m[0]; i++) {
        Method x = class_getInstanceMethod(fs, sel_registerName(m[i].sel));
        if (x) method_setImplementation(x, m[i].imp);
    }
    Method in = class_getInstanceMethod(fs, sel_registerName("initWithDisplay:"));
    if (in) method_setImplementation(in, (IMP)sable_frame_source_init);
}

static void sable_cadisplay(void) {
    Class c = objc_getClass("CADisplay");
    Method m = class_getClassMethod(c, sel_registerName("displays"));
    Method mm = class_getClassMethod(c, sel_registerName("mainDisplay"));
    if (getenv("SABLE_VDISPLAY")) {
        if (m) sable_displays_orig = (id (*)(id, SEL))method_setImplementation(m, (IMP)sable_vdisplays);
        if (mm) sable_main_display_orig = (id (*)(id, SEL))method_setImplementation(mm, (IMP)sable_vmain_display);
        return;
    }
    if (m) method_setImplementation(m, (IMP)sable_no_displays);
    if (mm) method_setImplementation(mm, (IMP)sable_no_display);
    sable_update_frame_source();
}


// The screen's CADisplay. AnimationKit asks -[FBSDisplayConfiguration CADisplay]
// for it on every commit; nil made it log (an os_log lookup each time) and
// never settle, so UIKit's update sequence spun forever on a tab switch. With
// no display server the answer is the same placeholder display the agent's
// display links report; display links on it are the agent's timer links.
static id sable_display_placeholder(void);
static id (*sable_config_cadisplay_orig)(id, SEL);
static id sable_config_cadisplay(id self, SEL _cmd) {
    id d = sable_config_cadisplay_orig ? sable_config_cadisplay_orig(self, _cmd) : nil;
    if (d) return d;
    // only for AnimationKit: UIKit queries a real display's state (isCloned, ...)
    // (AnimationKit reaches it through a UIKit helper: look a few frames up
    // the frame-pointer chain)
    void **fp = __builtin_frame_address(0);
    for (int i = 0; i < 4 && fp; i++) {
        void *ret = fp[1];
        Dl_info info;
        if (getenv("SABLE_AK_DISPLAY") && ret && dladdr(ret, &info) && info.dli_fname && strstr(info.dli_fname, "AnimationKit"))
            return sable_display_placeholder();
        // UIKit's update scheduler takes the scene's display from here once a
        // scene exists (before that, +[CADisplay mainDisplay]); nil left it
        // without a frame source, so frames ran back to back (thousands a
        // second) and never returned to the run loop
        if (i == 0 && ret && dladdr(ret, &info) && info.dli_fname && strstr(info.dli_fname, "/UIKitCore") && !getenv("SABLE_NO_UPDATE_FRAME_SOURCE"))
            return sable_display_placeholder();
        fp = (void **)fp[0];
    }
    return nil;
}
static void sable_config_display(void) {
    // AnimationKit's answer is opt-in (SABLE_AK_DISPLAY): with it AnimationKit
    // animates on timer links and multi-touch gestures (pinch) stop completing
    if (getenv("SABLE_VDISPLAY")) return;
    Method m = class_getInstanceMethod(objc_getClass("FBSDisplayConfiguration"), sel_registerName("CADisplay"));
    if (m) sable_config_cadisplay_orig = (id (*)(id, SEL))method_setImplementation(m, (IMP)sable_config_cadisplay);
}


// --- 2. CPU frames ---
static size_t sable_w, sable_h;
static uint8_t *sable_pixels, *sable_last;
static size_t sable_stride; // bytes per row of sable_pixels
static CGContextRef sable_ctx;
static unsigned long sable_frames;

static BOOL sable_hardware_keyboard_mode(void) {
    const char *mode = getenv("SABLE_KEYBOARD");
    return mode && !strcmp(mode, "hardware");
}

static __weak UIWindow *sable_keyboard_window;
static void sable_watch_keyboard_window(void) {
    [NSNotificationCenter.defaultCenter addObserverForName:UIWindowDidBecomeVisibleNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
        UIWindow *w = note.object;
        if ([w isKindOfClass:objc_getClass("UIRemoteKeyboardWindow")]) sable_keyboard_window = w;
    }];
}
static UIWindow *sable_visible_keyboard(void) {
    UIWindow *w = sable_keyboard_window;
    return w && !w.hidden && w.alpha > 0 ? w : nil;
}
static UIWindow *sable_key_window(void) {
    for (UIScene *sc in UIApplication.sharedApplication.connectedScenes) {
        if (![sc isKindOfClass:UIWindowScene.class]) continue;
        UIWindowScene *ws = (UIWindowScene *)sc;
        if (ws.keyWindow) return ws.keyWindow;
        for (UIWindow *w in ws.windows) if (!w.hidden) return w;
    }
    return nil;
}


// SABLE_AGENT_DUMP_LAYERS=SECONDS[,MIN_Y]: log the key window's layer tree
// (class, frame in window points, opacity, filters, contents) for layers
// reaching below MIN_Y, SECONDS after launch (debugging aid; also on the real
// Simulator, to compare).
static void sable_dump_layer(CALayer *l, CALayer *root, int depth, double min_y, NSMutableString *out) {
    CGRect r = [l convertRect:l.bounds toLayer:root];
    if (CGRectGetMaxY(r) >= min_y || depth < 2) {
        NSMutableString *x = [NSMutableString string];
        if (l.hidden) [x appendString:@" HIDDEN"];
        if (l.opacity != 1) [x appendFormat:@" opacity=%.2f", l.opacity];
        NSString *(^fl)(NSArray *) = ^NSString *(NSArray *fs) {
            NSMutableArray *a = [NSMutableArray array];
            for (id f in fs) {
                id type = [f respondsToSelector:sel_registerName("type")] ? [f valueForKey:@"type"] : nil;
                id name = [f respondsToSelector:sel_registerName("name")] ? [f valueForKey:@"name"] : nil;
                [a addObject:[NSString stringWithFormat:@"%@:%@:%@", [f class], type, name]];
            }
            return [a componentsJoinedByString:@"|"];
        };
        if (l.filters.count) [x appendFormat:@" filters=%@", fl(l.filters)];
        if (l.backgroundFilters.count) [x appendFormat:@" bgfilters=%@", fl(l.backgroundFilters)];
        if (l.compositingFilter) [x appendFormat:@" compositing=%@", l.compositingFilter];
        if (l.contents) [x appendFormat:@" contents=%@", [l.contents class]];
        if (l.backgroundColor) [x appendFormat:@" bg=%@", [UIColor colorWithCGColor:l.backgroundColor]];
        if (l.mask) [x appendFormat:@" mask=%@", [l.mask class]];
        if (l.cornerRadius) [x appendFormat:@" radius=%.1f", l.cornerRadius];
        if (l.shadowOpacity) [x appendFormat:@" shadow=%.2f", l.shadowOpacity];
        if (getenv("SABLE_AGENT_DUMP_PROPS") && strstr(object_getClassName(l), getenv("SABLE_AGENT_DUMP_PROPS"))) {
            for (Class c = [l class]; c && c != [CALayer class]; c = class_getSuperclass(c)) {
                unsigned n = 0;
                objc_property_t *ps = class_copyPropertyList(c, &n);
                for (unsigned i = 0; i < n; i++) {
                    NSString *k = @(property_getName(ps[i]));
                    id v = nil;
                    @try { v = [l valueForKey:k]; } @catch (id e) { v = @"?"; }
                    [x appendFormat:@" %@=%@", k, [[v description] stringByReplacingOccurrencesOfString:@"\n" withString:@" "]];
                }
                free(ps);
            }
        }
        if (l.animationKeys.count) {
            [x appendFormat:@" anims=%@", [l.animationKeys componentsJoinedByString:@","]];
            CALayer *pl = l.presentationLayer;
            if (pl) [x appendFormat:@" presentation=%@", NSStringFromCGRect([pl convertRect:pl.bounds toLayer:root.presentationLayer ?: root])];
            for (NSString *k in l.animationKeys) {
                CAAnimation *a = [l animationForKey:k];
                if ([a isKindOfClass:CABasicAnimation.class])
                    [x appendFormat:@" [%@ %@ from=%@ to=%@ by=%@ additive=%d dur=%.2f fill=%@]", k, ((CABasicAnimation *)a).keyPath, ((CABasicAnimation *)a).fromValue,
                                    ((CABasicAnimation *)a).toValue, ((CABasicAnimation *)a).byValue, (int)((CABasicAnimation *)a).additive, a.duration, a.fillMode];
                else if ([a respondsToSelector:sel_registerName("sourceLayer")]) {
                    CALayer *src = [(id)a valueForKey:@"sourceLayer"];
                    [x appendFormat:@" [%@ %@ source=%@(%@) %@ radius=%.1f]", k, [a class], [src class], [src.delegate class],
                                    NSStringFromCGRect([src convertRect:src.bounds toLayer:root]), src.cornerRadius];
                } else
                    [x appendFormat:@" [%@ %@]", k, [a class]];
            }
        }
        if ([l isKindOfClass:objc_getClass("CAPortalLayer")]) {
            CALayer *src = [l valueForKey:@"sourceLayer"];
            [x appendFormat:@" source=%@(%@) hidesSource=%@ sourceFrame=%@ sourceSuper=%@", [src class], [src.delegate class], [l valueForKey:@"hidesSourceLayer"],
                            NSStringFromCGRect([src convertRect:src.bounds toLayer:root]), [src.superlayer.delegate class]];
            if (getenv("SABLE_AGENT_DUMP_PORTALS") && src) {
                NSMutableString *sub = [NSMutableString string];
                sable_dump_layer(src, root, depth + 4, -1e9, sub);
                [x appendFormat:@"\n%*s[portal source tree]\n%@", depth * 2 + 4, "", sub];
            }
        }
        id d = l.delegate;
        [out appendFormat:@"%*s%@ %@%@%@\n", depth * 2, "", [l class], NSStringFromCGRect(r), d ? [NSString stringWithFormat:@" (%@)", [d class]] : @"", x];
    }
    for (CALayer *c in l.sublayers) sable_dump_layer(c, root, depth + 1, min_y, out);
    if (l.mask && depth < 40) { [out appendFormat:@"%*s[mask of %@]\n", depth * 2 + 2, "", [l class]]; sable_dump_layer(l.mask, root, depth + 2, -1e9, out); }
}
static void sable_dump_layers_later(void) {
    const char *v = getenv("SABLE_AGENT_DUMP_LAYERS");
    if (!v) return;
    double secs = atof(v), min_y = strchr(v, ',') ? atof(strchr(v, ',') + 1) : -1e9;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(secs * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
        UIWindow *w = sable_key_window();
        // SABLE_AGENT_HIDE_LAYERS=Class,Class: hide those layers first (experiment)
        const char *hide = getenv("SABLE_AGENT_HIDE_LAYERS");
        if (hide && w) {
            NSArray *names = [@(hide) componentsSeparatedByString:@","];
            NSMutableArray *todo = [NSMutableArray arrayWithObject:w.layer];
            while (todo.count) {
                CALayer *l = todo.lastObject;
                [todo removeLastObject];
                if ([names containsObject:NSStringFromClass([l class])] || [names containsObject:NSStringFromClass([l.delegate class])]) {
                    l.hidden = YES;
                    sable_log([NSString stringWithFormat:@"hid %@ (%@)", [l class], [l.delegate class]]);
                }
                [todo addObjectsFromArray:l.sublayers ?: @[]];
            }
        }
        // SABLE_AGENT_STRIP_FILTERS=type,type: drop those filters first (experiment)
        const char *strip = getenv("SABLE_AGENT_STRIP_FILTERS");
        if (strip && w) {
            NSArray *types = [@(strip) componentsSeparatedByString:@","];
            NSMutableArray *todo = [NSMutableArray arrayWithObject:w.layer];
            while (todo.count) {
                CALayer *l = todo.lastObject;
                [todo removeLastObject];
                for (NSString *k in @[ @"filters", @"backgroundFilters" ]) {
                    NSArray *fs = [l valueForKey:k];
                    if (!fs.count) continue;
                    NSMutableArray *keep = [NSMutableArray array];
                    for (id f in fs) if (![types containsObject:[f valueForKey:@"type"] ?: @""]) [keep addObject:f];
                    if (keep.count != fs.count) [l setValue:keep.count ? keep : nil forKey:k];
                }
                [todo addObjectsFromArray:l.sublayers ?: @[]];
            }
        }
        NSMutableString *out = [NSMutableString string];
        if (w) sable_dump_layer(w.layer, w.layer, 0, min_y, out);
        sable_log([NSString stringWithFormat:@"layers of %@:\n%@", w, out]);
    });
}

// --- QuartzCore's own compositor on its CPU backend (SABLE_RENDERER=ca) ---
// The render server's renderer (CA::OGL) has a software context
// (CA::OGL::SWContext, kCARenderSoftwareCallbacks). A CARenderer made with
// _initWithOptions: gets that context instead of a GL/Metal one, renders the
// window's own CAContext (backdrops, filters and all), and reports the region
// that changed since the last frame (updateBounds).
// Rendering is split into horizontal bands, one software CARenderer (with its
// own CA::OGL::SWContext) per band, all rendering the same display context
// into their rows of the frame buffer on their own threads: CA's software
// rasterizer is single-threaded scanline code, and a full 3x frame is 3.2
// million pixels. SABLE_RENDER_BANDS (default 1: QuartzCore's own fan-out,
// below) sets the number of bands.
#define SABLE_MAX_BANDS 16
struct sable_band {
    id car;
    void *ogl;
    size_t y0, y1;       // rows of the frame buffer it renders this frame
    double ms;           // last render time
    dispatch_semaphore_t go, done;
};
static struct sable_band sable_bands[SABLE_MAX_BANDS];
static int sable_nbands;
static uint8_t *sable_frame_pixels;
static int sable_bands_used; // in the last frame
// a band for every this many changed pixels (about 1 ms of rasterizing):
// small changes stay on one thread
static const double sable_band_min_pixels = 256 * 1024;
static id sable_car; // band 0's renderer: set once the renderers exist
static id sable_display_context;
static CALayer *sable_display_root, *sable_display_host;
static double sable_next_frame = INFINITY; // when the compositor next needs a frame
static double sable_last_frame;            // start of the last rendered frame
static id sable_window_context(UIWindow *win) {
    if ([win.layer respondsToSelector:sel_registerName("context")]) {
        id c = MSG(id)(win.layer, sel_registerName("context"));
        if (c) return c;
    }
    @synchronized(objc_getClass("CAContext")) {
        for (id c in sable_contexts)
            if (MSG(id)(c, sel_registerName("layer")) == win.layer) return c;
    }
    return nil;
}
static void *sable_band_main(void *arg);
static BOOL sable_band_setup(struct sable_band *b, size_t w, size_t h) {
    void *(*ogl_new)(const void *, void *, unsigned) = dlsym(RTLD_DEFAULT, "CARenderOGLNew");
    const void *callbacks = dlsym(RTLD_DEFAULT, "kCARenderSoftwareCallbacks");
    void (*set_flags)(void *, uint32_t) = dlsym(RTLD_DEFAULT, "CARenderOGLSetFeatureFlags");
    void (*set_cs)(void *, CGColorSpaceRef) = dlsym(RTLD_DEFAULT, "CARenderOGLSetColorSpace");
    CGColorSpaceRef srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    id r = INIT(id)([objc_getClass("CARenderer") alloc], sel_registerName("_initWithOptions:"),
                    @{@"kCARendererColorSpace" : (__bridge id)srgb});
    void *ogl = ogl_new(callbacks, NULL, 0);
    if (!r || !ogl) return NO;
    char *priv = *(char **)((char *)(__bridge void *)r + 8);
    void *octx = *(void **)ogl;
    *(void **)(priv + 24) = octx;
    *(void **)(priv + 32) = ogl;
    if (set_flags) set_flags(ogl, *(uint32_t *)(priv + 88));
    if (set_cs) set_cs(ogl, *(CGColorSpaceRef *)(priv + 72) ?: srgb);
    *(uint16_t *)((char *)octx + 1480) |= (uint16_t)env_double("SABLE_CA_F1480", 4);
    if (set_flags) set_flags(ogl, *(uint32_t *)(priv + 88) | (uint32_t)env_double("SABLE_CA_FEATURES", 3)); // bit 0: top-down rows, bit 1: top-down textures
    // the destination (rows of the frame buffer) is set for each frame
    if (b == &sable_bands[0]) MSG(void, id)(r, sel_registerName("setContext:"), sable_display_context);
    MSG(void, CGRect)(r, sel_registerName("setBounds:"), CGRectMake(0, 0, w, h));
    b->car = r;
    b->ogl = ogl;
    return YES;
}
// --- The status bar ---
// On the device and in the Simulator SpringBoard draws the status bar over the
// app (its own window, composited by the render server). Here it is UIKit's
// own status bar view (_UIStatusBar, the class SpringBoard's bar is built
// on), made in the app process and composited by the agent's display context
// above the app's window, as the render server does. UIKit picks its layout
// for the screen (a split bar around the Dynamic Island, the classic one on
// home-button phones, the iPad's) from the display's exclusion area; the
// data (time, battery, Wi-Fi, cellular) is what the Simulator shows by
// default, with the clock at 9:41 (SABLE_STATUS_TIME="H:MM", or "live").
// SABLE_STATUS_BAR=0 turns it off. SABLE_STATUS_BATTERY (percent), SABLE_STATUS_CHARGING=1,
// SABLE_STATUS_WIFI (bars, 0 none) and SABLE_STATUS_CELLULAR=0 (no
// "no service" dots) change the rest.
// It follows the app: hidden when the app hides it (and on phones in
// landscape, as UIKit does), dark or light content as the app asks.
static UIView *sable_status_bar;
static NSString *sable_status_time;
static long sable_drawn_orientation; // the orientation frames are drawn for (below)
static id sable_entry(const char *cls, NSDictionary *values) {
    id e = [objc_getClass(cls) new];
    [e setValue:@YES forKey:@"enabled"];
    for (NSString *k in values) [e setValue:values[k] forKey:k];
    return e;
}
// The clock, as the status bar's long time ("9:41 AM": home-button phones,
// iPads) and short time ("9:41": the split bar beside the island). AM/PM
// follow a narrow no-break space (U+202F), as Apple's formatters write it.
// The clock is 9:41 unless SABLE_STATUS_TIME says otherwise ("live": the
// time of day), as `simctl status_bar override` pins the Simulator's: frames
// and screenshots stay the same from one minute to the next.
static BOOL sable_clock_live(void) {
    const char *t = getenv("SABLE_STATUS_TIME");
    return t && !strcmp(t, "live");
}
static NSString *sable_clock(void) {
    NSString *t;
    if (!sable_clock_live()) {
        t = getenv("SABLE_STATUS_TIME") && *getenv("SABLE_STATUS_TIME") ? @(getenv("SABLE_STATUS_TIME")) : @"9:41";
        if ([t rangeOfString:@"M"].location == NSNotFound) t = [t stringByAppendingString:@" AM"];
    } else {
        static NSDateFormatter *f;
        if (!f) {
            f = [NSDateFormatter new];
            f.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
            f.dateFormat = @"h:mm a";
        }
        t = [f stringFromDate:NSDate.date];
    }
    return [t stringByReplacingOccurrencesOfString:@" " withString:@"\u202F"];
}
static NSString *sable_short_clock(NSString *t) {
    NSRange r = [t rangeOfString:@"\u202F"];
    return r.location == NSNotFound ? t : [t substringToIndex:r.location];
}
static id sable_status_data(void) {
    id d = [objc_getClass("_UIStatusBarData") new];
    NSString *time = sable_clock();
    sable_status_time = time;
    [d setValue:sable_entry("_UIStatusBarDataStringEntry", @{@"stringValue" : time}) forKey:@"timeEntry"];
    [d setValue:sable_entry("_UIStatusBarDataStringEntry", @{@"stringValue" : sable_short_clock(time)}) forKey:@"shortTimeEntry"];
    if (sable_device().pad) {
        // iPads show the date beside the time
        NSString *date = getenv("SABLE_STATUS_DATE") ? @(getenv("SABLE_STATUS_DATE")) : nil;
        if (!date) {
            NSDateFormatter *f = [NSDateFormatter new];
            f.dateFormat = @"EEE MMM d";
            date = [f stringFromDate:NSDate.date];
        }
        [d setValue:sable_entry("_UIStatusBarDataStringEntry", @{@"stringValue" : date}) forKey:@"dateEntry"];
    }
    // SpringBoard's battery is the solid body UIKit draws in percentage
    // mode, without the number (hidden below)
    [d setValue:sable_entry("_UIStatusBarDataBatteryEntry", @{@"capacity" : @(env_double("SABLE_STATUS_BATTERY", 100)),
                                                              @"state" : @(getenv("SABLE_STATUS_CHARGING") && atoi(getenv("SABLE_STATUS_CHARGING")) ? 1 : 0),
                                                              @"prominentlyShowsDetailString" : @YES})
         forKey:@"mainBatteryEntry"];
    double bars = env_double("SABLE_STATUS_WIFI", 3);
    if (bars > 0)
        [d setValue:sable_entry("_UIStatusBarDataWifiEntry", @{@"status" : @5, @"displayValue" : @(bars), @"rawValue" : @(bars)}) forKey:@"wifiEntry"];
    // the Simulator has no cellular radio: four dots ("no service") beside
    // the island, "Carrier" on home-button phones
    if (sable_device().home_button && !sable_device().pad)
        [d setValue:sable_entry("_UIStatusBarDataCellularEntry", @{@"status" : @0, @"string" : @"Carrier"}) forKey:@"cellularEntry"];
    else if (env_double("SABLE_STATUS_CELLULAR", 1) != 0)
        [d setValue:sable_entry("_UIStatusBarDataCellularEntry", @{@"status" : @1}) forKey:@"cellularEntry"];
    return d;
}
// After each update: hide the battery's number (above), and drop the
// status bar items' idle gaussian blurs (radius 0, kept for UIKit's item
// transitions): they draw nothing, but QuartzCore's CPU renderer runs each as
// an offscreen pass, in every render band, about 4 ms a frame.
static void sable_status_bar_tidy(UIView *v) {
    if ([v respondsToSelector:sel_registerName("percentageLabel")]) {
        UIView *label = MSG(id)(v, sel_registerName("percentageLabel"));
        label.hidden = YES;
    }
    NSArray *fs = v.layer.filters;
    if (fs.count) {
        BOOL idle = YES;
        for (id f in fs) {
            id type = [f respondsToSelector:sel_registerName("type")] ? MSG(id)(f, sel_registerName("type")) : nil;
            id radius = [f valueForKey:@"inputRadius"];
            if (![type isEqual:@"gaussianBlur"] || [radius doubleValue] > 0) idle = NO;
        }
        if (idle) v.layer.filters = nil;
    }
    for (UIView *s in v.subviews) sable_status_bar_tidy(s);
}
// The battery's solid body is masked shape layers, which QuartzCore's CPU
// renderer draws through an offscreen pass in every frame that touches the
// status bar (2.5 ms of a full frame). It changes only with the data: drawn
// once into a bitmap (its own -renderInContext:) that stands in for its
// layers until the next update.
static void sable_status_bar_freeze_battery(UIView *v, BOOL freeze) {
    if ([NSStringFromClass(v.class) isEqual:@"_UIStatusBarBatteryView"]) {
        CALayer *l = v.layer;
        for (CALayer *s in l.sublayers) s.hidden = NO;
        if ([v respondsToSelector:sel_registerName("percentageLabel")]) ((UIView *)MSG(id)(v, sel_registerName("percentageLabel"))).hidden = YES;
        l.contents = nil;
        if (freeze && !CGRectIsEmpty(l.bounds) && !getenv("SABLE_STATUS_LIVE_BATTERY")) {
            UIGraphicsImageRendererFormat *f = [UIGraphicsImageRendererFormat preferredFormat];
            f.scale = sable_device().scale;
            UIImage *img = [[[UIGraphicsImageRenderer alloc] initWithBounds:l.bounds format:f] imageWithActions:^(UIGraphicsImageRendererContext *c) {
                [l renderInContext:c.CGContext];
            }];
            for (CALayer *s in l.sublayers) s.hidden = YES;
            l.contentsScale = sable_device().scale;
            l.contents = (__bridge id)img.CGImage;
        }
        return;
    }
    for (UIView *s in v.subviews) sable_status_bar_freeze_battery(s, freeze);
}
static void sable_status_bar_setup(UIWindow *win) {
    if (getenv("SABLE_STATUS_BAR") && !strcmp(getenv("SABLE_STATUS_BAR"), "0")) return;
    Class c = objc_getClass("_UIStatusBar");
    if (!c) return;
    UIView *sb = INIT(long)([c alloc], sel_registerName("initWithStyle:"), 0);
    MSG(void, id)(sb, sel_registerName("setTargetScreen:"), win.screen);
    MSG(void, long)(sb, sel_registerName("setOrientation:"), 1);
    double w = sable_device().pw / sable_device().scale;
    sb.frame = CGRectMake(0, 0, w, sable_status_bar_height());
    MSG(void, CGRect)(sb, sel_registerName("setAvoidanceFrame:"), sable_status_bar_avoidance());
    MSG(void, id)(sb, sel_registerName("updateWithData:"), sable_status_data());
    [sb layoutIfNeeded];
    sable_status_bar_tidy(sb); // after layout, which sets the items up
    sable_status_bar_freeze_battery(sb, YES);
    // On top of the app window's own layers, in the app's context: a sibling
    // of the app's CALayerHost in the display context would make QuartzCore
    // render the whole app as an offscreen group, in every band (about 4.5 ms
    // a full frame). It is kept on top before each frame (below).
    [win.layer addSublayer:sb.layer];
    [CATransaction flush];
    sable_status_bar = sb;
    sable_log([NSString stringWithFormat:@"status bar: %@ %@", NSStringFromCGRect(sb.frame), MSG(id)(sb, sel_registerName("visualProvider"))]);
    if (sable_clock_live()) {
        // a frame when the minute changes, for the clock
        double now = CFAbsoluteTimeGetCurrent();
        CFRunLoopTimerRef t = CFRunLoopTimerCreateWithHandler(NULL, (floor(now / 60) + 1) * 60 + 0.05, 60, 0, 0, ^(CFRunLoopTimerRef timer) {
            sable_request_frame();
        });
        CFRunLoopAddTimer(CFRunLoopGetMain(), t, kCFRunLoopCommonModes);
    }
}
// Before each frame: follow the app's status bar state, the orientation and
// the clock. Changes go in their own transaction.
static void sable_status_bar_update(UIWindow *win) {
    UIView *sb = sable_status_bar;
    if (!sb) return;
    UIStatusBarManager *m = win.windowScene.statusBarManager;
    long o = sable_drawn_orientation;
    BOOL land = o == 3 || o == 4;
    BOOL hidden = m.statusBarHidden || (land && !sable_device().pad);
    // the topmost layer of the key window (views the app added since are above it)
    if (sb.layer.superlayer != win.layer || win.layer.sublayers.lastObject != sb.layer) {
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        [sb.layer removeFromSuperlayer];
        [win.layer addSublayer:sb.layer];
        [CATransaction commit];
        static int raised;
        if (getenv("SABLE_AGENT_STATS") && raised++ < 5)
            sable_log([NSString stringWithFormat:@"status bar raised over %@", win.layer.sublayers.count > 1 ? win.layer.sublayers[win.layer.sublayers.count - 2] : nil]);
    }
    // UIStatusBarStyle: light content is white; the default follows the interface style
    long style = m.statusBarStyle == UIStatusBarStyleLightContent ||
                         (m.statusBarStyle == UIStatusBarStyleDefault && win.traitCollection.userInterfaceStyle == UIUserInterfaceStyleDark)
                     ? 1
                     : 0;
    static long last_style, last_o = 1;
    static BOOL last_hidden;
    NSString *time = hidden ? sable_status_time : sable_clock();
    if (hidden == last_hidden && style == last_style && o == last_o && [time isEqual:sable_status_time]) return;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    sb.hidden = hidden;
    if (style != last_style) MSG(void, long)(sb, sel_registerName("setStyle:"), style);
    if (o != last_o) {
        MSG(void, long)(sb, sel_registerName("setOrientation:"), o);
        double scale = sable_device().scale;
        sb.frame = CGRectMake(0, 0, sable_w / scale, sable_status_bar_height());
    }
    BOOL update = ![time isEqual:sable_status_time] || style != last_style || o != last_o;
    if (update) sable_status_bar_freeze_battery(sb, NO);
    if (![time isEqual:sable_status_time]) MSG(void, id)(sb, sel_registerName("updateWithData:"), sable_status_data());
    [sb layoutIfNeeded];
    sable_status_bar_tidy(sb);
    if (update) sable_status_bar_freeze_battery(sb, YES);
    [CATransaction commit];
    [CATransaction flush];
    last_hidden = hidden;
    last_style = style;
    last_o = o;
}
static void sable_status_bar_setup(UIWindow *win);
static BOOL sable_car_setup(UIWindow *win, uint8_t *pixels, size_t w, size_t h, double scale) {
    void *(*ogl_new)(const void *, void *, unsigned) = dlsym(RTLD_DEFAULT, "CARenderOGLNew");
    const void *callbacks = dlsym(RTLD_DEFAULT, "kCARenderSoftwareCallbacks");
    void *set_dest = dlsym(RTLD_DEFAULT, "CARenderSoftwareSetDestination");
    id ctx = sable_window_context(win);
    if (!ogl_new || !callbacks || !set_dest || !ctx) {
        @synchronized(objc_getClass("CAContext")) {
            for (id c in sable_contexts)
                sable_log([NSString stringWithFormat:@"ca renderer: context %@ id %u layer %@ (window layer %@)", c,
                           MSG(unsigned)(c, sel_registerName("contextId")), MSG(id)(c, sel_registerName("layer")), win.layer]);
        }
        sable_log([NSString stringWithFormat:@"ca renderer: missing pieces (ogl_new %p callbacks %p set_dest %p context %@)", ogl_new, callbacks, set_dest, ctx]);
        return NO;
    }
    // The display's side, as the system compositor does it: our own context
    // whose root scales points to pixels and hosts the app window's context.
    CALayer *root = [CALayer layer];
    root.anchorPoint = CGPointZero;
    root.position = CGPointZero;
    root.bounds = CGRectMake(0, 0, w, h);
    root.sublayerTransform = CATransform3DMakeScale(scale, scale, 1);
    root.geometryFlipped = getenv("SABLE_CA_ROOTFLIP") != NULL;

    CALayer *host = [objc_getClass("CALayerHost") layer];
    MSG(void, unsigned)(host, sel_registerName("setContextId:"), MSG(unsigned)(ctx, sel_registerName("contextId")));
    host.anchorPoint = CGPointZero;
    host.position = CGPointZero;
    host.bounds = CGRectMake(0, 0, w / scale, h / scale);
    [root addSublayer:host];
    id display = MSG(id)(objc_getClass("CAContext"), sel_registerName("localContext"));
    MSG(void, id)(display, sel_registerName("setLayer:"), root);
    [CATransaction flush];
    sable_display_context = display;
    sable_display_root = root;
    sable_display_host = host;
    sable_status_bar_setup(win);

    int ncpu = 1;
    size_t sz = sizeof ncpu;
    sysctlbyname("hw.activecpu", &ncpu, &sz, NULL, 0);
    // 1: QuartzCore's own dispatch_apply fans the scanlines out across the
    // phone's CPU budget (SABLE_CPUS, from which the workqueue answers
    // QOS_MAX_PARALLELISM). At the same budget that is faster and cheaper
    // than bands (Graviton, full 3x frame, 4 CPUs: 1 band 7.2 ms at 132% CPU,
    // 4 bands 9.6 ms at 228%); bands only help with spare cores outside the
    // budget. SABLE_RENDER_BANDS=N turns them on.
    int n = (int)env_double("SABLE_RENDER_BANDS", 1);
    if (n > ncpu) n = ncpu;
    if (n < 1) n = 1;
    if (n > SABLE_MAX_BANDS) n = SABLE_MAX_BANDS;
    sable_frame_pixels = pixels;
    for (int i = 0; i < n; i++) {
        struct sable_band *b = &sable_bands[i];
        if (!sable_band_setup(b, w, h)) {
            if (i == 0) return NO;
            n = i;
            break;
        }
        if (i > 0) {
            b->go = dispatch_semaphore_create(0);
            b->done = dispatch_semaphore_create(0);
            pthread_t t;
            pthread_attr_t at;
            pthread_attr_init(&at);
            pthread_attr_set_qos_class_np(&at, QOS_CLASS_USER_INTERACTIVE, 0);
            pthread_create(&t, &at, sable_band_main, b);
            pthread_detach(t);
        }
    }
    sable_nbands = n;
    sable_car = sable_bands[0].car;
    sable_log([NSString stringWithFormat:@"ca renderer: %d software CARenderer band%s on context %@", n, n == 1 ? "" : "s", ctx]);
    return YES;
}
static void sable_composite_keyboard(void) {
    static CALayer *host;
    static uint32_t attached;
    UIWindow *w = sable_visible_keyboard();
    uint32_t context = w ? MSG(uint32_t)(w, sel_registerName("_contextId")) : 0;
    if (attached == context && (!context || CGRectEqualToRect(host.bounds, w.bounds))) return;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    [host removeFromSuperlayer];
    host = nil;
    if (context) {
        CALayer *root = MSG(id)(sable_display_context, sel_registerName("layer"));
        host = [objc_getClass("CALayerHost") layer];
        host.anchorPoint = CGPointZero;
        host.position = CGPointZero;
        host.bounds = w.bounds;
        MSG(void, unsigned)(host, sel_registerName("setContextId:"), context);
        [root addSublayer:host];
    }
    [CATransaction commit];
    [CATransaction flush];
    attached = context;
}
// Band 0's CARenderer builds the frame's CA::Render::Update (only one update
// may exist at a time: it links the render tree's shared layer nodes into a
// list through the nodes themselves). Every band renders that same update,
// which CA::OGL::Renderer::render takes as const, into its own rows: band
// i > 0 lends it to its own CARenderer (private slot +80) for -render and
// takes it back before -endFrame, replaying endFrame's context flush.
static void *sable_update_of(id car) { return *(void **)(*(char **)((char *)(__bridge void *)car + 8) + 80); }
static void sable_set_update_of(id car, void *u) { *(void **)(*(char **)((char *)(__bridge void *)car + 8) + 80) = u; }
// A band renders rows [y0, y1): those rows of the frame buffer are its
// destination, at (0, y0) in the renderer's pixel space, and they are its OGL
// context's bounds (x, y, w, h as int32 at +0x288). CA::OGL::render fills
// those from the update only while they are unset, and the software
// rasterizer clips every polygon to them; the destination alone does not
// limit the work.
static void sable_band_target(struct sable_band *b) {
    static void (*set_dest)(void *, void *, long, unsigned long, void *, long, int, int, int, int);
    if (!set_dest) set_dest = dlsym(RTLD_DEFAULT, "CARenderSoftwareSetDestination");
    int bh = (int)(b->y1 - b->y0);
    set_dest(b->ogl, sable_frame_pixels + b->y0 * sable_stride, (long)sable_stride, 32, NULL, 0, 0, (int)b->y0, (int)sable_w, bh);
    char *priv = *(char **)((char *)(__bridge void *)b->car + 8);
    int32_t *bounds = (int32_t *)(*(char **)(priv + 24) + 0x288);
    bounds[0] = 0;
    bounds[1] = (int32_t)b->y0;
    bounds[2] = (int32_t)sable_w;
    bounds[3] = bh;
}
static void sable_band_draw(struct sable_band *b, void *update) {
    double t0 = CACurrentMediaTime();
    sable_band_target(b);
    @autoreleasepool {
        if (b == &sable_bands[0]) {
            MSG(void)(b->car, sel_registerName("render"));
        } else {
            sable_set_update_of(b->car, update);
            MSG(void)(b->car, sel_registerName("render"));
            sable_set_update_of(b->car, NULL);
            // -[CARenderer endFrame]: the OGL context's end of frame (vtable
            // slot 63), "flush" unless private flag 0x200 is set
            char *priv = *(char **)((char *)(__bridge void *)b->car + 8);
            void *octx = *(void **)(priv + 24);
            void (*end)(void *, bool) = (*(void (***)(void *, bool))octx)[504 / 8];
            end(octx, !(*(uint16_t *)(priv + 112) & 0x200));
        }
    }
    b->ms = 1000 * (CACurrentMediaTime() - t0);
}
static void *sable_band_main(void *arg) {
    struct sable_band *b = arg;
    pthread_setname_np("sable-render-band");
    for (;;) {
        dispatch_semaphore_wait(b->go, DISPATCH_TIME_FOREVER);
        sable_band_draw(b, sable_update_of(sable_bands[0].car));
        dispatch_semaphore_signal(b->done);
    }
    return NULL;
}
// returns the changed rectangle in pixels (empty: nothing changed)
static CGRect sable_car_render(void) {
    static void (*allow)(void *, bool);
    static double (*next_time)(void *);
    if (!allow) allow = dlsym(RTLD_DEFAULT, "CARenderUpdateSetAllowsHostedContexts");
    if (!next_time) next_time = dlsym(RTLD_DEFAULT, "CARenderUpdateGetNextTime");
    id car = sable_bands[0].car;
    MSG(void, double, void *)(car, sel_registerName("beginFrameAtTime:timeStamp:"), CACurrentMediaTime(), NULL);
    void *update = sable_update_of(car);
    if (allow && update) allow(update, true);
    CGRect dirty = MSG(CGRect)(car, sel_registerName("updateBounds"));
    if (!CGRectIsEmpty(dirty)) {
        MSG(void, CGRect)(car, sel_registerName("addUpdateRect:"), dirty);
        // the changed rows, split among k bands by area; band 0 draws on
        // this thread, through its own CARenderer
        CGRect px = CGRectIntegral(dirty);
        size_t y0 = (size_t)fmax(0, CGRectGetMinY(px)), y1 = (size_t)fmin(sable_h, CGRectGetMaxY(px));
        int k = (int)ceil(px.size.width * (y1 - y0) / sable_band_min_pixels);
        if (k > sable_nbands) k = sable_nbands;
        if (k > (int)(y1 - y0) / 16) k = (int)(y1 - y0) / 16;
        if (k < 1) k = 1;
        for (int i = 0; i < k; i++) {
            sable_bands[i].y0 = y0 + (y1 - y0) * i / k;
            sable_bands[i].y1 = y0 + (y1 - y0) * (i + 1) / k;
        }
        for (int i = 1; i < k; i++) dispatch_semaphore_signal(sable_bands[i].go);
        sable_band_draw(&sable_bands[0], update);
        for (int i = 1; i < k; i++) dispatch_semaphore_wait(sable_bands[i].done, DISPATCH_TIME_FOREVER);
        sable_bands_used = k;
    }
    sable_next_frame = next_time && update ? next_time(update) : INFINITY;
    MSG(void)(car, sel_registerName("endFrame"));
    return dirty;
}


// --- test mode: a scripted scroll for frame-rate measurements ---
// SABLE_AGENT_TEST_SCROLL="tapX,tapY,x,y0,y1,ms,repeats": after the first frame,
// tap (tapX, tapY) (a tab, say), then drag from (x, y0) to (x, y1) over `ms`
// milliseconds with a move every 8 ms, `repeats` times, alternating
// direction. Only for measuring rendering: it is not Sable's input path.
static void sable_test_hid(int phase, double x, double y) {
    static const void *(*digitizer)(CFAllocatorRef, uint64_t, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t, double, double,
                                    double, double, double, Boolean, Boolean, uint32_t);
    static const void *(*finger)(CFAllocatorRef, uint64_t, uint32_t, uint32_t, uint32_t, double, double, double, double, double,
                                 Boolean, Boolean, uint32_t);
    static void (*append)(const void *, const void *, uint32_t);
    static void (*set_int)(const void *, uint32_t, long);
    if (!digitizer) {
        digitizer = dlsym(RTLD_DEFAULT, "IOHIDEventCreateDigitizerEvent");
        finger = dlsym(RTLD_DEFAULT, "IOHIDEventCreateDigitizerFingerEvent");
        append = dlsym(RTLD_DEFAULT, "IOHIDEventAppendEvent");
        set_int = dlsym(RTLD_DEFAULT, "IOHIDEventSetIntegerValue");
    }
    BOOL down = phase != 2;
    uint32_t mask = phase == 1 ? 4 : 3; // moved: position; began/ended: range|touch
    uint64_t now = mach_absolute_time();
    const void *hand = digitizer(kCFAllocatorDefault, now, 3, 0, 0, mask, 0, 0, 0, 0, 0, 0, down, down, 0);
    const void *f = finger(kCFAllocatorDefault, now, 1, 2, mask, x, y, 0, down ? 1.0 : 0, 0, down, down, 0);
    append(hand, f, 0);
    set_int(hand, (11 << 16) | 25, 1);
    static void (*set_sender)(const void *, uint64_t);
    static void (*digitizer_info)(const void *, uint32_t, uint8_t, uint8_t, CFStringRef, double, float);
    if (!set_sender) {
        set_sender = dlsym(RTLD_DEFAULT, "IOHIDEventSetSenderID");
        digitizer_info = dlsym(RTLD_DEFAULT, "BKSHIDEventSetDigitizerInfo");
    }
    if (set_sender) set_sender(hand, 0x000000010000a5b1ULL);
    UIWindow *win = sable_key_window();
    uint32_t ctx = win ? MSG(uint32_t)(win, sel_registerName("_contextId")) : 0;
    if (digitizer_info && ctx) digitizer_info(hand, ctx, 0, 0, NULL, 0, 0);
    MSG(void, id)(UIApplication.sharedApplication, sel_registerName("_enqueueHIDEvent:"), (__bridge id)hand);
    CFRunLoopWakeUp(CFRunLoopGetMain());
    CFRelease(f);
    CFRelease(hand);
}

static void *sable_test_scroll_thread(void *arg) {
    double v[7] = {0};
    if (sscanf(getenv("SABLE_AGENT_TEST_SCROLL"), "%lf,%lf,%lf,%lf,%lf,%lf,%lf", &v[0], &v[1], &v[2], &v[3], &v[4], &v[5], &v[6]) != 7) {
        sable_log(@"test scroll: SABLE_AGENT_TEST_SCROLL=tapX,tapY,x,y0,y1,ms,repeats");
        return NULL;
    }
    while (!sable_frames) usleep(100000);
    usleep(2000000);
    void (^post)(int, double, double) = ^(int phase, double x, double y) {
        dispatch_async(dispatch_get_main_queue(), ^{ sable_test_hid(phase, x, y); });
    };
    if (v[0] > 0) {
        unsigned long before = sable_frames;
        double t = CACurrentMediaTime();
        post(0, v[0], v[1]);
        usleep(80000);
        post(2, v[0], v[1]);
        // wait for the tab switch to show, then for it to settle
        while (sable_frames == before && CACurrentMediaTime() - t < 20) usleep(50000);
        sable_log([NSString stringWithFormat:@"test scroll: tab switched after %.0f ms", 1000 * (CACurrentMediaTime() - t)]);
        usleep((useconds_t)(env_double("SABLE_AGENT_TEST_SETTLE_MS", 6000) * 1000));
    }
    int steps = (int)(v[5] / 8);
    for (int r = 0; r < (int)v[6]; r++) {
        double a = r % 2 ? v[4] : v[3], b = r % 2 ? v[3] : v[4];
        unsigned long f0 = sable_frames;
        double t0 = CACurrentMediaTime();
        post(0, v[2], a);
        for (int i = 1; i <= steps; i++) {
            usleep(8000);
            post(1, v[2], a + (b - a) * i / steps);
        }
        post(2, v[2], b);
        double t1 = CACurrentMediaTime();
        unsigned long f1 = sable_frames;
        usleep(1500000); // momentum (deceleration) after release
        double t2 = CACurrentMediaTime();
        sable_log([NSString stringWithFormat:@"test scroll %d: %lu frames during the %.0f ms drag (%.1f fps), %lu frames in the %.0f ms after release",
                   r, f1 - f0, 1000 * (t1 - t0), (f1 - f0) / (t1 - t0), sable_frames - f1, 1000 * (t2 - t1)]);
    }
    return NULL;
}

// SABLE_AGENT_TEST_TAPS="x,y,count,interval_ms": after the first frame, tap
// (x, y) `count` times, one tap every interval (continuous animation), and log
// frames presented per second over the burst.
static void *sable_test_taps_thread(void *arg) {
    double v[4] = {0};
    if (sscanf(getenv("SABLE_AGENT_TEST_TAPS"), "%lf,%lf,%lf,%lf", &v[0], &v[1], &v[2], &v[3]) != 4) return NULL;
    while (!sable_frames) usleep(100000);
    usleep(3000000);
    unsigned long f0 = sable_frames;
    double t0 = CACurrentMediaTime();
    double x = v[0], y = v[1];
    for (int i = 0; i < (int)v[2]; i++) {
        dispatch_async(dispatch_get_main_queue(), ^{ sable_test_hid(0, x, y); });
        usleep((useconds_t)(v[3] * 500));
        dispatch_async(dispatch_get_main_queue(), ^{ sable_test_hid(2, x, y); });
        usleep((useconds_t)(v[3] * 500));
    }
    double t1 = CACurrentMediaTime();
    sable_log([NSString stringWithFormat:@"test taps: %lu frames presented in %.0f ms of continuous tapping (%.1f fps)",
               sable_frames - f0, 1000 * (t1 - t0), (sable_frames - f0) / (t1 - t0)]);
    return NULL;
}


// SABLE_AGENT_HITCH=1: log main-thread stalls (gaps over 50 ms between run
// loop callbacks while the loop is awake) with the activity that ended them.
static void sable_hitch_monitor(void) {
    if (!getenv("SABLE_AGENT_HITCH")) return;
    static double last;
    static BOOL sleeping;
    CFRunLoopObserverRef o = CFRunLoopObserverCreateWithHandler(NULL, kCFRunLoopAllActivities, true, 0,
        ^(CFRunLoopObserverRef obs, CFRunLoopActivity act) {
            double now = CACurrentMediaTime();
            if (last && !sleeping && now - last > 0.05)
                sable_log([NSString stringWithFormat:@"hitch: main thread busy %.0f ms (until activity %lu)", 1000 * (now - last), (unsigned long)act]);
            sleeping = act == kCFRunLoopBeforeWaiting;
            last = now;
        });
    CFRunLoopAddObserver(CFRunLoopGetMain(), o, kCFRunLoopCommonModes);
}

static void sable_start_test_scroll(void) {
    sable_hitch_monitor();
    if (getenv("SABLE_AGENT_TEST_TAPS")) {
        pthread_t tt;
        pthread_create(&tt, NULL, sable_test_taps_thread, NULL);
        pthread_detach(tt);
    }
    if (!getenv("SABLE_AGENT_TEST_SCROLL")) return;
    pthread_t t;
    pthread_create(&t, NULL, sable_test_scroll_thread, NULL);
    pthread_detach(t);
}


// Animations run in the compositor, not in the app: while CARenderer says a
// next frame is due (nextFrameTime), render then, at most at the refresh rate.
static void sable_render(void);
// Frame grid slots: slot k is [k - 0.1, k + 0.9) periods, so a wakeup up to a
// tenth of a period before its tick counts as that tick.
static double sable_period(void) {
    static double p;
    if (!p) p = 1.0 / env_double("SABLE_REFRESH_RATE", 60);
    return p;
}
static long sable_grid_slot(double t) { return (long)floor(t / sable_period() + 0.1); }
// Input that arrived after the last frame is answered at once, off the grid,
// once that frame is this old: a tap during an animation does not wait up to
// a period for the next tick (a variable-refresh display does the same).
static _Atomic double sable_input_arrived;
static const double sable_input_min_gap = 0.004;
static double sable_grid_tick(long slot) { return slot * sable_period(); }
static void sable_schedule_next_frame(void) {
    static CFRunLoopTimerRef timer;
    // CARenderUpdateGetNextTime can report no next frame for a frame that
    // rendered nothing while an animation is still running: keep polling at
    // the refresh rate for a few frames after one was last due.
    static int grace;
    double next = sable_next_frame;
    if (next < 1e30) grace = 6;
    else if (grace > 0) {
        grace--;
        next = CACurrentMediaTime();
    }
    static int logged;
    if (getenv("SABLE_AGENT_STATS") && next < 1e30 && logged++ < 8)
        sable_log([NSString stringWithFormat:@"next frame time %f (now %f)", next, CACurrentMediaTime()]);
    if (!(next < 1e30) || next <= 0) return;
    double now = CACurrentMediaTime();
    // On the display's frame grid (vsync): the first grid tick after the
    // frame that was last rendered, never one period after it began. Timer
    // wakeups are a little late; measured from the last frame, each late
    // wakeup would push every later frame back (60 fps became 50-58).
    double at = fmax(next, sable_grid_tick(sable_grid_slot(sable_last_frame) + 1));
    if (!timer) {
        timer = CFRunLoopTimerCreateWithHandler(NULL, 1e30, 1e30, 0, 0, ^(CFRunLoopTimerRef t) {
            @autoreleasepool { sable_render(); }
        });
        CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
    }
    CFRunLoopTimerSetNextFireDate(timer, CFAbsoluteTimeGetCurrent() + (at - now));
}

// Density benchmark only. The 40 one-point cells encode a guard byte and
// the FIFO sequence. Change them only after UIKit delivers this touch-down.
static CALayer *sable_tap_marker;
static uint32_t sable_marker_sequence;
static double sable_marker_timestamp;
static void (*sable_original_send_event)(UIWindow *, SEL, UIEvent *);

static void sable_mark_delivered_touch(UIWindow *window, SEL sel, UIEvent *event) {
    sable_original_send_event(window, sel, event);
    if (!sable_marker_sequence || window.layer != sable_tap_marker.superlayer) return;
    for (UITouch *touch in event.allTouches) {
        if (touch.phase != UITouchPhaseBegan || fabs(touch.timestamp - sable_marker_timestamp) > 0.000001) continue;
        uint64_t code = ((uint64_t)0xa7 << 32) | sable_marker_sequence;
        sable_marker_sequence = 0;
        uint8_t cells[40];
        for (int i = 0; i < 40; i++) cells[i] = (code >> (39 - i)) & 1 ? 255 : 0;
        CFDataRef data = CFDataCreate(NULL, cells, sizeof cells);
        CGDataProviderRef provider = CGDataProviderCreateWithCFData(data);
        CGColorSpaceRef gray = CGColorSpaceCreateDeviceGray();
        CGImageRef image = CGImageCreate(40, 1, 8, 8, 40, gray, (CGBitmapInfo)kCGImageAlphaNone, provider, NULL, false, kCGRenderingIntentDefault);
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        sable_tap_marker.contents = (__bridge id)image;
        [CATransaction commit];
        CGImageRelease(image);
        CGColorSpaceRelease(gray);
        CGDataProviderRelease(provider);
        CFRelease(data);
        break;
    }
}

static void sable_install_tap_marker(UIWindow *window) {
    const char *enabled = getenv("SABLE_AGENT_TEST_TAP_RESPONSE");
    if (sable_tap_marker || !enabled || strcmp(enabled, "1")) return;
    sable_tap_marker = [CALayer layer];
    sable_tap_marker.frame = CGRectMake(230, 423, 40, 4);
    sable_tap_marker.magnificationFilter = kCAFilterNearest;
    [window.layer addSublayer:sable_tap_marker];
    Method m = class_getInstanceMethod(UIWindow.class, @selector(sendEvent:));
    sable_original_send_event = (void *)method_setImplementation(m, (IMP)sable_mark_delivered_touch);
}

// SABLE_AGENT_TEST_ANIMATION=small|full: a compositor animation for frame-rate
// measurements (small: a 60 pt square moving across; full: the whole window
// pulsing in opacity, so every frame is a full frame). Test mode only.
static void sable_test_animation(UIWindow *win) {
    const char *kind = getenv("SABLE_AGENT_TEST_ANIMATION");
    if (!kind) return;
    CALayer *l = [CALayer layer];
    BOOL full = !strcmp(kind, "full");
    if (!strcmp(kind, "small")) sable_install_tap_marker(win);
    l.frame = full ? win.bounds : CGRectMake(20, 150, 60, 60);
    l.backgroundColor = UIColor.systemRedColor.CGColor;
    l.opacity = full ? 0.5 : 1;
    [win.layer addSublayer:l];
    CABasicAnimation *a = [CABasicAnimation animationWithKeyPath:full ? @"opacity" : @"position.x"];
    a.fromValue = full ? @0.1 : @50;
    a.toValue = full ? @0.9 : @(win.bounds.size.width - 50);
    a.duration = 1.0;
    a.autoreverses = YES;
    a.repeatCount = HUGE_VALF;
    [l addAnimation:a forKey:@"sable-test"];
    sable_log([NSString stringWithFormat:@"test animation: %s", kind]);
}

// The interface orientation frames are drawn for. In landscape UIKit lays the
// window out landscape (the scene's frame stays the display's), so the frame
// buffer turns landscape too: width and height swap, the same bytes, and the
// display's root and host layers take the landscape size. Frames are what
// the Simulator's screenshots show: the app upright.
static long sable_published_orientation = 1;
static long sable_drawn_orientation = 1;
static BOOL sable_is_landscape(long o) { return o == 3 || o == 4; }
static void sable_apply_orientation(double scale, UIInterfaceOrientation o) {
    if (o == UIInterfaceOrientationUnknown) return;
    if (o == sable_drawn_orientation) return;
    BOOL land = sable_is_landscape(o), was = sable_is_landscape(sable_drawn_orientation);
    sable_drawn_orientation = o;
    if (land == was) return;
    size_t pw = (size_t)sable_device().pw, ph = (size_t)sable_device().ph;
    sable_w = land ? ph : pw;
    sable_h = land ? pw : ph;
    sable_stride = sable_w * 4;
    memset(sable_pixels, 0, sable_stride * sable_h);
    if (sable_ctx) {
        CGContextRelease(sable_ctx);
        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        sable_ctx = CGBitmapContextCreate(sable_pixels, sable_w, sable_h, 8, sable_stride, cs,
                                          kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
        CGColorSpaceRelease(cs);
    }
    if (sable_display_root) {
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        sable_display_root.bounds = CGRectMake(0, 0, sable_w, sable_h);
        sable_display_host.bounds = CGRectMake(0, 0, sable_w / scale, sable_h / scale);
        [CATransaction commit];
        [CATransaction flush];
        for (int i = 0; i < sable_nbands; i++)
            MSG(void, CGRect)(sable_bands[i].car, sel_registerName("setBounds:"), CGRectMake(0, 0, sable_w, sable_h));
    }
    sable_log([NSString stringWithFormat:@"display: %s frames, %zux%zu", land ? "landscape" : "portrait", sable_w, sable_h]);
}

static void sable_dump_display(UIWindow *w);
static void sable_render(void) {
    UIWindow *win = sable_key_window();
    if (!win) return;
    sable_glass_sync();
    double scale = sable_device().scale;
    if (sable_ctx) sable_apply_orientation(scale, win.windowScene.interfaceOrientation);
    BOOL turned = sable_drawn_orientation != sable_published_orientation;
    sable_status_bar_update(win);
    if (!sable_ctx) {
        sable_w = (size_t)sable_device().pw;
        sable_h = (size_t)sable_device().ph;
        // tell Sable the screen, for input bounds (points)
        sable_call(5, (long)sable_w, (long)sable_h, (long)(scale * 1000), 1); // display(); supports input receipts
        sable_stride = sable_w * 4;
        sable_pixels = calloc(sable_stride * sable_h, 1);
        sable_last = calloc(sable_stride * sable_h, 1);
        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        sable_ctx = CGBitmapContextCreate(sable_pixels, sable_w, sable_h, 8, sable_stride, cs,
                                          kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
        CGColorSpaceRelease(cs);
    }
    // QuartzCore's own compositor on the CPU, unless SABLE_RENDERER=cg asks
    // for -[CALayer renderInContext:] (CoreGraphics; no backdrops or glass)
    if (!getenv("SABLE_RENDERER") || strcmp(getenv("SABLE_RENDERER"), "cg")) {
        static BOOL tried;
        if (!sable_car && !tried) {
            tried = YES;
            sable_car_setup(win, sable_pixels, sable_w, sable_h, scale);
        }
        if (sable_car) {
            // at most one frame per display refresh (grid slot)
            double now = CACurrentMediaTime();
            BOOL input = sable_input_arrived > sable_last_frame && now - sable_last_frame >= sable_input_min_gap;
            if (sable_frames && !turned && !input && sable_grid_slot(now) <= sable_grid_slot(sable_last_frame)) {
                sable_next_frame = sable_grid_tick(sable_grid_slot(sable_last_frame) + 1);
                sable_schedule_next_frame();
                return;
            }
            double t0 = CACurrentMediaTime();
            sable_composite_keyboard();
            CGRect dirty = sable_car_render();
            // only a frame that changed something takes its grid slot
            if (!CGRectIsEmpty(dirty) || !sable_frames) sable_last_frame = t0;
            double ms = 1000 * (CACurrentMediaTime() - t0);
            if (getenv("SABLE_AGENT_STATS") && !CGRectIsEmpty(dirty)) {
                sable_log([NSString stringWithFormat:@"ca frame: dirty %@ in %.1f ms (%d band%s) at %.4f", NSStringFromCGRect(dirty), ms,
                           sable_bands_used, sable_bands_used == 1 ? "" : "s", t0]);
                static double win_start;
                static unsigned long win_frames;
                double now = CACurrentMediaTime();
                if (!win_start) win_start = now;
                win_frames++;
                if (now - win_start >= 2) {
                    malloc_statistics_t ms = {0};
                    malloc_zone_statistics(NULL, &ms);
                    sable_log([NSString stringWithFormat:@"ca fps: %.1f over %.1f s; guest malloc in use %zu KB", win_frames / (now - win_start),
                               now - win_start, ms.size_in_use / 1024]);
                    win_start = now;
                    win_frames = 0;
                }
            }
            if (CGRectIsEmpty(dirty) && sable_frames && !turned) {
                sable_schedule_next_frame();
                return;
            }
            CGRect px = CGRectIntegral(dirty);
            sable_schedule_next_frame();
            if (turned) {
                sable_call(8, sable_drawn_orientation, 0, 0, 0);
                sable_published_orientation = sable_drawn_orientation;
            }
            long n = sable_frames ? sable_call8(0, (long)sable_pixels, (long)sable_w, (long)sable_h, (long)sable_stride, (long)px.origin.x,
                                                (long)px.origin.y, (long)px.size.width, (long)px.size.height)
                                  : sable_call(0, (long)sable_pixels, (long)sable_w, (long)sable_h, (long)sable_stride);
            sable_frames++;
            if (sable_frames == 1) {
                sable_log([NSString stringWithFormat:@"first frame presented at %.0f ms (#%ld, %zux%zu, ca renderer)", sable_ms(), n, sable_w, sable_h]);
                if (getenv("SABLE_AGENT_DUMP")) {
                    sable_log([NSString stringWithFormat:@"dump window %@ safeArea %@", win, NSStringFromUIEdgeInsets(win.safeAreaInsets)]);
                    sable_log([NSString stringWithFormat:@"dump traits %@ device idiom %ld", win.traitCollection, (long)UIDevice.currentDevice.userInterfaceIdiom]);
                    {
                        id ldr = MSG(id)(objc_getClass("_UIApplicationConfigurationLoader"), sel_registerName("sharedLoader"));
                        id ic = MSG(id)(ldr, sel_registerName("applicationInitializationContext"));
                        sable_log([NSString stringWithFormat:@"dump init context local=%d device=%@", MSG(BOOL)(ldr, sel_registerName("usesLocalInitializationContext")),
                                   MSG(id)(ic, sel_registerName("deviceContext"))]);
                        id app = UIApplication.sharedApplication;
                        id fbs = MSG(id)(win.windowScene, sel_registerName("_FBSScene"));
                        id st = MSG(id)(fbs, sel_registerName("settings"));
                        sable_log([NSString stringWithFormat:@"dump classic app=%@ settings=%@",
                                   [app respondsToSelector:sel_registerName("_classicMode")] ? @(MSG(long)(app, sel_registerName("_classicMode"))) : @"-",
                                   st]);
                    }
                    {
                        CFTypeRef (*mg)(CFStringRef, void *) = dlsym(RTLD_DEFAULT, "MGCopyAnswer");
                        for (NSString *k in @[@"DeviceClassNumber", @"DeviceClass", @"ProductType", @"HWModelStr", @"DeviceName"])
                            sable_log([NSString stringWithFormat:@"dump MG %@ = %@", k, mg ? (__bridge_transfer id)mg((__bridge CFStringRef)k, NULL) : nil]);
                    }
                    sable_dump_display(win);
                    sable_log([NSString stringWithFormat:@"dump hierarchy %@", MSG(id)(win, sel_registerName("recursiveDescription"))]);
                }
            }
            return;
        }
    }
    // Render only when the window's CAContext committed since the last render:
    // display link ticks and other wakeups that change nothing cost nothing.
    static unsigned long last_seed;
    static unsigned long skipped;
    {
        unsigned long seed = sable_commit_seed();
        if (sable_frames && !turned && seed == last_seed && !getenv("SABLE_AGENT_ALWAYS_RENDER")) {
            skipped++;
            return;
        }
    }
    static unsigned long renders;
    static double render_s, since;
    double t0 = CACurrentMediaTime();
    if (getenv("SABLE_AGENT_STATS")) {
        if (!since) since = t0;
        if (t0 - since >= 10) {
            sable_log([NSString stringWithFormat:@"stats: %lu renders (%lu skipped: no commit in %lu contexts), %lu frames presented, %.1f ms per render, %.0f%% of a core rendering",
                       renders, skipped, (unsigned long)sable_contexts.count, sable_frames, renders ? 1000 * render_s / renders : 0, 100 * render_s / (t0 - since)]);
            renders = 0;
            render_s = 0;
            since = t0;
        }
    }
    renders++;
    memset(sable_pixels, 0, sable_w * sable_h * 4);
    CGContextSaveGState(sable_ctx);
    // UIKit's coordinate system: origin top-left, points scaled to pixels
    CGContextTranslateCTM(sable_ctx, 0, sable_h);
    CGContextScaleCTM(sable_ctx, scale, -scale);
    // An explicit transaction: rendering must not leave an implicit one open
    // (CoreAnimation would wake the run loop to commit it, and the next
    // BeforeWaiting would render again, forever).
    [CATransaction begin];
    [win.layer renderInContext:sable_ctx];
    [sable_visible_keyboard().layer renderInContext:sable_ctx];
    [CATransaction commit];
    last_seed = sable_commit_seed(); // after our own (empty) commit
    CGContextRestoreGState(sable_ctx);
    BOOL same = sable_frames && !turned && !memcmp(sable_pixels, sable_last, sable_stride * sable_h);
    render_s += CACurrentMediaTime() - t0;
    if (same) return;
    memcpy(sable_last, sable_pixels, sable_stride * sable_h);
    if (turned) {
        sable_call(8, sable_drawn_orientation, 0, 0, 0);
        sable_published_orientation = sable_drawn_orientation;
    }
    long n = sable_call(0, (long)sable_pixels, (long)sable_w, (long)sable_h, (long)sable_stride);
    sable_frames++;
    if (sable_frames == 1) {
        sable_log([NSString stringWithFormat:@"first frame presented at %.0f ms (#%ld, %zux%zu)", sable_ms(), n, sable_w, sable_h]);
        if (getenv("SABLE_AGENT_DUMP")) {
            UIWindowScene *ws = win.windowScene;
            id fbs = MSG(id)(ws, sel_registerName("_FBSScene"));
            sable_log([NSString stringWithFormat:@"dump settings %@\nwindow %@ safeArea %@", MSG(id)(fbs, sel_registerName("settings")),
                       win, NSStringFromUIEdgeInsets(win.safeAreaInsets)]);
            sable_log([NSString stringWithFormat:@"dump traits %@", win.traitCollection]);
            sable_dump_display(win);
            sable_log([NSString stringWithFormat:@"dump hierarchy %@", MSG(id)(win, sel_registerName("recursiveDescription"))]);
        }
    }
}


static void sable_dump_display(UIWindow *w) {
    {
        id e = MSG(id)(objc_getClass("UISApplicationSupportDisplayEdgeInfo"), sel_registerName("defaultDisplayEdgeInfo"));
        sable_log([NSString stringWithFormat:@"dump default edge info %@", e]);
    }
    // what UIKit made of the display: screen kind, corner radius, bounding
    // path, and the launch display context's edge values
    NSMutableString *b = [NSMutableString string];
    for (NSString *k in @[@"_isEmbeddedScreen", @"_isExternal", @"_isMainScreen", @"_isRotatable"])
        [b appendFormat:@" %@=%d", k, MSG(BOOL)(w.screen, NSSelectorFromString(k))];
    id provider = MSG(id)(w.screen, sel_registerName("_displayInfoProvider"));
    sable_log([NSString stringWithFormat:@"dump screen%@ corner=%@ boundingPath=%@ homeAffordanceAllowance=%g main=%d", b,
               [w.screen valueForKey:@"_displayCornerRadius"], [MSG(id)(w, sel_registerName("_boundingPath")) class],
               MSG(double)(provider, sel_registerName("homeAffordanceOverlayAllowance")), w.screen == UIScreen.mainScreen]);
}

// Main-thread receipts wait for the render pass after UIKit handles the event.
static NSMutableArray<NSNumber *> *sable_render_receipts;
static void sable_start_frames(void) {
    // after CoreAnimation's own commit observer (order 2000000)
    CFRunLoopObserverRef o = CFRunLoopObserverCreateWithHandler(NULL, kCFRunLoopBeforeWaiting, true, 2000100,
        ^(CFRunLoopObserverRef obs, CFRunLoopActivity act) {
            @autoreleasepool {
                sable_render();
                for (NSNumber *receipt in sable_render_receipts) sable_call(7, receipt.unsignedIntValue, 0, 0, 0);
                [sable_render_receipts removeAllObjects];
            }
        });
    CFRunLoopAddObserver(CFRunLoopGetMain(), o, kCFRunLoopCommonModes);
}


// --- 3. input ---
// Touches become IOHIDEvent digitizer events, as backboardd delivers fingers
// on the display: a hand event with one finger child per touch, display
// integrated, targeted at the key window's CAContext. Keys become HID
// keyboard events (usage page 7), as from a hardware keyboard. Both go in
// through -[UIApplication _enqueueHIDEvent:], UIKit's own HID event queue, so
// the event fetcher, UIEventDispatcher, hit testing, gesture recognizers,
// UIControl tracking and the keyboard/text input system all run as on the
// device. Home and lock change the scene's foreground state and orientation
// changes its interface orientation, as SpringBoard does.
typedef const void *HIDEvent;
static struct {
    HIDEvent (*digitizer)(CFAllocatorRef, uint64_t, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t, double, double, double, double,
                          double, Boolean, Boolean, uint32_t);
    HIDEvent (*finger)(CFAllocatorRef, uint64_t, uint32_t, uint32_t, uint32_t, double, double, double, double, double, Boolean, Boolean,
                       uint32_t);
    HIDEvent (*keyboard)(CFAllocatorRef, uint64_t, uint32_t, uint32_t, Boolean, uint32_t);
    void (*append)(HIDEvent, HIDEvent, uint32_t);
    void (*set_int)(HIDEvent, uint32_t, long);
    void (*set_sender)(HIDEvent, uint64_t);
    void (*digitizer_info)(HIDEvent, uint32_t, uint8_t, uint8_t, CFStringRef, double, float);
} hid;
static const uint64_t sable_sender = 0x000000010000a5b1ULL;

static BOOL sable_hid_load(void) {
    if (!hid.digitizer) {
        hid.digitizer = dlsym(RTLD_DEFAULT, "IOHIDEventCreateDigitizerEvent");
        hid.finger = dlsym(RTLD_DEFAULT, "IOHIDEventCreateDigitizerFingerEvent");
        hid.keyboard = dlsym(RTLD_DEFAULT, "IOHIDEventCreateKeyboardEvent");
        hid.append = dlsym(RTLD_DEFAULT, "IOHIDEventAppendEvent");
        hid.set_int = dlsym(RTLD_DEFAULT, "IOHIDEventSetIntegerValue");
        hid.set_sender = dlsym(RTLD_DEFAULT, "IOHIDEventSetSenderID");
        hid.digitizer_info = dlsym(RTLD_DEFAULT, "BKSHIDEventSetDigitizerInfo");
    }
    if (!hid.digitizer || !hid.finger || !hid.append || !hid.set_int || !hid.keyboard) {
        sable_log(@"input: IOHIDEvent functions not found");
        return NO;
    }
    return YES;
}

static void sable_enqueue(HIDEvent e) {
    MSG(void, id)(UIApplication.sharedApplication, sel_registerName("_enqueueHIDEvent:"), (__bridge id)e);
    CFRunLoopWakeUp(CFRunLoopGetMain());
}

enum { PHASE_BEGAN = 1, PHASE_MOVED = 2, PHASE_ENDED = 3, PHASE_CANCELLED = 4 };

static double sable_ticks_ms(uint64_t t) {
    static mach_timebase_info_data_t tb;
    if (!tb.denom) mach_timebase_info(&tb);
    return (double)t * tb.numer / tb.denom / 1e6;
}

// One digitizer report: n fingers (identities 2..n+1) all in the same phase.
static void sable_inject_touches(uint64_t now, int phase, int n, const double *xs, const double *ys) {
    if (!sable_hid_load() || n < 1 || n > 5) return;
    const uint32_t range = 1, touch = 2, position = 4, cancel = 0x80;
    BOOL down = phase == PHASE_BEGAN || phase == PHASE_MOVED;
    uint32_t mask = phase == PHASE_BEGAN ? (range | touch | position)
                  : phase == PHASE_MOVED ? position
                  : phase == PHASE_ENDED ? (range | touch)
                                         : (range | touch | cancel);
    HIDEvent hand = hid.digitizer(kCFAllocatorDefault, now, 3 /* hand */, 0, 0, mask, 0, 0, 0, 0, 0, 0, down, down, 0);
    for (int i = 0; i < n; i++) {
        HIDEvent f = hid.finger(kCFAllocatorDefault, now, (uint32_t)i + 1, (uint32_t)i + 2, mask, xs[i], ys[i], 0, down ? 1.0 : 0, 0,
                                down, down, 0);
        hid.append(hand, f, 0);
        CFRelease(f);
    }
    hid.set_int(hand, (11 << 16) | 25, 1); // kIOHIDEventFieldDigitizerIsDisplayIntegrated
    if (hid.set_sender) hid.set_sender(hand, sable_sender);
    UIWindow *win = sable_key_window();
    static __weak UIWindow *touchWindow;
    if (phase == PHASE_BEGAN) {
        UIWindow *keyboard = sable_visible_keyboard();
        if (keyboard && [keyboard hitTest:CGPointMake(xs[0], ys[0]) withEvent:nil]) win = keyboard;
        touchWindow = win;
    } else if (touchWindow) win = touchWindow;
    uint32_t ctx = win && [win respondsToSelector:sel_registerName("_contextId")] ? MSG(uint32_t)(win, sel_registerName("_contextId")) : 0;
    if (hid.digitizer_info && ctx) hid.digitizer_info(hand, ctx, 0, 0, NULL, 0, 0);
    sable_enqueue(hand);
    CFRelease(hand);
    if (getenv("SABLE_AGENT_LOG_INPUT"))
        sable_log([NSString stringWithFormat:@"touch phase %d x%d at (%g, %g) t=%.2f ms now=%.2f ms context %u window %@ key %@", phase, n, xs[0], ys[0],
                   sable_ticks_ms(now), sable_ticks_ms(mach_absolute_time()), ctx, win.class, win.windowScene.keyWindow.class]);
}

// A hardware keyboard key (HID usage page 7). The IOHIDEvent is turned into
// UIKit's UIPhysicalKeyboardEvent by UIKit itself (-_setHIDEvent:keyboard:,
// translated through the GraphicsServices keyboard UIKit keeps for this
// sender and layout) and handed to UIKit's key-press handling, which routes it
// to key commands, -pressesBegan: and the first responder's text input, as
// it does for keys from a hardware keyboard. (Enqueued like touches, a key
// event from a sender without a registered keyboard device is dropped.)
// Under Sable the text itself is delivered through UIKeyInput (see below).
// -1 unknown, 1 UIKit's keyboard inserts a key's text itself, 0 it does not
static int sable_uikit_inserts_text = -1;

// The responder's text and caret, to see whether a key changed them; nil when
// the responder does not expose its text (UITextInput).
static NSString *sable_text_state(id r) {
    if (![r conformsToProtocol:@protocol(UITextInput)]) return nil;
    id<UITextInput> ti = r;
    UITextRange *all = [ti textRangeFromPosition:ti.beginningOfDocument toPosition:ti.endOfDocument];
    NSString *text = all ? [ti textInRange:all] : nil;
    UITextRange *sel = ti.selectedTextRange;
    NSInteger caret = sel ? [ti offsetFromPosition:ti.beginningOfDocument toPosition:sel.start] : -1;
    return [NSString stringWithFormat:@"%ld|%@", (long)caret, text ?: @""];
}

static void sable_track_event(uint64_t when, uint32_t receipt);
static BOOL sable_inject_key(uint64_t when, uint32_t usage, BOOL down, uint32_t receipt) {
    if (!sable_hid_load()) return NO;
    UIApplication *app = UIApplication.sharedApplication;
    SEL kbSel = sel_registerName("GSKeyboardForHWLayout:senderID:forceRebuild:createIfNeeded:");
    SEL evSel = sel_registerName("_physicalKeyboardEventForWindow:");
    SEL pressSel = sel_registerName("_handleKeyboardPressEvent:");
    HIDEvent k = hid.keyboard(kCFAllocatorDefault, when, 7, usage, down, 0);
    if (hid.set_sender) hid.set_sender(k, sable_sender);
    UIWindow *win = sable_key_window();
    BOOL synchronous = [app respondsToSelector:kbSel] && [app respondsToSelector:evSel] && [app respondsToSelector:pressSel] && win;
    if (synchronous) {
        NSString *layout = @(getenv("SABLE_KEYBOARD_LAYOUT") ?: "US");
        void *kb = MSG(void *, id, uint64_t, BOOL, BOOL)(app, kbSel, layout, sable_sender, NO, YES);
        id ev = MSG(id, id)(app, evSel, win);
        MSG(void, id, void *)(ev, sel_registerName("_setHIDEvent:keyboard:"), (__bridge id)k, kb);
        NSString *text = MSG(id)(ev, sel_registerName("_modifiedInput"));
        BOOL isDelete = MSG(BOOL)(ev, sel_registerName("_isDeleteKey"));
        long mods = MSG(long)(ev, sel_registerName("_modifierFlags"));
        BOOL deliver = down && getenv("SABLE_AGENT_HOST") && !(mods & (UIKeyModifierCommand | UIKeyModifierControl));
        id r = deliver ? MSG(id)(app, sel_registerName("_responderForKeyEvents")) : nil;
        NSString *before = sable_uikit_inserts_text == 0 ? nil : sable_text_state(r);
        MSG(void, id)(app, pressSel, ev);
        // Whether UIKit's keyboard turns the key into text depends on the
        // runtime: on iOS 27, without the keyboard's input manager (the InputUI
        // process) it inserts nothing; on iOS 26 it inserts the text itself,
        // inside -_handleKeyboardPressEvent:. So the agent looks: it delivers
        // the key's text through UIKeyInput, as the keyboard would at the end,
        // only when UIKit left the responder's text as it was. The first
        // printable key on a responder that exposes its text settles it.
        if (deliver && [r conformsToProtocol:@protocol(UIKeyInput)] && sable_uikit_inserts_text != 1) {
            NSString *t = [text isEqual:@"\r"] ? @"\n" : text;
            BOOL printable = !isDelete && t.length && ![t isEqual:@"\n"];
            if (before && ![before isEqual:sable_text_state(r)]) {
                sable_log(@"input: UIKit's keyboard inserts text itself on this runtime; the agent does not");
                sable_uikit_inserts_text = 1;
            } else {
                if (printable && before) sable_uikit_inserts_text = 0;
                // Ask first, as UIKeyboardImpl does: for a newline this is where
                // a text field runs -textFieldShouldReturn: and EditingDidEndOnExit.
                SEL ask = sel_registerName("keyboardInput:shouldInsertText:isMarkedText:");
                BOOL insert = YES;
                if (!isDelete && t.length && [r respondsToSelector:ask])
                    insert = MSG(BOOL, id, id, BOOL)(r, ask, r, t, NO);
                if (isDelete)
                    [(id<UIKeyInput>)r deleteBackward];
                else if (t.length && insert)
                    [(id<UIKeyInput>)r insertText:t];
            }
        }
        if (getenv("SABLE_AGENT_LOG_INPUT"))
            sable_log([NSString stringWithFormat:@"key event input=%@ delete=%d mods=%lx", text, isDelete, mods]);
    } else {
        sable_log(@"input: UIKit's physical keyboard path is missing; enqueuing the key event");
        if (receipt) sable_track_event(when, receipt);
        sable_enqueue(k);
    }
    CFRelease(k);
    if (getenv("SABLE_AGENT_LOG_INPUT")) sable_log([NSString stringWithFormat:@"key 0x%x %s", usage, down ? "down" : "up"]);
    return synchronous;
}

// Consumer-page buttons (volume): delivered as HID like the hardware's.
static void sable_inject_consumer(uint32_t usage, BOOL down) {
    if (!sable_hid_load()) return;
    HIDEvent k = hid.keyboard(kCFAllocatorDefault, mach_absolute_time(), 0x0C, usage, down, 0);
    if (hid.set_sender) hid.set_sender(k, sable_sender);
    sable_enqueue(k);
    CFRelease(k);
}

static id sable_main_scene(void) {
    id manager = MSG(id)(cls("FBSceneManager"), sel_registerName("sharedInstance"));
    if (!manager || ![manager respondsToSelector:sel_registerName("sceneWithIdentifier:")]) return nil;
    return MSG(id, id)(manager, sel_registerName("sceneWithIdentifier:"), @"sable-main-scene");
}

// Change the scene's settings the way SpringBoard does (foreground state,
// interface orientation).
static BOOL sable_update_scene(void (^change)(id settings)) {
    id scene = sable_main_scene();
    if (!scene) {
        sable_log(@"input: no scene to update");
        return NO;
    }
    if ([scene respondsToSelector:sel_registerName("updateSettingsWithBlock:")]) {
        MSG(void, id)(scene, sel_registerName("updateSettingsWithBlock:"), change);
        return YES;
    }
    if ([scene respondsToSelector:sel_registerName("updateSettings:withTransitionContext:")]) {
        id m = [MSG(id)(scene, sel_registerName("settings")) mutableCopy];
        change(m);
        MSG(void, id, id)(scene, sel_registerName("updateSettings:withTransitionContext:"), m, nil);
        return YES;
    }
    sable_log(@"input: the scene cannot be updated");
    return NO;
}

static BOOL sable_foreground = YES;
static void sable_set_foreground(BOOL fg) {
    if (fg == sable_foreground) return;
    if (sable_update_scene(^(id s) { MSG(void, BOOL)(s, sel_registerName("setForeground:"), fg); })) {
        sable_foreground = fg;
        sable_log(fg ? @"scene moved to the foreground" : @"scene moved to the background");
    }
}

enum { BUTTON_HOME = 1, BUTTON_LOCK = 2, BUTTON_VOLUME_UP = 3, BUTTON_VOLUME_DOWN = 4 };
static void sable_press_button(uint32_t code, BOOL down) {
    switch (code) {
    case BUTTON_HOME: // the press is SpringBoard's: on release, the app leaves the foreground
        if (!down) sable_set_foreground(NO);
        break;
    case BUTTON_LOCK: // lock, and on the next press, unlock back into the app
        if (!down) sable_set_foreground(!sable_foreground);
        break;
    case BUTTON_VOLUME_UP: sable_inject_consumer(0xE9, down); break;
    case BUTTON_VOLUME_DOWN: sable_inject_consumer(0xEA, down); break;
    }
}

// UIInterfaceOrientation: 1 portrait, 2 upside down, 3 landscape right (the
// home side of the device on the right), 4 landscape left. The wire codes are
// 1 portrait, 2 upside down, 3 landscape_left, 4 landscape_right: the device
// turned left (counterclockwise) or right, the Simulator's Rotate Left and
// Rotate Right. Turned left, the home side is on the right (and the Dynamic
// Island on the left): interface orientation 3.
static void sable_set_orientation(uint32_t code) {
    long o = code == 1 ? 1 : code == 2 ? 2 : code == 3 ? 3 : 4;
    // FrontBoard scene frames are in the display's space: only the
    // orientation changes, and UIKit turns its window and screen
    if (sable_update_scene(^(id s) {
            MSG(void, long)(s, sel_registerName("setInterfaceOrientation:"), o);
        }))
        sable_log([NSString stringWithFormat:@"interface orientation %ld", o]);
    sable_request_frame();
    if (getenv("SABLE_AGENT_TRACE_ROTATION"))
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_main_queue(), ^{
            UIWindow *w = sable_key_window();
            CALayer *l = w.layer;
            sable_log([NSString stringWithFormat:@"rotation: safe area %@ window frame %@ bounds %@ layer frame %@ position %@ transform %@ scene orientation %ld screen bounds %@ coordinateSpace %@",
                       NSStringFromUIEdgeInsets(w.safeAreaInsets), NSStringFromCGRect(w.frame), NSStringFromCGRect(w.bounds), NSStringFromCGRect(l.frame), NSStringFromCGPoint(l.position),
                       NSStringFromCGAffineTransform(CATransform3DGetAffineTransform(l.transform)), (long)w.windowScene.interfaceOrientation,
                       NSStringFromCGRect(w.screen.bounds), NSStringFromCGRect(w.screen.coordinateSpace.bounds)]);
        });
}

// The record Sable's wait_input fills (crate::input in Sable).
struct sable_input {
    uint32_t kind, sequence, phase, count;
    double x[5], y[5];
    uint32_t code, receipt;
    uint64_t reserved[3];
};
_Static_assert(sizeof(struct sable_input) == 128, "input record is 128 bytes");

// Events carry the time they arrived (reserved[0], mach ticks), so a busy
// main thread does not compress the timing gestures and velocities see.
// After input, commit what UIKit changed and ask for a frame. UIKit commits
// from its update cycle; under Sable that cycle can stop ticking (a text field
// with a blinking caret, scroll deceleration), which would leave the change
// unrendered until some later event.
// Called on the main thread. Coalesce rapid events into the same commit.
static void sable_after_input(uint32_t receipt) {
    static BOOL pending;
    static NSMutableArray<NSNumber *> *handled;
    if (receipt) {
        if (getenv("SABLE_AGENT_TRACE_INPUT")) sable_log([NSString stringWithFormat:@"handled input receipt %u at %.6f", receipt, CACurrentMediaTime()]);
        if (!handled) handled = [NSMutableArray array];
        [handled addObject:@(receipt)];
    }
    if (pending) return;
    pending = YES;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        pending = NO;
        @autoreleasepool {
            [sable_key_window() layoutIfNeeded];
            [CATransaction flush];
            if (handled.count) {
                if (!sable_render_receipts) sable_render_receipts = [NSMutableArray array];
                [sable_render_receipts addObjectsFromArray:handled];
                [handled removeAllObjects];
            }
        }
        sable_request_frame();
    });
}

// _enqueueHIDEvent: returns before UIKit delivers the touch. Match the tagged
// report's original HID timestamp in sendEvent:, including for a tap on blank
// space, where there may never be a changed frame.
static NSMutableDictionary<NSNumber *, NSNumber *> *sable_event_receipts;
static void sable_track_event(uint64_t when, uint32_t receipt) {
    if (!sable_event_receipts) {
        sable_event_receipts = [NSMutableDictionary dictionary];
        Method m = class_getInstanceMethod(UIApplication.class, @selector(sendEvent:));
        static void (*send)(UIApplication *, SEL, UIEvent *);
        send = (void (*)(UIApplication *, SEL, UIEvent *))method_getImplementation(m);
        method_setImplementation(m, imp_implementationWithBlock(^(UIApplication *app, UIEvent *event) {
            // UIKit exposes seconds as a double, which can round a tick on
            // opposite sides of a microsecond boundary. The underlying HID
            // report retains the injected integer timestamp.
            static uint64_t (*timestamp)(CFTypeRef);
            static dispatch_once_t once;
            dispatch_once(&once, ^{ timestamp = dlsym(RTLD_DEFAULT, "IOHIDEventGetTimeStamp"); });
            NSNumber *stamp = nil;
            if (sable_event_receipts.count && timestamp) {
                SEL selector = sel_registerName("_hidEvent");
                CFTypeRef report = [event respondsToSelector:selector] ? MSG(CFTypeRef)(event, selector) : NULL;
                if (report) stamp = @(timestamp(report));
            }
            NSNumber *done = stamp ? sable_event_receipts[stamp] : nil;
            if (done) [sable_event_receipts removeObjectForKey:stamp];
            send(app, @selector(sendEvent:), event);
            if (done) sable_after_input(done.unsignedIntValue);
        }));
    }
    NSNumber *stamp = @(when);
    sable_event_receipts[stamp] = @(receipt);
    // A backgrounded view may never receive its event.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 15 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        [sable_event_receipts removeObjectForKey:stamp];
    });
}

static void sable_dispatch_input(struct sable_input ev) {
    if (!ev.reserved[0]) ev.reserved[0] = mach_absolute_time();
    sable_input_arrived = CACurrentMediaTime(); // the render path may answer it off the frame grid
    if (getenv("SABLE_AGENT_TRACE_INPUT")) sable_log([NSString stringWithFormat:@"input kind %u phase %u at %.4f", ev.kind, ev.phase, (double)sable_input_arrived]);
    dispatch_async(dispatch_get_main_queue(), ^{
        BOOL asynchronous = ev.kind == 1;
        if (asynchronous && ev.receipt) sable_track_event(ev.reserved[0], ev.receipt);
        switch (ev.kind) {
        case 1:
            if (sable_tap_marker && ev.phase == PHASE_BEGAN) {
                sable_marker_sequence = ev.sequence;
                sable_marker_timestamp = sable_ticks_ms(ev.reserved[0]) / 1000.0;
            }
            sable_inject_touches(ev.reserved[0], (int)ev.phase, (int)ev.count, ev.x, ev.y); break;
        case 4: asynchronous = !sable_inject_key(ev.reserved[0], ev.code, ev.phase != 0, ev.receipt); break;
        case 6: sable_press_button(ev.code, ev.phase != 0); break;
        case 7: sable_set_orientation(ev.code); break;
        }
        if (getenv("SABLE_AGENT_HOST") && !(asynchronous && ev.receipt))
            sable_after_input(ev.receipt);
    });
}

// Same JSON-lines format as Sable's --input (for replay on the real
// Simulator), plus {"type":"wait","ms":N} to keep the timing.
static BOOL sable_parse_line(NSString *line, struct sable_input *ev, double *wait_ms) {
    NSData *d = [line dataUsingEncoding:NSUTF8StringEncoding];
    NSDictionary *e = d.length ? [NSJSONSerialization JSONObjectWithData:d options:0 error:nil] : nil;
    if (![e isKindOfClass:NSDictionary.class]) return NO;
    memset(ev, 0, sizeof *ev);
    NSString *type = e[@"type"];
    if ([type isEqual:@"wait"]) {
        *wait_ms = [e[@"ms"] doubleValue];
        return NO;
    }
    if ([type isEqual:@"shot"]) {
        // a screenshot point in a comparison script: say so (the host takes
        // the Simulator screenshot) and hold still meanwhile
        sable_log([NSString stringWithFormat:@"shot %@", e[@"name"]]);
        *wait_ms = 5000;
        return NO;
    }
    if ([type isEqual:@"quit"]) { ev->kind = 3; return YES; }
    if ([type isEqual:@"touch"]) {
        NSDictionary *phases = @{@"began" : @1, @"moved" : @2, @"ended" : @3, @"cancelled" : @4};
        ev->kind = 1;
        ev->phase = [phases[e[@"phase"]] unsignedIntValue];
        NSArray *pts = e[@"touches"] ?: @[ @[ e[@"x"] ?: @0, e[@"y"] ?: @0 ] ];
        for (NSArray *p in pts) {
            if (ev->count >= 5) break;
            ev->x[ev->count] = [p[0] doubleValue];
            ev->y[ev->count] = [p[1] doubleValue];
            ev->count++;
        }
        return ev->phase != 0;
    }
    if ([type isEqual:@"key"]) { ev->kind = 4; ev->code = [e[@"usage"] unsignedIntValue]; ev->phase = [e[@"down"] boolValue]; return YES; }
    if ([type isEqual:@"button"]) {
        NSDictionary *codes = @{@"home" : @1, @"lock" : @2, @"volume_up" : @3, @"volume_down" : @4};
        ev->kind = 6; ev->code = [codes[e[@"button"]] unsignedIntValue]; ev->phase = [e[@"down"] boolValue];
        return ev->code != 0;
    }
    if ([type isEqual:@"orientation"]) {
        NSDictionary *codes = @{@"portrait" : @1, @"portrait_upside_down" : @2, @"landscape_left" : @3, @"landscape_right" : @4};
        ev->kind = 7; ev->code = [codes[e[@"orientation"]] unsignedIntValue];
        return ev->code != 0;
    }
    return NO;
}

static void *sable_input_thread(void *arg) {
    // Under Sable: block in the agent's wait_input call (Sable's --input).
    // On the real Simulator (for comparisons): SABLE_AGENT_INPUT is a
    // JSON-lines file in the same format; {"type":"wait","ms":N} lines keep
    // its timing (SABLE_AGENT_INPUT_GAP_MS between other lines, default 0).
    const char *file = getenv("SABLE_AGENT_INPUT");
    if (file) {
        NSArray *lines = [[NSString stringWithContentsOfFile:@(file) encoding:NSUTF8StringEncoding error:nil] componentsSeparatedByString:@"\n"];
        usleep((useconds_t)(env_double("SABLE_AGENT_INPUT_DELAY_MS", 4000) * 1000));
        for (NSString *line in lines) {
            struct sable_input ev;
            double wait = -1;
            if (!sable_parse_line(line, &ev, &wait)) {
                if (wait > 0) usleep((useconds_t)(wait * 1000));
                continue;
            }
            if (ev.kind == 3) return NULL;
            sable_dispatch_input(ev);
            double gap = env_double("SABLE_AGENT_INPUT_GAP_MS", 0);
            if (gap > 0) usleep((useconds_t)(gap * 1000));
        }
        return NULL;
    }
    for (;;) {
        struct sable_input ev = {0};
        long kind = sable_call(3, (long)&ev, sizeof ev, 0, 0);
        if (kind == -1) {
            // an older Sable without wait_input: touches only, through wait_event
            struct { uint32_t kind, sequence; double x, y; uint64_t reserved; } rec = {0};
            kind = sable_call(1, (long)&rec, 0, 0, 0);
            if (kind != 1 && kind != 2) return NULL;
            ev = (struct sable_input){.kind = 1, .phase = kind == 1 ? PHASE_BEGAN : PHASE_ENDED, .count = 1};
            ev.x[0] = rec.x;
            ev.y[0] = rec.y;
        } else if (kind <= 0 || kind == 3) {
            return NULL; // no input, or quit
        }
        sable_dispatch_input(ev);
    }
}

static void sable_log_events(void) {
    if (!getenv("SABLE_AGENT_LOG_EVENTS")) return;
    {
        Method r = class_getInstanceMethod(objc_getClass("UIEventFetcher"), sel_registerName("_receiveHIDEvent:"));
        static void (*orig_r)(id, SEL, void *);
        orig_r = (void (*)(id, SEL, void *))method_getImplementation(r);
        method_setImplementation(r, imp_implementationWithBlock(^(id f, void *e) {
            sable_log([NSString stringWithFormat:@"fetcher receive %p on %@ t=%.3f", e, NSThread.currentThread.name ?: @"?", CACurrentMediaTime()]);
            orig_r(f, sel_registerName("_receiveHIDEvent:"), e);
        }));
        Method d = class_getInstanceMethod(objc_getClass("UIEventDispatcher"), sel_registerName("eventFetcherDidReceiveEvents:"));
        static void (*orig_d)(id, SEL, id);
        orig_d = (void (*)(id, SEL, id))method_getImplementation(d);
        method_setImplementation(d, imp_implementationWithBlock(^(id disp, id evs) {
            sable_log([NSString stringWithFormat:@"dispatcher did receive %@ on %@ main=%d t=%.3f", evs, NSThread.currentThread.name ?: @"?",
                       NSThread.isMainThread, CACurrentMediaTime()]);
            orig_d(disp, sel_registerName("eventFetcherDidReceiveEvents:"), evs);
        }));
    }
    Method m = class_getInstanceMethod(objc_getClass("UIWindow"), sel_registerName("sendEvent:"));
    static void (*orig)(id, SEL, id);
    orig = (void (*)(id, SEL, id))method_getImplementation(m);
    method_setImplementation(m, imp_implementationWithBlock(^(id win, UIEvent *e) {
        NSMutableString *t = [NSMutableString string];
        for (UITouch *u in e.allTouches)
            [t appendFormat:@" phase=%ld at %@ view=%@", (long)u.phase, NSStringFromCGPoint([u locationInView:nil]), [u.view class]];
        sable_log([NSString stringWithFormat:@"event type=%ld%@", (long)e.type, t]);
        orig(win, sel_registerName("sendEvent:"), e);
        // SABLE_AGENT_LOG_GESTURES=1: every window, and each recognizer the
        // touch reached with its state, after UIKit handled the event
        if (getenv("SABLE_AGENT_LOG_GESTURES")) {
            for (UITouch *u in e.allTouches) {
                if (u.phase != UITouchPhaseBegan && u.phase != UITouchPhaseEnded) continue;
                NSMutableString *g = [NSMutableString string];
                for (UIGestureRecognizer *r in u.gestureRecognizers)
                    [g appendFormat:@" %@(state %ld, enabled %d, view %@)", [r class], (long)r.state, r.enabled, [r.view class]];
                sable_log([NSString stringWithFormat:@"gestures phase=%ld:%@", (long)u.phase, g]);
            }
            SEL allSel = sel_registerName("allWindowsIncludingInternalWindows:onlyVisibleWindows:");
            if (e.allTouches.anyObject.phase == UITouchPhaseBegan && [objc_getClass("UIWindow") respondsToSelector:allSel]) {
                id all = MSG(id, BOOL, BOOL)(objc_getClass("UIWindow"), allSel, YES, NO);
                for (UIWindow *w in all)
                    sable_log([NSString stringWithFormat:@"window %@ level %g hidden %d frame %@ user %d", [w class], w.windowLevel, w.hidden,
                                                         NSStringFromCGRect(w.frame), w.userInteractionEnabled]);
            }
        }
    }));
}

static void sable_start_input(void) {
    sable_log_events();
    if (!getenv("SABLE_AGENT_INPUT") && !getenv("SABLE_AGENT_HOST")) return;
    pthread_t t;
    pthread_create(&t, NULL, sable_input_thread, NULL);
    pthread_detach(t);
}

// iOS 27 asks FrontBoard's keyboard workspace for a scene paired with the
// app's. Fulfil that request locally and return the client FBSScene to UIKit.
// The keyboard scene's delegate owns its window, input views and dismissal.
typedef void (^SableSceneReply)(id, NSError *);
static void (*sable_workspace_request)(id, SEL, id, SableSceneReply);
static NSString *const sable_keyboard_scene_id = @"KeyboardInputScene-sable-main-scene";

static id sable_keyboard_client_scene(void) {
    for (UIScene *scene in MSG(id, BOOL)(UIScene.class, sel_registerName("_scenesIncludingInternal:"), YES)) {
        if ([scene.session.persistentIdentifier isEqualToString:sable_keyboard_scene_id])
            return MSG(id)(scene, sel_registerName("_FBSScene"));
    }
    return nil;
}

static void sable_pair_keyboard(UIWindowScene *app) {
    id manager = MSG(id)(cls("FBSceneManager"), sel_registerName("sharedInstance"));
    if (MSG(id, id)(manager, sel_registerName("sceneWithIdentifier:"), sable_keyboard_scene_id)) return;
    id fbs = MSG(id)(app, sel_registerName("_FBSScene"));
    id token = MSG(id)(fbs, sel_registerName("identityToken"));
    id display = MSG(id)(MSG(id)(fbs, sel_registerName("settings")), sel_registerName("displayConfiguration"));
    id spec = MSG(id)(cls("_UIKeyboardInputSceneSpecification"), sel_registerName("specification"));
    id def = MSG(id)(cls("FBSMutableSceneDefinition"), sel_registerName("definition"));
    MSG(void, id)(def, sel_registerName("setIdentity:"),
                  MSG(id, id)(cls("FBSSceneIdentity"), sel_registerName("identityForIdentifier:"), sable_keyboard_scene_id));
    MSG(void, id)(def, sel_registerName("setClientIdentity:"), MSG(id)(cls("FBSSceneClientIdentity"), sel_registerName("localIdentity")));
    MSG(void, id)(def, sel_registerName("setSpecification:"), spec);
    id params = MSG(id, id)(cls("FBSMutableSceneParameters"), sel_registerName("parametersForSpecification:"), spec);
    MSG(void, id)(params, sel_registerName("updateSettingsWithBlock:"), ^(id settings) {
        MSG(void, id)(settings, sel_registerName("setPairedSceneIdentityToken:"), token);
        MSG(void, CGRect)(settings, sel_registerName("setFrame:"), app.coordinateSpace.bounds);
        MSG(void, BOOL)(settings, sel_registerName("setForeground:"), YES);
        MSG(void, long)(settings, sel_registerName("setInterfaceOrientation:"), app.interfaceOrientation);
        MSG(void, id)(settings, sel_registerName("setDisplayConfiguration:"), display);
    });
    MSG(void, id)(params, sel_registerName("updateClientSettingsWithBlock:"), ^(id settings) {
        MSG(void, long)(settings, sel_registerName("setPairedSceneInterfaceOrientation:"), app.interfaceOrientation);
        MSG(void, id)(settings, sel_registerName("setPairedSceneDisplayConfiguration:"), display);
        MSG(void, BOOL)(settings, sel_registerName("setPairedSceneIsForeground:"), YES);
    });
    MSG(void, id)(params, sel_registerName("setDisplay:"), display);
    MSG(id, id, id)(manager, sel_registerName("createSceneWithDefinition:initialParameters:"), def, params);
}

static void sable_local_scene_request(id service, SEL cmd, id options, SableSceneReply reply) {
    if (![options isKindOfClass:objc_getClass("_UIKeyboardInputWorkspaceSceneRequestOptions")]) {
        sable_workspace_request(service, cmd, options, reply);
        return;
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        UIWindowScene *app = sable_key_window().windowScene;
        if (app) sable_pair_keyboard(app);
        dispatch_async(dispatch_get_main_queue(), ^{
            id scene = sable_keyboard_client_scene();
            NSError *error = scene ? nil : [NSError errorWithDomain:@"SableKeyboard" code:1
                userInfo:@{NSLocalizedDescriptionKey: @"The keyboard scene did not connect"}];
            if (error) sable_log(error.localizedDescription);
            reply(scene, error);
        });
    });
}
static void sable_host_scene(void) {
    sable_log([NSString stringWithFormat:@"run loop reached at %.0f ms", sable_ms()]);
    if (!dlopen("/System/Library/PrivateFrameworks/FrontBoard.framework/FrontBoard", RTLD_NOW)) {
        sable_log([NSString stringWithFormat:@"cannot load FrontBoard: %s", dlerror()]);
        return;
    }
    sable_runningboard();
    SableDevice dev = sable_device();
    double pw = dev.pw, ph = dev.ph, scale = dev.scale;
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
    // The rest of the device profile, as SpringBoard sends it: from the
    // device type and UIKit's own edge computation for it.
    Insets portrait = sable_portrait_insets(), landscape = sable_landscape_insets();
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsPortrait:"), portrait);
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsPortraitUpsideDown:"), portrait);
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsLandscapeLeft:"), landscape);
    MSG(void, Insets)(settings, sel_registerName("setSafeAreaInsetsLandscapeRight:"), sable_landscape_right_insets());
    MSG(void, Insets)(settings, sel_registerName("setPeripheryInsets:"), (Insets){sable_periphery_top(), 0, 0, 0});
    double sb = sable_status_bar_height();
    MSG(void, double, long)(settings, sel_registerName("setDefaultStatusBarHeight:forOrientation:"), sb, 1);
    MSG(void, double, long)(settings, sel_registerName("setDefaultStatusBarHeight:forOrientation:"), sb, 2);
    MSG(void, CGRect)(settings, sel_registerName("setStatusBarAvoidanceFrame:"), sable_status_bar_avoidance());
    MSG(void, double)(settings, sel_registerName("setHomeAffordanceOverlayAllowance:"), sable_home_affordance_allowance());
    MSG(void, long)(settings, sel_registerName("setUserInterfaceStyle:"), 1); // light
    id corners = INIT(double)([cls("BSCornerRadiusConfiguration") alloc], sel_registerName("initWithCornerRadius:"), dev.corner);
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
        id captured = x && sc ? INIT(xpc_object_t)([sc alloc], sel_registerName("initWithXPCDictionary:"), x) : nil;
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
    // SABLE_SCENE_WIDTH/HEIGHT (points): a window smaller than the screen, as
    // iPad multitasking gives an app (Split View, Slide Over, a resized window),
    // at the screen's top left. UIKit derives the size classes from it.
    double sw = env_double("SABLE_SCENE_WIDTH", 0), shh = env_double("SABLE_SCENE_HEIGHT", 0);
    if (sw > 0 || shh > 0) {
        if (![settings respondsToSelector:sel_registerName("setFrame:")]) settings = [settings mutableCopy];
        CGRect fr = CGRectMake(0, 0, sw > 0 ? sw : pw / scale, shh > 0 ? shh : ph / scale);
        MSG(void, CGRect)(settings, sel_registerName("setFrame:"), fr);
        sable_log([NSString stringWithFormat:@"scene frame %@ (multitasking size)", NSStringFromCGRect(fr)]);
    }
    MSG(void, id)(params, sel_registerName("setSettings:"), settings);
    if ([params respondsToSelector:sel_registerName("setDisplay:")])
        MSG(void, id)(params, sel_registerName("setDisplay:"), display);

    id manager = MSG(id)(cls("FBSceneManager"), sel_registerName("sharedInstance"));
    id scene = MSG(id, id, id)(manager, sel_registerName("createSceneWithDefinition:initialParameters:"), def, params);
    sable_log([NSString stringWithFormat:@"created scene at %.0f ms", sable_ms()]);
    // createSceneWithDefinition:initialParameters: activates the scene itself
    sable_log(@"scene activated");
    if (!sable_hardware_keyboard_mode()) dispatch_async(dispatch_get_main_queue(), ^{
        UIWindowScene *app = sable_key_window().windowScene;
        id remote = MSG(id)(objc_getClass("_UIRemoteKeyboards"), sel_registerName("sharedRemoteKeyboards"));
        if (app && [remote respondsToSelector:sel_registerName("setRequiredScene:")])
            MSG(void, id)(remote, sel_registerName("setRequiredScene:"), MSG(id)(app, sel_registerName("_FBSScene")));
    });
    sable_start_frames();
    sable_render();
    sable_start_input();
    sable_start_test_scroll();
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        UIWindow *w = sable_key_window();
        if (w) sable_test_animation(w);
    });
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
                    sable_dump_display(w);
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


// SABLE_AGENT_TRACE_LINKS=1 (real Simulator): log display link constructors
static void sable_trace_links(void) {
    if (!getenv("SABLE_AGENT_TRACE_LINKS")) return;
    Class meta = object_getClass((id)objc_getClass("CADisplayLink"));
    const char *three[] = {"displayLinkWithDisplay:target:selector:", "displayLinkWithSystemIdentifier:target:selector:"};
    for (int i = 0; i < 2; i++) {
        Method m = class_getInstanceMethod(meta, sel_registerName(three[i]));
        if (!m) continue;
        __block id (*orig)(id, SEL, id, id, SEL) = (id (*)(id, SEL, id, id, SEL))method_getImplementation(m);
        SEL sel = method_getName(m);
        method_setImplementation(m, imp_implementationWithBlock(^id(id c, id d, id t, SEL s) {
            sable_log([NSString stringWithFormat:@"link ctor %s display=%@ target=%@ %s", sel_getName(sel), d, [t class], sel_getName(s)]);
            return orig(c, sel, d, t, s);
        }));
    }
    Method m = class_getInstanceMethod(meta, sel_registerName("displayLinkWithTarget:selector:"));
    __block id (*orig2)(id, SEL, id, SEL) = (id (*)(id, SEL, id, SEL))method_getImplementation(m);
    method_setImplementation(m, imp_implementationWithBlock(^id(id c, id t, SEL s) {
        sable_log([NSString stringWithFormat:@"link ctor displayLinkWithTarget target=%@ %s", [t class], sel_getName(s)]);
        return orig2(c, sel_registerName("displayLinkWithTarget:selector:"), t, s);
    }));
    m = class_getInstanceMethod(meta, sel_registerName("_displayLinkWithDisplay:target:selector:skipsOverrides:"));
    if (!m) return; // iOS 26 and earlier
    __block id (*orig3)(id, SEL, id, id, SEL, BOOL) = (id (*)(id, SEL, id, id, SEL, BOOL))method_getImplementation(m);
    method_setImplementation(m, imp_implementationWithBlock(^id(id c, id d, id t, SEL s, BOOL o) {
        sable_log([NSString stringWithFormat:@"link ctor _displayLinkWithDisplay target=%@ %s from %@", [t class], sel_getName(s), [NSThread callStackSymbols][2]]);
        return orig3(c, sel_registerName("_displayLinkWithDisplay:target:selector:skipsOverrides:"), d, t, s, o);
    }));
}

// SABLE_AGENT_TRACE="Class:selector": log who calls a getter (debugging aid)
static void sable_trace_getter(void) {
    const char *t = getenv("SABLE_AGENT_TRACE");
    if (!t) return;
    NSArray *parts = [@(t) componentsSeparatedByString:@":"];
    Class c = NSClassFromString(parts[0]);
    Method m = c ? class_getInstanceMethod(c, NSSelectorFromString(parts[1])) : NULL;
    if (!m) {
        // not loaded yet (a framework UIKit loads later): try again shortly
        static int tries;
        if (tries++ < 60)
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC / 2), dispatch_get_main_queue(), ^{ sable_trace_getter(); });
        else
            sable_log([NSString stringWithFormat:@"trace: no method %s", t]);
        return;
    }
    static double (*orig)(id, SEL);
    static NSMutableSet *seen;
    seen = [NSMutableSet set];
    orig = (double (*)(id, SEL))method_getImplementation(m);
    SEL sel = method_getName(m);
    method_setImplementation(m, imp_implementationWithBlock(^double(id me) {
        double v = orig(me, sel);
        static long calls;
        if (++calls % 1000 == 0) sable_log([NSString stringWithFormat:@"trace %s: %ld calls", t, calls]);
        NSArray *st = [NSThread callStackSymbols];
        NSString *key = st.count > 1 ? st[1] : @"";
        if (![seen containsObject:key]) {
            [seen addObject:key];
            sable_log([NSString stringWithFormat:@"trace %s = %g on %p from\n%@", t, v, me, [[st subarrayWithRange:NSMakeRange(1, MIN(st.count - 1, (NSUInteger)8))] componentsJoinedByString:@"\n"]]);
        }
        return v;
    }));
}

// --- Version probes: MIG routine numbers ---
// Routine numbers in backboardd's MIG subsystems move between runtime
// versions (BKSDisplay GetMainScreenInfo is 6001012 on iOS 26, 6001013 on
// iOS 27). The app's own client stub knows its number: MIG checks that the
// reply id is the request id + 100, so the stub builds that constant. Scan
// the public entry point and what it calls (a few levels) for a movz/movk
// pair making a value in the subsystem's reply range.
static long sable_scan_mig(const uint32_t *f, long lo, long hi, int depth) {
    uint32_t reg[32] = {0};
    const uint32_t *callees[16];
    int nc = 0;
    for (int k = 0; k < 160; k++) {
        uint32_t w = f[k];
        if ((w & 0x7f800000) == 0x52800000 || (w & 0x7f800000) == 0x72800000) { // movz / movk
            int sh = ((w >> 21) & 3) * 16, r = w & 31;
            uint32_t imm = ((w >> 5) & 0xffff) << sh;
            reg[r] = (w & 0x7f800000) == 0x52800000 ? imm : ((reg[r] & ~(0xffffu << sh)) | imm);
            if (reg[r] >= lo && reg[r] < hi) return reg[r];
        } else if ((w & 0x7c000000) == 0x14000000) { // b / bl
            if (nc < 16) callees[nc++] = f + k + ((int32_t)(w << 6) >> 6);
            if (!(w & 0x80000000)) break; // b: a tail call ends this function
        } else if (w == 0xd65f03c0) { // ret
            break;
        }
    }
    for (int i = 0; depth > 0 && i < nc; i++) {
        long r = sable_scan_mig(callees[i], lo, hi, depth - 1);
        if (r >= 0) return r;
    }
    return -1;
}

static void sable_probe_mig_routines(void) {
    static const struct { const char *symbol, *routine; long subsystem; } probes[] = {
        {"BKSDisplayServicesGetMainScreenInfo", "BKSDisplayGetMainScreenInfo", 6001000},
    };
    dlopen("/System/Library/PrivateFrameworks/BackBoardServices.framework/BackBoardServices", RTLD_NOW);
    for (size_t i = 0; i < sizeof probes / sizeof probes[0]; i++) {
        const uint32_t *f = dlsym(RTLD_DEFAULT, probes[i].symbol);
        long reply = f ? sable_scan_mig(f, probes[i].subsystem + 100, probes[i].subsystem + 200, 3) : -1;
        if (reply < 0) {
            sable_log([NSString stringWithFormat:@"probe: no MIG routine number for %s", probes[i].symbol]);
            continue;
        }
        sable_call(4, (long)probes[i].routine, reply - 100, 0, 0);
    }
}

static BOOL sable_bool_no(id self, SEL _cmd) { return NO; }

// iOS normally gets hardware attachment and event deferral from backboardd.
static BOOL sable_hw_keyboard_imp(id self, SEL cmd) { return sable_hardware_keyboard_mode(); }
static BOOL sable_keyboard_focus(id self, SEL cmd) { return sable_foreground; }

// On the Simulator, TextInput marks the first key in an empty field as the
// start of a sentence. With the in-process keyboard that state starts unset.
// Give UIKit the same context so its text traits and Shift key govern casing.
static void sable_initial_keyboard_shift(void) {
    id impl = MSG(id)(objc_getClass("UIKeyboardImpl"), sel_registerName("activeInstance"));
    id input = MSG(id)(impl, sel_registerName("delegate"));
    if (![input conformsToProtocol:@protocol(UITextInput)]) return;
    id<UITextInput> text = input;
    if (!text.selectedTextRange ||
        [text comparePosition:text.beginningOfDocument toPosition:text.endOfDocument] != NSOrderedSame) return;
    id state = MSG(id)(impl, sel_registerName("inputManagerState"));
    SEL mark = sel_registerName("setNextInputWouldStartSentence:");
    SEL refresh = sel_registerName("forceShiftUpdate");
    if ([state respondsToSelector:mark] && [impl respondsToSelector:refresh]) {
        MSG(void, BOOL)(state, mark, YES);
        MSG(void)(impl, refresh);
    }
}

static void sable_hardware_keyboard(void) {
    Method attachment = class_getInstanceMethod(UIDevice.class, sel_registerName("_isHardwareKeyboardAvailable"));
    if (attachment) method_setImplementation(attachment, (IMP)sable_hw_keyboard_imp);
    if (sable_hardware_keyboard_mode()) return;
    Method focus = class_getInstanceMethod(objc_getClass("_UIKeyboardFocusAssistant"), sel_registerName("isFinalSceneInDeferringTargetChain"));
    if (focus) method_setImplementation(focus, (IMP)sable_keyboard_focus);
    // InputUI is a separate system process. Use UIKit's in-process keyboard.
    Method oop = class_getClassMethod(objc_getClass("UIKeyboard"), sel_registerName("inputUIOOP"));
    if (oop) method_setImplementation(oop, (IMP)sable_bool_no);
    if (objc_getClass("_UIKeyboardInputSceneSpecification")) {
        Method request = class_getInstanceMethod(objc_getClass("FBSWorkspaceService"), sel_registerName("requestSceneWithOptions:completion:"));
        if (request) sable_workspace_request = (void (*)(id, SEL, id, SableSceneReply))method_setImplementation(request, (IMP)sable_local_scene_request);
    }
    sable_watch_keyboard_window();
    [NSNotificationCenter.defaultCenter addObserverForName:UIKeyboardDidShowNotification object:nil queue:nil
        usingBlock:^(NSNotification *note) { sable_initial_keyboard_shift(); }];
}

// No dictation runs under Sable (no assistant daemon), so its availability
// never changes. UIKit's keyboard dock re-asks AssistantServices for it from
// inside AssistantServices' own availability-changed callback; with no daemon
// answering, the two feed each other and the main queue never drains (a
// focused text field froze the app on iOS 26.5, 27.0 and 27.2 once those
// callbacks were delivered). Say dictation is not functional, and let UIKit
// ignore the availability-changed callbacks.
static void sable_ignore_imp(id self, SEL _cmd, id arg) {}

static void sable_no_dictation(void) {
    int hooked = 0;
    Method f = class_getClassMethod(objc_getClass("UIDictationController"), sel_registerName("dictationIsFunctional"));
    if (f) { method_setImplementation(f, (IMP)sable_bool_no); hooked++; }
    Method a = class_getInstanceMethod(objc_getClass("UIDictationConnection"), sel_registerName("dictationConnnectionDidChangeAvailability:"));
    if (a) { method_setImplementation(a, (IMP)sable_ignore_imp); hooked++; }
    if (hooked < 2) sable_log([NSString stringWithFormat:@"probe: dictation hooks found %d of 2", hooked]);
}

__attribute__((constructor)) static void sable_agent_init(void) {
    sable_log([NSString stringWithFormat:@"loaded at %.0f ms", sable_ms()]);
    sable_trace_getter();
    sable_dump_layers_later();
    sable_log_methods();
    sable_dlopen_experiment();
    if (!getenv("SABLE_AGENT_HOST")) {
        // On the real Simulator (for comparisons) the agent only observes
        // (SABLE_AGENT_PROBE) or replays touches (SABLE_AGENT_INPUT).
        if (getenv("SABLE_AGENT_INPUT")) sable_watch_keyboard_window();
        sable_trace_links();
        if (getenv("SABLE_AGENT_PROBE")) sable_probe();
        sable_start_input();
        // SABLE_AGENT_TEST_ANIMATION on the real Simulator too: the same compositor animation
        // Sable's density runs use, so a Simulator density sweep drives the same workload.
        if (getenv("SABLE_AGENT_TEST_ANIMATION"))
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
                UIWindow *w = sable_key_window();
                if (w) sable_test_animation(w);
            });
        return;
    }
    // Under Sable the app's stdout is a log file, so stdio would buffer it
    // fully and lose the last lines when the app crashes (Swift print()
    // before a fatalError). Xcode's console is a terminal: line-buffer, as there.
    setvbuf(stdout, NULL, _IOLBF, 0);
    sable_probe_mig_routines();
    sable_locale();
    sable_no_dictation();
    sable_hardware_keyboard();
    sable_local_contexts();
    sable_device_context();
    sable_config_display();
    {
        long (*idiom)(void) = dlsym(RTLD_DEFAULT, "_UIDeviceNativeUserInterfaceIdiom");
        if (idiom && getenv("SABLE_AGENT_DUMP")) sable_log([NSString stringWithFormat:@"native idiom at load: %ld", idiom()]);
    }
    sable_cadisplay();
    sable_display_links();
    sable_no_dictation_churn();
    sable_glass_fallback();
    sable_service_hosts();
    sable_trace_update_time();
    sable_count_install();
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
