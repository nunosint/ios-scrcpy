; Installateur Windows (par utilisateur, sans droits d'administrateur). Construit par paquet-windows.sh.
; /S : silencieux ; /SERVICE : sur un serveur ; /RELANCER : rouvre l'app à la fin (mise à jour depuis l'app).
Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"
Name "ios-scrcpy"
OutFile "${SORTIE}"
InstallDir "$LOCALAPPDATA\Programs\ios-scrcpy"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ManifestDPIAware true
!define MUI_ICON "${ICONE}"
!define MUI_UNICON "${ICONE}"
!define CLE "Software\Microsoft\Windows\CurrentVersion\Uninstall\ios-scrcpy"
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\ios-scrcpy.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "French"
!insertmacro MUI_LANGUAGE "English"
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1036 "ProductName" "ios-scrcpy"
VIAddVersionKey /LANG=1036 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1036 "FileDescription" "Installation d'ios-scrcpy"
VIAddVersionKey /LANG=1036 "LegalCopyright" "nunosint"

; Un fichier encore ouvert : attendu 30 s (app ou ferme qui se ferme), jamais tué. $OUVERT vaut 1 s'il l'est toujours.
Var OUVERT
Var ESSAIS
!macro ATTENDRE FICHIER
  StrCpy $OUVERT 0
  StrCpy $1 0
  ${Do}
    ${IfNot} ${FileExists} "${FICHIER}"
      ${ExitDo}
    ${EndIf}
    ClearErrors
    FileOpen $0 "${FICHIER}" a
    ${IfNot} ${Errors}
      FileClose $0
      ${ExitDo}
    ${EndIf}
    IntOp $1 $1 + 1
    ${If} $1 > $ESSAIS
      StrCpy $OUVERT 1
      ${ExitDo}
    ${EndIf}
    Sleep 500
  ${Loop}
!macroend

; Toujours ouvert (gardiens de WDA, ferme du serveur) : Windows laisse renommer un programme en marche. Il continue
; sur l'ancien fichier, effacé à l'installation suivante.
!macro LIBERER FICHIER
  Delete "${FICHIER}.ancien*"
  !insertmacro ATTENDRE "${FICHIER}"
  ${If} $OUVERT = 1
    StrCpy $2 1
    ${While} ${FileExists} "${FICHIER}.ancien$2"
      IntOp $2 $2 + 1
    ${EndWhile}
    ClearErrors
    Rename "${FICHIER}" "${FICHIER}.ancien$2"
    ${If} ${Errors}
      MessageBox MB_OK|MB_ICONEXCLAMATION "ios-scrcpy est encore ouvert : quitte-le (clic droit sur son icône, près de l'heure) puis relance l'installation." /SD IDOK
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${EndIf}
!macroend

; Fermer la fenêtre range l'app près de l'heure : elle tourne encore, et « Lancer ios-scrcpy » à la fin ne ferait que
; montrer l'ancienne version (une seule app à la fois). Fermée d'ici, sa ferme le voit et s'arrête proprement. Cherchée
; par son nom : après une installation par-dessus, l'ancienne tourne depuis un fichier renommé.
!macro FERMER NOM
  nsExec::Exec 'cmd /c tasklist /NH /FI "IMAGENAME eq ${NOM}" | find /I "${NOM}"'
  Pop $0
  ${If} $0 == 0
    MessageBox MB_OKCANCEL|MB_ICONINFORMATION "ios-scrcpy est encore ouvert, près de l'heure. Il va être fermé pour installer la nouvelle version.$\r$\n$\r$\nios-scrcpy is still running, next to the clock. It will be closed to install the new version." /SD IDOK IDOK +2
    Quit
    nsExec::Exec 'taskkill /F /IM "${NOM}"'
    Pop $0
    Sleep 1000
  ${EndIf}
!macroend

Section
  ${IfNot} ${Silent}
    !insertmacro FERMER "ios-scrcpy.exe"
  ${EndIf}
  ; /SERVICE : installé par SSH sur un serveur, dont la ferme est relancée juste après : rien à attendre
  StrCpy $ESSAIS 60
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/SERVICE" $R1
  ${IfNot} ${Errors}
    StrCpy $ESSAIS 0
  ${EndIf}
  !insertmacro LIBERER "$INSTDIR\ios-scrcpy.exe"
  !insertmacro LIBERER "$INSTDIR\scx.exe"
  SetOutPath "$INSTDIR"
  File "${DOSSIER}\ios-scrcpy.exe"
  File "${DOSSIER}\scx.exe"
  File /r "${DOSSIER}\Resources"
  WriteUninstaller "$INSTDIR\desinstaller.exe"
  ; Le service USB d'Apple, à la première installation : Windows demande l'accord une fois. Jamais en silencieux
  ; (mise à jour, ou serveur : installer/windows.ps1 s'en charge). Refusé, l'app marche, sans iPhone sur ce PC.
  ${IfNot} ${Silent}
    DetailPrint "Service USB d'Apple (téléchargé chez Apple, sous sa licence)…"
    nsExec::ExecToLog 'powershell -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\Resources\pilote-apple.ps1"'
    Pop $0
  ${EndIf}
  CreateShortcut "$SMPROGRAMS\ios-scrcpy.lnk" "$INSTDIR\ios-scrcpy.exe"
  ${IfNot} ${Silent}
    CreateShortcut "$DESKTOP\ios-scrcpy.lnk" "$INSTDIR\ios-scrcpy.exe"
  ${EndIf}
  WriteRegStr HKCU "${CLE}" "DisplayName" "ios-scrcpy"
  WriteRegStr HKCU "${CLE}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${CLE}" "DisplayIcon" "$INSTDIR\ios-scrcpy.exe"
  WriteRegStr HKCU "${CLE}" "Publisher" "nunosint"
  WriteRegStr HKCU "${CLE}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${CLE}" "UninstallString" '"$INSTDIR\desinstaller.exe"'
  WriteRegStr HKCU "${CLE}" "QuietUninstallString" '"$INSTDIR\desinstaller.exe" /S'
  WriteRegDWORD HKCU "${CLE}" "NoModify" 1
  WriteRegDWORD HKCU "${CLE}" "NoRepair" 1
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/RELANCER" $R1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\ios-scrcpy.exe"'
  ${EndIf}
SectionEnd

; Les réglages (~\.config\scx, ~\ios-ferme) restent : seuls les fichiers installés partent.
Section "Uninstall"
  StrCpy $ESSAIS 60
  !insertmacro ATTENDRE "$INSTDIR\ios-scrcpy.exe"
  ${If} $OUVERT = 0
    !insertmacro ATTENDRE "$INSTDIR\scx.exe"
  ${EndIf}
  ${If} $OUVERT = 1
    MessageBox MB_OK|MB_ICONEXCLAMATION "ios-scrcpy est encore ouvert : quitte-le (clic droit sur son icône, près de l'heure) puis recommence." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
  Delete "$INSTDIR\*.ancien*"
  Delete "$INSTDIR\ios-scrcpy.exe"
  Delete "$INSTDIR\scx.exe"
  RMDir /r "$INSTDIR\Resources"
  Delete "$INSTDIR\desinstaller.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\ios-scrcpy.lnk"
  Delete "$DESKTOP\ios-scrcpy.lnk"
  DeleteRegKey HKCU "${CLE}"
SectionEnd
