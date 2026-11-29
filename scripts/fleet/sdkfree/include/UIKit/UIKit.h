// SPDX-License-Identifier: MIT
// Original, minimal declarations: exactly what FirstFrame's main.m uses, written
// from the public API shape. No Apple header text. Lets open-source clang build
// main.m unmodified (its `#import <UIKit/UIKit.h>` resolves here) and link it
// against Sable's original providers, with no SDK on the machine.
#pragma once

typedef _Bool BOOL;
#define YES ((BOOL)1)
#define NO ((BOOL)0)
#define nil ((id)0)
typedef double CGFloat;
typedef struct CGPoint { CGFloat x, y; } CGPoint;
typedef struct CGSize { CGFloat width, height; } CGSize;
typedef struct CGRect { CGPoint origin; CGSize size; } CGRect;
static inline CGRect CGRectMake(CGFloat x, CGFloat y, CGFloat w, CGFloat h) {
    CGRect r;
    r.origin.x = x; r.origin.y = y; r.size.width = w; r.size.height = h;
    return r;
}

@protocol NSObject
@end

__attribute__((objc_root_class))
@interface NSObject <NSObject> {
    Class isa;
}
+ (instancetype)alloc;
+ (instancetype)new;
+ (Class)class;
- (instancetype)init;
@end

@interface NSString : NSObject
@end
@interface NSDictionary<KeyType, ObjectType> : NSObject
@end
@interface NSSet<__covariant ObjectType> : NSObject
- (ObjectType)anyObject;
@end
NSString *NSStringFromClass(Class aClass);

@interface UIColor : NSObject
+ (UIColor *)colorWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha;
@end

@class UIView, UIWindow, UIEvent;

@interface UITouch : NSObject
- (CGPoint)locationInView:(UIView *)view;
@end
@interface UIEvent : NSObject
@end

@interface UIResponder : NSObject
- (void)touchesBegan:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event;
@end

@interface UIView : UIResponder
- (instancetype)initWithFrame:(CGRect)frame;
@property(nonatomic, copy) UIColor *backgroundColor;
@property(nonatomic) CGRect bounds;
@end

@interface UIViewController : UIResponder
@property(nonatomic, strong) UIView *view;
- (void)loadView;
@end

@interface UIScene : UIResponder
@end
@interface UIWindowScene : UIScene
@end
@interface UISceneSession : NSObject
@end
@interface UISceneConnectionOptions : NSObject
@end

@interface UIWindow : UIView
- (instancetype)initWithWindowScene:(UIWindowScene *)windowScene;
@property(nonatomic, strong) UIViewController *rootViewController;
- (void)makeKeyAndVisible;
@end

@interface UIApplication : UIResponder
@end

@protocol UIApplicationDelegate <NSObject>
@optional
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)launchOptions;
@end
@protocol UISceneDelegate <NSObject>
@optional
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)connectionOptions;
@end
@protocol UIWindowSceneDelegate <UISceneDelegate>
@optional
@property(nonatomic, strong) UIWindow *window;
@end

int UIApplicationMain(int argc, char *argv[], NSString *principalClassName, NSString *delegateClassName);
