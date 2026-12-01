// Test helper for the real Simulator (not part of Sable): inserted into an app
// with SIMCTL_CHILD_DYLD_INSERT_LIBRARIES, it asks the system to rotate the
// app's window scene SIM_ROTATE seconds after launch, the way an app does
// itself (-[UIWindowScene requestGeometryUpdateWithPreferences:]), so that
// Simulator screenshots in landscape can be compared with Sable's frames.
//   SIM_ROTATE_TO = landscapeLeft | landscapeRight | portrait (UIInterfaceOrientation names)
// Build (on a Mac with Xcode; the dylib stays on that Mac):
//   xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc \
//     -dynamiclib -framework UIKit scripts/sim-rotate.m -o /tmp/simrotate.dylib
// Run: SIMCTL_CHILD_DYLD_INSERT_LIBRARIES=/tmp/simrotate.dylib SIMCTL_CHILD_SIM_ROTATE_TO=landscapeRight \
//        xcrun simctl launch DEVICE BUNDLE_ID; then xcrun simctl io DEVICE screenshot out.png
#import <UIKit/UIKit.h>

__attribute__((constructor)) static void sim_rotate_init(void) {
    const char *to = getenv("SIM_ROTATE_TO");
    if (!to) return;
    double after = getenv("SIM_ROTATE") ? atof(getenv("SIM_ROTATE")) : 3;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(after * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
        UIInterfaceOrientationMask m = !strcmp(to, "landscapeLeft") ? UIInterfaceOrientationMaskLandscapeLeft
                                     : !strcmp(to, "landscapeRight") ? UIInterfaceOrientationMaskLandscapeRight
                                                                     : UIInterfaceOrientationMaskPortrait;
        for (UIScene *s in UIApplication.sharedApplication.connectedScenes) {
            if (![s isKindOfClass:UIWindowScene.class]) continue;
            UIWindowScene *ws = (UIWindowScene *)s;
            UIWindowSceneGeometryPreferencesIOS *p = [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:m];
            [ws requestGeometryUpdateWithPreferences:p errorHandler:^(NSError *e) { NSLog(@"sim-rotate: %@", e); }];
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
                NSLog(@"sim-rotate: orientation %ld window %@ safe %@", (long)ws.interfaceOrientation,
                      NSStringFromCGRect(ws.keyWindow.frame), NSStringFromUIEdgeInsets(ws.keyWindow.safeAreaInsets));
            });
        }
    });
}
