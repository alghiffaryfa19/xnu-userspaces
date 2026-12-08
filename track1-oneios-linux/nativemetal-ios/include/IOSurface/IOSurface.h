/* Minimal iOS SDK shim for <IOSurface/IOSurface.h> (present on macOS SDK; iOS SDK splits it into IOSurfaceRef.h / IOSurfaceObjC.h). */
#ifndef XNU_IOS_SHIM_IOSURFACE_H
#define XNU_IOS_SHIM_IOSURFACE_H

#import <IOSurface/IOSurfaceRef.h>
#ifdef __OBJC__
#import <IOSurface/IOSurfaceObjC.h>
#endif

#endif /* XNU_IOS_SHIM_IOSURFACE_H */
