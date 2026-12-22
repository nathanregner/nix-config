#import <Cocoa/Cocoa.h>
#import <objc/runtime.h>
#include <CoreGraphics/CoreGraphics.h>

static void handleMagnify(id self, SEL _cmd, NSEvent *event) {
    CGFloat mag = [event magnification];
    if (mag == 0.0) return;

    // Scale magnification delta to match tev's scroll zoom sensitivity
    int32_t deltaY = (int32_t)(mag * 120.0);
    if (deltaY == 0) {
        deltaY = (mag > 0) ? 1 : -1;
    }

    CGEventRef cgScroll = CGEventCreateScrollWheelEvent(
        NULL,
        kCGScrollEventUnitPixel,
        1,
        deltaY
    );

    if (cgScroll) {
        NSEvent *scrollEvent = [NSEvent eventWithCGEvent:cgScroll];
        CFRelease(cgScroll);
        if (scrollEvent && [self respondsToSelector:@selector(scrollWheel:)]) {
            [self scrollWheel:scrollEvent];
        }
    }
}

__attribute__((constructor))
static void initPinchShim(void) {
    Class glfwViewClass = objc_getClass("GLFWContentView");
    if (glfwViewClass) {
        class_addMethod(
            glfwViewClass,
            @selector(magnifyWithEvent:),
            (IMP)handleMagnify,
            "v@:@"
        );
    } else {
        // Fallback if GLFW initializes the class after dylib load
        class_addMethod(
            [NSView class],
            @selector(magnifyWithEvent:),
            (IMP)handleMagnify,
            "v@:@"
        );
    }
}
