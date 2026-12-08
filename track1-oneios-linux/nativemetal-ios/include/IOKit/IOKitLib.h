/* Minimal iOS SDK shim for <IOKit/IOKitLib.h> (symbols exist in iOS IOKit.framework at runtime). */
#ifndef XNU_IOS_SHIM_IOKITLIB_H
#define XNU_IOS_SHIM_IOKITLIB_H

#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef kern_return_t IOReturn;
typedef mach_port_t io_object_t;
typedef io_object_t io_registry_entry_t;
typedef io_object_t io_service_t;
typedef io_object_t io_connect_t;
typedef io_object_t io_iterator_t;
typedef char io_name_t[128];
typedef uint32_t IOOptionBits;

enum {
    kIOReturnSuccess      = 0,
    kIOReturnError        = (int)0xe00002bc,
    kIOReturnNoMemory     = (int)0xe00002bd,
    kIOReturnNoResources  = (int)0xe00002be,
    kIOReturnBadArgument  = (int)0xe00002c2,
    kIOReturnUnsupported  = (int)0xe00002c7,
    kIOReturnBusy         = (int)0xe00002d5,
    kIOReturnTimeout      = (int)0xe00002d6,
    kIOReturnNotReady     = (int)0xe00002d8,
    kIOReturnNotFound     = (int)0xe00002f0,
};

enum {
    kIOMapDefaultCache      = 0x00000000,
    kIOMapInhibitCache      = 0x00000100,
    kIOMapWriteThruCache    = 0x00000200,
    kIOMapCopybackCache     = 0x00000300,
    kIOMapWriteCombineCache = 0x00000400,
};

extern const mach_port_t kIOMainPortDefault;
extern const mach_port_t kIOMasterPortDefault;

CFMutableDictionaryRef IOServiceMatching(const char *name);
io_service_t IOServiceGetMatchingService(mach_port_t mainPort, CFDictionaryRef matching);
kern_return_t IOServiceGetMatchingServices(mach_port_t mainPort, CFDictionaryRef matching, io_iterator_t *existing);
io_object_t IOIteratorNext(io_iterator_t iterator);
kern_return_t IOObjectRetain(io_object_t object);
kern_return_t IOObjectRelease(io_object_t object);
kern_return_t IORegistryEntryGetRegistryEntryID(io_registry_entry_t entry, uint64_t *entryID);
kern_return_t IOServiceOpen(io_service_t service, task_port_t owningTask, uint32_t type, io_connect_t *connect);
kern_return_t IOServiceClose(io_connect_t connect);

kern_return_t IOConnectCallMethod(
    mach_port_t connection,
    uint32_t selector,
    const uint64_t *input,
    uint32_t inputCnt,
    const void *inputStruct,
    size_t inputStructCnt,
    uint64_t *output,
    uint32_t *outputCnt,
    void *outputStruct,
    size_t *outputStructCnt);

kern_return_t IOConnectCallScalarMethod(
    mach_port_t connection,
    uint32_t selector,
    const uint64_t *input,
    uint32_t inputCnt,
    uint64_t *output,
    uint32_t *outputCnt);

kern_return_t IOConnectCallStructMethod(
    mach_port_t connection,
    uint32_t selector,
    const void *inputStruct,
    size_t inputStructCnt,
    void *outputStruct,
    size_t *outputStructCnt);

kern_return_t IOConnectMapMemory64(
    io_connect_t connect,
    uint32_t memoryType,
    task_port_t intoTask,
    mach_vm_address_t *atAddress,
    mach_vm_size_t *ofSize,
    IOOptionBits options);

kern_return_t IOConnectUnmapMemory64(
    io_connect_t connect,
    uint32_t memoryType,
    task_port_t fromTask,
    mach_vm_address_t atAddress);

CFTypeRef IORegistryEntryCreateCFProperty(
    io_registry_entry_t entry,
    CFStringRef key,
    CFAllocatorRef allocator,
    IOOptionBits options);

kern_return_t IORegistryEntryGetName(io_registry_entry_t entry, io_name_t name);

#ifdef __cplusplus
}
#endif

#endif /* XNU_IOS_SHIM_IOKITLIB_H */
