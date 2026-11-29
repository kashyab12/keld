// SPDX-License-Identifier: MIT
// Original declarations for lifecycle clients of the UI-profile providers.
typedef unsigned long Word;
typedef double CGFloat;
typedef struct CGPoint { CGFloat x, y; } CGPoint;
typedef struct CGSize { CGFloat width, height; } CGSize;
typedef struct CGRect { CGPoint origin; CGSize size; } CGRect;
extern long write(int, const void *, Word);
__attribute__((objc_root_class))
@interface NSObject {
    Class isa;
}
+ (id)alloc;
+ (id)new;
+ (Class)class;
- (id)init;
- (void)dealloc;
@end
@interface NSSet : NSObject
+ (id)sable_setWithObject:(id)object;
@end
@interface UIResponder : NSObject
@end
@interface UIView : UIResponder
- (id)initWithFrame:(CGRect)frame;
- (void)addSubview:(UIView *)view;
@end
static inline void say(const char *s) {
    Word n = 0;
    while (s[n]) n++;
    write(1, s, n);
}
