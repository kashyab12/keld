#import <Foundation/Foundation.h>
#include <stdio.h>
#include <string.h>

// The writer and reader have different signing identifiers and the same
// application group. Only the group should carry data between them.
int main(int argc, char **argv) {
    @autoreleasepool {
        NSString *group = @"group.dev.sable.groupprobe";
        NSFileManager *files = NSFileManager.defaultManager;
        NSURL *url = [files containerURLForSecurityApplicationGroupIdentifier:group];
        NSURL *markerFile = [url URLByAppendingPathComponent:@"probe.txt"];
        NSUserDefaults *suite = [[NSUserDefaults alloc] initWithSuiteName:group];

        if (argc == 2 && strcmp(argv[1], "read") == 0) {
            NSString *marker = markerFile ? [NSString stringWithContentsOfURL:markerFile
                encoding:NSUTF8StringEncoding error:NULL] : nil;
            printf("shared file and defaults: %s\n",
                   marker.length && [marker isEqual:[suite stringForKey:@"probe"]] ? "yes" : "no");
            return 0;
        }
        if (argc == 2 && strcmp(argv[1], "empty") == 0) {
            printf("other phone empty: %s\n", url && ![files fileExistsAtPath:markerFile.path]
                   && ![suite stringForKey:@"probe"] ? "yes" : "no");
            return 0;
        }
        NSString *marker = NSUUID.UUID.UUIDString;
        BOOL wrote = markerFile && [marker writeToURL:markerFile atomically:YES
            encoding:NSUTF8StringEncoding error:NULL];
        [suite setObject:marker forKey:@"probe"];
        [suite synchronize];
        printf("group directory: %s\n",
               [url.URLByDeletingLastPathComponent.lastPathComponent isEqual:@"AppGroup"] ? "yes" : "no");
        printf("wrote group file: %s\n", wrote ? "yes" : "no");
        NSURL *other = [files containerURLForSecurityApplicationGroupIdentifier:@"group.dev.sable.undeclared"];
        printf("undeclared group: %s\n", other ? "granted" : "denied");
    }
}
