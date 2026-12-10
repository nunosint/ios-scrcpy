// Réénumère l'appareil USB de ce numéro de série : macOS le voit partir puis revenir, comme un câble rebranché.
// Rend 0 si fait, -1 si absent de l'USB, sinon le code IOKit de l'échec.
#include <IOKit/IOKitLib.h>
#include <IOKit/IOCFPlugIn.h>
#include <IOKit/usb/IOUSBLib.h>
#include <strings.h>

int scx_reenumerer_usb(const char *serie) {
    io_iterator_t it;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOUSBHostDevice"), &it) != KERN_SUCCESS) return -2;
    int r = -1;
    io_service_t s;
    while ((s = IOIteratorNext(it))) {
        char lu[128] = {0};
        CFStringRef v = IORegistryEntryCreateCFProperty(s, CFSTR("USB Serial Number"), NULL, 0);
        if (v) {
            CFStringGetCString(v, lu, sizeof lu, kCFStringEncodingUTF8);
            CFRelease(v);
        }
        if (r == -1 && strcasecmp(lu, serie) == 0) {
            IOCFPlugInInterface **pi = NULL;
            SInt32 score;
            r = IOCreatePlugInInterfaceForService(s, kIOUSBDeviceUserClientTypeID, kIOCFPlugInInterfaceID, &pi, &score);
            if (r == 0 && pi) {
                IOUSBDeviceInterface650 **dev = NULL;
                (*pi)->QueryInterface(pi, CFUUIDGetUUIDBytes(kIOUSBDeviceInterfaceID650), (LPVOID *)&dev);
                (*pi)->Release(pi);
                if (dev) {
                    IOReturn ouvert = (*dev)->USBDeviceOpenSeize(dev);
                    r = (*dev)->USBDeviceReEnumerate(dev, 0);
                    if (ouvert == kIOReturnSuccess) (*dev)->USBDeviceClose(dev);
                    (*dev)->Release(dev);
                } else {
                    r = -3;
                }
            }
        }
        IOObjectRelease(s);
    }
    IOObjectRelease(it);
    return r;
}
