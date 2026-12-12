#!/usr/bin/env python3
"""Génère le raccourci « ios-scrcpy » (Raccourcis d'Apple) que la session installe sur l'iPhone.

Le raccourci reçoit une commande en texte (« avion-oui », « wifi-non », « etat »…), l'exécute par les actions
officielles d'Apple, puis copie le résultat dans le presse-papiers : la session le relit par CoreDevice. Ni WDA ni
toucher à l'écran : lancé par l'URL shortcuts://run-shortcut, il marche dans tous les modes.

Les identifiants et paramètres des actions viennent des frameworks d'Apple (ActionKit/WorkflowKit, cache dyld du
Mac). Après une mise à jour d'iOS, une action renommée fait échouer le raccourci avec un message clair : rien ne
cherche un bouton à l'aveugle.

    python3 generer.py              # écrit ios-scrcpy.shortcut (non signé) puis le signe (macOS : shortcuts sign)
"""
import plistlib
import subprocess
import sys
import uuid
from pathlib import Path

ICI = Path(__file__).resolve().parent
NOM = "ios-scrcpy"
OBJET = "￼"  # place d'une variable dans un texte de Raccourcis

# commande → (action, paramètres)
REGLAGES = {
    "avion": ("is.workflow.actions.airplanemode.set", "OnValue"),
    "wifi": ("is.workflow.actions.wifi.set", "OnValue"),
    "donnees": ("is.workflow.actions.cellulardata.set", "OnValue"),
    "bluetooth": ("is.workflow.actions.bluetooth.set", "OnValue"),
    "economie": ("is.workflow.actions.lowpowermode.set", "OnValue"),
    "partage": ("is.workflow.actions.personalhotspot.set", "OnValue"),
}

# lignes de « etat » : (clé, action, paramètres)
ETAT = [
    ("wifi_reseau", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "Network Name"}),
    ("wifi_bssid", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "BSSID"}),
    ("wifi_rssi", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "RSSI"}),
    ("wifi_bruit", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "Noise"}),
    ("wifi_canal", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "Channel Number"}),
    ("wifi_norme", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "Wi-Fi Standard"}),
    ("wifi_debit_tx", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "TX Rate"}),
    ("wifi_debit_rx", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Wi-Fi", "WFWiFiDetail": "RX Rate"}),
    ("cell_operateur", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Cellular", "WFCellularDetail": "Carrier Name"}),
    ("cell_radio", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Cellular", "WFCellularDetail": "Radio Technology"}),
    ("cell_barres", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Cellular", "WFCellularDetail": "Number of Signal Bars"}),
    ("cell_pays", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Cellular", "WFCellularDetail": "Country Code"}),
    ("cell_itinerance", "is.workflow.actions.getwifi", {"WFNetworkDetailsNetwork": "Cellular", "WFCellularDetail": "Is Roaming Abroad"}),
    ("ip_locale", "is.workflow.actions.getipaddress", {"WFIPAddressSourceOption": "Local", "WFIPAddressTypeOption": "IPv4"}),
    ("ip_publique", "is.workflow.actions.getipaddress", {"WFIPAddressSourceOption": "External", "WFIPAddressTypeOption": "IPv4"}),
    ("batterie", "is.workflow.actions.getbatterylevel", {}),
]


def action(ident, params=None):
    return {"WFWorkflowActionIdentifier": ident, "WFWorkflowActionParameters": params or {}}


def sortie(u, nom="Résultat"):
    return {"OutputUUID": u, "Type": "ActionOutput", "OutputName": nom}


def texte(morceaux):
    """Texte de Raccourcis : chaînes et sorties d'actions ({"sortie": uuid}) mêlées"""
    chaine, pieces = "", {}
    for m in morceaux:
        if isinstance(m, str):
            chaine += m
        else:
            m = m["sortie"]
            # positions en unités UTF-16, comme NSString
            pieces[f"{{{len(chaine.encode('utf-16-le')) // 2}, 1}}"] = sortie(m)
            chaine += OBJET
    return {"Value": {"string": chaine, "attachmentsByRange": pieces}, "WFSerializationType": "WFTextTokenString"}


def entree():
    return {"Value": {"Type": "ExtensionInput"}, "WFSerializationType": "WFTextTokenAttachment"}


COMMANDE = "0D6B1C2E-5C1A-4E55-9C77-5C5C1E0A0001"  # sortie de l'action Texte qui tient la commande reçue


def si(commande, corps):
    """« Si <commande reçue> est <commande> ». La condition porte sur une action Texte : sur l'entrée du raccourci
    brute, Raccourcis ne sait pas que c'est du texte et laisse la valeur comparée vide (« Choisissez une valeur »)."""
    g = str(uuid.uuid4()).upper()
    return [action("is.workflow.actions.conditional", {
        "GroupingIdentifier": g, "WFControlFlowMode": 0, "WFCondition": 4, "WFConditionalActionString": commande,
        "WFInput": {"Type": "Variable", "Variable": {"Value": sortie(COMMANDE, "Texte"), "WFSerializationType": "WFTextTokenAttachment"}}}),
        *corps,
        action("is.workflow.actions.conditional", {"GroupingIdentifier": g, "WFControlFlowMode": 2})]


def copier(morceaux):
    u = str(uuid.uuid4()).upper()
    return [action("is.workflow.actions.gettext", {"UUID": u, "WFTextActionText": texte(morceaux)}),
            action("is.workflow.actions.setclipboard", {"WFInput": {"Value": sortie(u, "Texte"), "WFSerializationType": "WFTextTokenAttachment"}})]


def raccourci():
    # la commande reçue, en texte
    actions = [action("is.workflow.actions.gettext", {"UUID": COMMANDE, "WFTextActionText": {
        "Value": {"string": OBJET, "attachmentsByRange": {"{0, 1}": {"Type": "ExtensionInput"}}}, "WFSerializationType": "WFTextTokenString"}})]
    for cle, (ident, param) in REGLAGES.items():
        for mot, valeur in (("oui", True), ("non", False)):
            cmd = f"{cle}-{mot}"
            actions += si(cmd, [action(ident, {param: valeur}), *copier([f"ios-scrcpy:ok:{cmd}"])])
    for mot, op in (("connecter", "Connect"), ("deconnecter", "Disconnect")):
        cmd = f"vpn-{mot}"
        actions += si(cmd, [action("is.workflow.actions.vpn.set", {"WFVPNOperation": op}), *copier([f"ios-scrcpy:ok:{cmd}"])])
    # état : une ligne « clé=valeur » par mesure
    corps, morceaux = [], ["ios-scrcpy:etat\n"]
    for cle, ident, params in ETAT:
        u = str(uuid.uuid4()).upper()
        corps.append(action(ident, {"UUID": u, **params}))
        morceaux += [f"{cle}=", {"sortie": u}, "\n"]
    actions += si("etat", corps + copier(morceaux))
    # « Rien » pour finir : sans lui, le raccourci renvoie le texte copié à l'appelant, et iOS demande
    # « Autoriser à produire 1 élément texte ? » à chaque lancement par URL
    actions.append(action("is.workflow.actions.nothing"))
    return {
        "WFWorkflowMinimumClientVersion": 900, "WFWorkflowMinimumClientVersionString": "900",
        "WFWorkflowClientVersion": "4018.0.4",
        "WFWorkflowIcon": {"WFWorkflowIconStartColor": 463140863, "WFWorkflowIconGlyphNumber": 59446},
        "WFWorkflowInputContentItemClasses": ["WFStringContentItem"],
        "WFWorkflowHasShortcutInputVariables": True,
        "WFWorkflowOutputContentItemClasses": [], "WFWorkflowTypes": [], "WFWorkflowImportQuestions": [],
        "WFWorkflowActions": actions,
    }


if __name__ == "__main__":
    brut = ICI / f"{NOM}-non-signe.shortcut"
    brut.write_bytes(plistlib.dumps(raccourci(), fmt=plistlib.FMT_BINARY))
    signe = ICI / f"{NOM}.shortcut"
    r = subprocess.run(["shortcuts", "sign", "--mode", "anyone", "--input", str(brut), "--output", str(signe)], capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"signature : {r.stderr.strip() or r.stdout.strip()}")
    print(f"{signe} ({signe.stat().st_size} octets)")
