// Lit ou change la configuration USB d'un iPhone (macOS). Demande root.
// Sans option : affiche la configuration actuelle et le nombre de configurations.
// --activer-recopie : demande à l'iPhone de publier sa configuration « recopie d'écran » (QuickTime).
// Avec --config N : bascule l'iPhone sur cette configuration (celle qui expose « Valeria » porte la recopie
// d'écran de QuickTime ; macOS y passe seul d'habitude, mais reste parfois bloqué après un redémarrage).
// Construction : cc -O2 -framework IOKit -framework CoreFoundation usb_config.c -o usb-config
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
    int config = -1, recopie = 0;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--config") && i + 1 < argc) config = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--activer-recopie")) recopie = 1;
        else { int j = 0; for (int k = 0; argv[i][k] && j < 63; k++) if (argv[i][k] != '-') voulu[j++] = argv[i][k]; voulu[j] = 0; }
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
        trouves++;
        IOCFPlugInInterface **greffon = NULL;
        IOUSBDeviceInterface **usb = NULL;
        SInt32 score;
        kern_return_t kr = IOCreatePlugInInterfaceForService(s, kIOUSBDeviceUserClientTypeID, kIOCFPlugInInterfaceID, &greffon, &score);
        if (kr == KERN_SUCCESS && greffon) {
            (*greffon)->QueryInterface(greffon, CFUUIDGetUUIDBytes(kIOUSBDeviceInterfaceID), (LPVOID *)&usb);
            (*greffon)->Release(greffon);
        }
        if (!usb) { printf("interface USB indisponible\n"); code = 1; IOObjectRelease(s); continue; }
        UInt8 nombre = 0, actuelle = 0;
        (*usb)->GetNumberOfConfigurations(usb, &nombre);
        (*usb)->GetConfiguration(usb, &actuelle);
        if (recopie) {
            // La requête qu'envoie macOS pour que l'iPhone publie sa configuration « recopie d'écran »
            // (celle qui porte l'interface Valeria) : l'appareil se réannonce ensuite avec une configuration de plus.
            kr = (*usb)->USBDeviceOpen(usb);
            if (kr != KERN_SUCCESS) kr = (*usb)->USBDeviceOpenSeize(usb);
            if (kr == KERN_SUCCESS) {
                IOUSBDevRequest requete = {0};
                requete.bmRequestType = USBmakebmRequestType(kUSBOut, kUSBVendor, kUSBDevice);
                requete.bRequest = 0x52;
                requete.wValue = 0x00;
                requete.wIndex = 0x02;
                requete.wLength = 0;
                kr = (*usb)->DeviceRequest(usb, &requete);
                (*usb)->USBDeviceClose(usb);
            }
            if (kr == KERN_SUCCESS) printf("recopie d'écran activée (%d configurations avant)\n", nombre);
            else { printf("échec : 0x%x (root nécessaire)\n", kr); code = 1; }
        } else if (config < 0) {
            printf("{\"serie\":\"%s\",\"configuration\":%d,\"configurations\":%d}\n", serie, actuelle, nombre);
        } else {
            kr = (*usb)->USBDeviceOpen(usb);
            if (kr != KERN_SUCCESS) kr = (*usb)->USBDeviceOpenSeize(usb);
            if (kr == KERN_SUCCESS) {
                kr = (*usb)->SetConfiguration(usb, (UInt8)config);
                (*usb)->USBDeviceClose(usb);
            }
            if (kr == KERN_SUCCESS) printf("configuration %d appliquée (était %d)\n", config, actuelle);
            else { printf("échec : 0x%x (root nécessaire)\n", kr); code = 1; }
        }
        (*usb)->Release(usb);
        IOObjectRelease(s);
    }
    IOObjectRelease(it);
    if (!trouves) { printf("aucun iPhone trouvé sur l'USB\n"); return 2; }
    return code;
}
