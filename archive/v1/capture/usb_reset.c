// Relance la prise USB d'un iPhone (comme un débranchement-rebranchement), macOS. Demande root.
// USBDeviceReEnumerate : le Mac oublie l'appareil puis le redécouvre. Réglage conseillé :
// Confidentialité et sécurité › Autoriser la connexion des accessoires › Toujours (sinon macOS attend un accord).
// Usage : sudo usb-reset [numéro de série USB, avec ou sans tirets]
// Construction : cc -O2 -framework IOKit -framework CoreFoundation usb_reset.c -o usb-reset
#include <stdio.h>
#include <string.h>
#include <strings.h>
#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>
#include <IOKit/IOCFPlugIn.h>
#include <IOKit/usb/IOUSBLib.h>

static void texte(io_service_t s, const char *cle, char *sortie, size_t n) {
    sortie[0] = 0;
    CFStringRef cf = CFStringCreateWithCString(NULL, cle, kCFStringEncodingUTF8);
    CFTypeRef v = IORegistryEntryCreateCFProperty(s, cf, NULL, 0);
    CFRelease(cf);
    if (v && CFGetTypeID(v) == CFStringGetTypeID()) CFStringGetCString(v, sortie, n, kCFStringEncodingUTF8);
    if (v) CFRelease(v);
}

int main(int argc, char **argv) {
    char voulu[64] = "";
    if (argc > 1) {
        int j = 0;
        for (int i = 0; argv[1][i] && j < 63; i++) if (argv[1][i] != '-') voulu[j++] = argv[1][i];
        voulu[j] = 0;
    }
    io_iterator_t it;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOUSBHostDevice"), &it) != KERN_SUCCESS) return 3;
    int trouves = 0, code = 0;
    io_service_t s;
    while ((s = IOIteratorNext(it))) {
        char produit[128], serie[128];
        texte(s, "USB Product Name", produit, sizeof produit);
        texte(s, "USB Serial Number", serie, sizeof serie);
        if ((strncmp(produit, "iPhone", 6) && strncmp(produit, "iPad", 4)) || (voulu[0] && strcasecmp(serie, voulu))) {
            IOObjectRelease(s);
            continue;
        }
        IOCFPlugInInterface **greffon = NULL;
        IOUSBDeviceInterface **usb = NULL;
        SInt32 score;
        kern_return_t kr = IOCreatePlugInInterfaceForService(s, kIOUSBDeviceUserClientTypeID, kIOCFPlugInInterfaceID, &greffon, &score);
        if (kr == KERN_SUCCESS && greffon) {
            (*greffon)->QueryInterface(greffon, CFUUIDGetUUIDBytes(kIOUSBDeviceInterfaceID), (LPVOID *)&usb);
            (*greffon)->Release(greffon);
        }
        if (!usb) { printf("échec sur %s %s : interface USB indisponible\n", produit, serie); code = 1; IOObjectRelease(s); continue; }
        kr = (*usb)->USBDeviceOpen(usb);
        if (kr != KERN_SUCCESS) kr = (*usb)->USBDeviceOpenSeize(usb);
        if (kr == KERN_SUCCESS) {
            kr = (*usb)->USBDeviceReEnumerate(usb, 0);
            (*usb)->USBDeviceClose(usb);
        }
        (*usb)->Release(usb);
        if (kr == KERN_SUCCESS) { printf("relancé : %s %s\n", produit, serie); trouves++; }
        else { printf("échec sur %s %s : 0x%x (root nécessaire)\n", produit, serie, kr); code = 1; }
        IOObjectRelease(s);
    }
    IOObjectRelease(it);
    if (!trouves && !code) { printf("aucun iPhone trouvé sur l'USB\n"); return 2; }
    return code;
}
