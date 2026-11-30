// Runs on the real Simulator (scripts/qualify-runtime.sh): reads selector
// names on stdin, one per line, and prints "missing SELECTOR" for each one no
// class in the runtime implements (instance or class method), after loading
// the frameworks Sable's agent uses. Prints "checked N" at the end.
#import <Foundation/Foundation.h>
#include <dlfcn.h>
#include <objc/runtime.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    const char *privateFrameworks[] = {"FrontBoardServices", "FrontBoard", "UIKitCore", "BackBoardServices",
                                       "RunningBoardServices", "BaseBoard", "GraphicsServices", "UIKitServices", NULL};
    for (int i = 0; privateFrameworks[i]; i++) {
        char path[256];
        snprintf(path, sizeof path, "/System/Library/PrivateFrameworks/%s.framework/%s", privateFrameworks[i], privateFrameworks[i]);
        dlopen(path, RTLD_NOW);
    }
    dlopen("/System/Library/Frameworks/QuartzCore.framework/QuartzCore", RTLD_NOW);
    unsigned count;
    Class *classes = objc_copyClassList(&count);
    NSMutableSet *have = [NSMutableSet set];
    for (unsigned i = 0; i < count; i++) {
        for (int meta = 0; meta < 2; meta++) {
            unsigned n;
            Method *m = class_copyMethodList(meta ? object_getClass(classes[i]) : classes[i], &n);
            for (unsigned j = 0; j < n; j++) [have addObject:@(sel_getName(method_getName(m[j])))];
            free(m);
        }
    }
    char line[2048];
    int checked = 0;
    while (fgets(line, sizeof line, stdin)) {
        line[strcspn(line, "\n")] = 0;
        if (!*line) continue;
        checked++;
        if (![have containsObject:@(line)]) printf("missing %s\n", line);
    }
    printf("checked %d\n", checked);
    return 0;
}
