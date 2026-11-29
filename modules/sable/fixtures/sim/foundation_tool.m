// Milestone 1: an unmodified iOS Simulator command-line tool linked against the
// real Foundation. Output is deterministic (fixed locale, time zone, inputs) so
// that the real Simulator and Sable can be compared byte for byte.
#import <Foundation/Foundation.h>
#include <dispatch/dispatch.h>
#include <stdio.h>

static void line(NSString *s) {
    fputs(s.UTF8String, stdout);
    fputc('\n', stdout);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        // NSString
        NSString *s = [NSString stringWithFormat:@"%@-%d-%.3f", @"sable", 42, 3.14159];
        line([NSString stringWithFormat:@"string: %@ len=%lu upper=%@", s, (unsigned long)s.length, s.uppercaseString]);
        NSString *joined = [@[@"alpha", @"beta", @"gamma"] componentsJoinedByString:@","];
        NSArray *parts = [joined componentsSeparatedByString:@","];
        line([NSString stringWithFormat:@"split: %lu last=%@ has-beta=%d", (unsigned long)parts.count, parts.lastObject, [joined containsString:@"beta"]]);
        NSString *unicode = @"naïve café 日本";
        line([NSString stringWithFormat:@"unicode: %@ chars=%lu utf8=%lu", unicode, (unsigned long)unicode.length,
              (unsigned long)[unicode lengthOfBytesUsingEncoding:NSUTF8StringEncoding]]);

        // NSArray
        NSArray *nums = @[@5, @3, @9, @1, @7];
        NSArray *sorted = [nums sortedArrayUsingSelector:@selector(compare:)];
        NSNumber *sum = [nums valueForKeyPath:@"@sum.self"];
        line([NSString stringWithFormat:@"array: %@ sum=%@ max=%@", [sorted componentsJoinedByString:@" "], sum,
              [nums valueForKeyPath:@"@max.self"]]);
        NSArray *filtered = [nums filteredArrayUsingPredicate:[NSPredicate predicateWithFormat:@"self > 4"]];
        line([NSString stringWithFormat:@"filtered: %@", [filtered componentsJoinedByString:@","]]);

        // NSDictionary
        NSMutableDictionary *d = [@{@"zeta": @26, @"alpha": @1, @"mu": @12} mutableCopy];
        d[@"beta"] = @2;
        NSArray *keys = [d.allKeys sortedArrayUsingSelector:@selector(compare:)];
        NSMutableArray *kv = [NSMutableArray array];
        for (NSString *k in keys) [kv addObject:[NSString stringWithFormat:@"%@=%@", k, d[k]]];
        line([NSString stringWithFormat:@"dict: %@ count=%lu", [kv componentsJoinedByString:@" "], (unsigned long)d.count]);

        // NSDate formatting
        NSDate *date = [NSDate dateWithTimeIntervalSince1970:1700000000.25];
        NSDateFormatter *f = [[NSDateFormatter alloc] init];
        f.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
        f.timeZone = [NSTimeZone timeZoneWithName:@"UTC"];
        f.dateFormat = @"yyyy-MM-dd'T'HH:mm:ss.SSS EEEE MMMM";
        line([NSString stringWithFormat:@"date: %@", [f stringFromDate:date]]);
        NSDate *later = [date dateByAddingTimeInterval:86400 * 40];
        line([NSString stringWithFormat:@"later: %@ interval=%.0f", [f stringFromDate:later], [later timeIntervalSinceDate:date]]);
        NSISO8601DateFormatter *iso = [[NSISO8601DateFormatter alloc] init];
        line([NSString stringWithFormat:@"iso: %@", [iso stringFromDate:date]]);

        // NSJSONSerialization
        NSDictionary *obj = @{@"name": @"sable", @"version": @1, @"tags": @[@"ios", @"linux"], @"nested": @{@"ok": @YES, @"pi": @3.5}};
        NSError *err = nil;
        NSData *json = [NSJSONSerialization dataWithJSONObject:obj options:NSJSONWritingSortedKeys error:&err];
        line([NSString stringWithFormat:@"json: %@", [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding]]);
        NSDictionary *back = [NSJSONSerialization JSONObjectWithData:json options:0 error:&err];
        line([NSString stringWithFormat:@"json-back: name=%@ tags=%lu ok=%@ err=%@", back[@"name"], (unsigned long)[back[@"tags"] count],
              back[@"nested"][@"ok"], err]);

        // NSOperationQueue
        NSOperationQueue *q = [[NSOperationQueue alloc] init];
        q.maxConcurrentOperationCount = 4;
        NSMutableArray *results = [NSMutableArray array];
        NSLock *lock = [[NSLock alloc] init];
        for (int i = 1; i <= 8; i++) {
            [q addOperationWithBlock:^{
                long acc = 0;
                for (int j = 0; j <= i * 1000; j++) acc += j;
                [lock lock];
                [results addObject:@(acc)];
                [lock unlock];
            }];
        }
        [q waitUntilAllOperationsAreFinished];
        NSArray *rs = [results sortedArrayUsingSelector:@selector(compare:)];
        line([NSString stringWithFormat:@"opqueue: %lu first=%@ last=%@", (unsigned long)rs.count, rs.firstObject, rs.lastObject]);

        // dispatch_async + semaphore
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        __block long total = 0;
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
            for (long i = 0; i < 100000; i++) total += i % 7;
            dispatch_semaphore_signal(sem);
        });
        dispatch_semaphore_wait(sem, DISPATCH_TIME_FOREVER);
        line([NSString stringWithFormat:@"dispatch: total=%ld", total]);

        dispatch_group_t group = dispatch_group_create();
        __block int hits = 0;
        NSObject *guard = [NSObject new];
        for (int i = 0; i < 10; i++) {
            dispatch_group_async(group, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
                @synchronized (guard) { hits++; }
            });
        }
        dispatch_group_wait(group, DISPATCH_TIME_FOREVER);
        line([NSString stringWithFormat:@"group: hits=%d", hits]);

        // @autoreleasepool churn
        NSUInteger made = 0;
        for (int i = 0; i < 1000; i++) {
            @autoreleasepool {
                NSString *t = [NSString stringWithFormat:@"item-%d", i];
                made += t.length;
            }
        }
        line([NSString stringWithFormat:@"autorelease: %lu", (unsigned long)made]);
    }
    fflush(stdout);
    return 0;
}
