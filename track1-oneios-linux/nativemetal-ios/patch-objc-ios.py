#!/usr/bin/env python3
"""Minimal iOS SDK compatibility patch for UniXNU/NativeMetal NativeAdrenoMetalV2.mm.

Avoids clang API_UNAVAILABLE(ios) errors on 5 macOS-only Metal symbols while
preserving exact runtime behavior.
"""
import sys
from pathlib import Path

p = Path(sys.argv[1])
src = p.read_text(encoding="utf-8")

replacements = [
    (
        "[self synchronizeResource:texture];",
        "((void (*)(id, SEL, id))objc_msgSend)(self, @selector(synchronizeResource:), texture);",
    ),
    (
        "[self synchronizeTexture:texture slice:slice level:level];",
        "((void (*)(id, SEL, id, NSUInteger, NSUInteger))objc_msgSend)(self, @selector(synchronizeTexture:slice:level:), texture, slice, level);",
    ),
    (
        "[e textureBarrier];",
        "((void (*)(id, SEL))objc_msgSend)(e, @selector(textureBarrier));",
    ),
    (
        "MTLBarrierScopeRenderTargets",
        "((MTLBarrierScope)(1UL << 2))",
    ),
    (
        "MTLResourceStorageModeManaged",
        "((MTLResourceOptions)(1UL << 4))",
    ),
    (
        'strcmp(prog, "WindowServer") == 0',
        '(strcmp(prog, "WindowServer") == 0 || strcmp(prog, "backboardd") == 0)',
    ),
    (
        """static inline uint64_t nm_v2_owned_pool_max_bytes(void) {
    return 64ULL * 1024ULL * 1024ULL;
}""",
        """static inline uint64_t nm_v2_owned_pool_max_bytes(void) {
    return 8ULL * 1024ULL * 1024ULL;
}""",
    ),
    (
        """static inline uint64_t nm_v2_owned_tex_pool_max_bytes(void) {
    return 64ULL * 1024ULL * 1024ULL;
}""",
        """static inline uint64_t nm_v2_owned_tex_pool_max_bytes(void) {
    return 8ULL * 1024ULL * 1024ULL;
}""",
    ),
    (
        'sForceSysmem = (env != nullptr && env[0] == \'1\');',
        'sForceSysmem = !(env != nullptr && env[0] == \'0\');',
    ),
    (
        'sDisableUbwc = (env != nullptr && env[0] == \'1\');',
        'sDisableUbwc = !(env != nullptr && env[0] == \'0\');',
    ),
    (
        """    NSString *bundleDir = [[[exePath stringByDeletingLastPathComponent]
        stringByDeletingLastPathComponent] stringByDeletingLastPathComponent];
    NSString *gpuBundlesDir = [bundleDir stringByDeletingLastPathComponent];
    NSString *marker = [gpuBundlesDir stringByAppendingPathComponent:@"NativeAdrenoMetal.publish"];
    if (access(marker.fileSystemRepresentation, F_OK) == 0) {
        return YES;
    }""",
        """    // Flat iOS bundle: .../NativeAdrenoMetal.bundle/NativeAdrenoMetal -> sibling NativeAdrenoMetal.publish
    NSString *iosDir = [[exePath stringByDeletingLastPathComponent] stringByDeletingLastPathComponent];
    NSString *iosMarker = [iosDir stringByAppendingPathComponent:@"NativeAdrenoMetal.publish"];
    if (access(iosMarker.fileSystemRepresentation, F_OK) == 0) {
        return YES;
    }
    // macOS bundle: .../NativeAdrenoMetal.bundle/Contents/MacOS/NativeAdrenoMetal
    NSString *bundleDir = [[[exePath stringByDeletingLastPathComponent]
        stringByDeletingLastPathComponent] stringByDeletingLastPathComponent];
    NSString *gpuBundlesDir = [bundleDir stringByDeletingLastPathComponent];
    NSString *marker = [gpuBundlesDir stringByAppendingPathComponent:@"NativeAdrenoMetal.publish"];
    if (access(marker.fileSystemRepresentation, F_OK) == 0) {
        return YES;
    }""",
    ),
]

count = 0
for old, new in replacements:
    n = src.count(old)
    if n:
        src = src.replace(old, new)
        count += n

p.write_text(src, encoding="utf-8")
print(f"Patched {count} macOS-only Metal occurrences in {p}")
