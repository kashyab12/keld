// SPDX-License-Identifier: MIT
// Allocate and free 1,000,000 objects across three size classes while keeping a
// 64-object ring alive: the arena must reach a steady state and never run out.
#include "client.h"
extern id objc_retain(id);
extern void objc_release(id);
@interface Small : NSObject
@end
@implementation Small
@end
@interface Medium : NSObject {
    Word words[30];
}
@end
@implementation Medium
@end
@interface Large : NSObject {
    Word words[100];
}
@end
@implementation Large
@end
#ifndef CHURN_COUNT
#define CHURN_COUNT 1000000
#endif
static id ring[64];
int main(void) {
    for (Word n = 0; n < CHURN_COUNT; n++) {
        Word at = n & 63;
        objc_release(ring[at]);
        Class kind = (n % 3 == 0) ? [Small class] : (n % 3 == 1) ? [Medium class] : [Large class];
        ring[at] = [kind new];
        if (!ring[at]) {
            // Out of slots: free what is live so the failure is a clean exit.
            for (Word i = 0; i < 64; i++) objc_release(ring[i]);
            say("CHURN FULL\n");
            return 2;
        }
    }
    for (Word at = 0; at < 64; at++) objc_release(ring[at]);
    say("CHURN OK\n");
    return 0;
}
