// SPDX-License-Identifier: MIT
// Nested deallocs: a 50-view tree five levels deep, an NSSet whose member's
// dealloc releases another object, and an ARC graph freed by .cxx_destruct.
#include "client.h"
extern id objc_retain(id);
extern void objc_release(id);
extern void *objc_autoreleasePoolPush(void);
extern void objc_autoreleasePoolPop(void *);
extern Word graph_deaths;
extern Word graph_round(void);
static Word view_deaths, holder_deaths, other_deaths;

@interface CountingView : UIView
@end
@implementation CountingView
- (void)dealloc {
    view_deaths++;
    [super dealloc];
}
@end
@interface Other : NSObject
@end
@implementation Other
- (void)dealloc {
    other_deaths++;
    [super dealloc];
}
@end
@interface Holder : NSObject {
@public
    id other;
}
@end
@implementation Holder
- (void)dealloc {
    holder_deaths++;
    objc_release(other);
    [super dealloc];
}
@end

static Word made;
static void grow(UIView *parent, Word depth) {
    for (Word i = 0; i < 4 && made < 50; i++) {
        CGRect r = {{0, 0}, {10, 10}};
        UIView *child = [[CountingView alloc] initWithFrame:r];
        made++;
        [parent addSubview:child];
        objc_release(child);
        if (depth < 5) grow(child, depth + 1);
    }
}

int main(void) {
    void *pool = objc_autoreleasePoolPush();
    CGRect r = {{0, 0}, {390, 844}};
    UIView *root = [[CountingView alloc] initWithFrame:r];
    made = 1;
    grow(root, 2);
    objc_release(root);
    if (made != 50 || view_deaths != 50) return 2;

    Holder *holder = [Holder new];
    holder->other = [Other new];
    id set = [NSSet sable_setWithObject:holder];
    objc_release(holder);
    objc_release(set);
    if (holder_deaths != 1 || other_deaths != 1) return 3;

    for (Word round = 0; round < 3; round++) graph_round();
    if (graph_deaths != 45) return 4;
    objc_autoreleasePoolPop(pool);
    say("LIFECYCLE OK\n");
    return 0;
}
