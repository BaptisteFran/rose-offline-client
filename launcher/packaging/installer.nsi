Unicode true
RequestExecutionLevel user

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

!define PRODUCT_ID "RosePortalNative"
!define PRODUCT_NAME "Rose Portal Native"
!define INSTALL_DIR "$LOCALAPPDATA\Programs\${PRODUCT_NAME}"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT_ID}"
!define UNINSTALL_EXE "Uninstall${PRODUCT_ID}.exe"
!define SHORTCUT_DIR "$SMPROGRAMS\${PRODUCT_ID}"
!define SHORTCUT "${SHORTCUT_DIR}\${PRODUCT_NAME}.lnk"

Name "${PRODUCT_NAME}"
InstallDir "${INSTALL_DIR}"
OutFile "setup.exe"
VIProductVersion "${BOOTSTRAP_VERSION}.0"
VIAddVersionKey "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey "FileDescription" "Rose Portal Native installer"
VIAddVersionKey "FileVersion" "${BOOTSTRAP_VERSION}"
VIAddVersionKey "ProductVersion" "${BOOTSTRAP_VERSION}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
    ${IfNot} ${RunningX64}
        MessageBox MB_OK|MB_ICONSTOP "Rose Portal Native requires 64-bit Windows." /SD IDOK
        Abort
    ${EndIf}
    SetShellVarContext current
    ; Keep the native directory even if the caller passes NSIS's /D option.
    StrCpy $INSTDIR "${INSTALL_DIR}"
FunctionEnd

Function un.onInit
    SetShellVarContext current
    StrCpy $INSTDIR "${INSTALL_DIR}"
FunctionEnd

Section
    SetOutPath "$INSTDIR"
    File "rose-launcher.exe"
    File "launcher.toml"
    File "update-public.key"
    File "asset.key"
    File "LICENSE"
!ifdef WITH_GAME_DEFAULT
    File "game-default.toml"
    ; Record ownership across upgrades that omit the optional template.
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "InstalledGameDefault" 1
!endif

    WriteUninstaller "$INSTDIR\${UNINSTALL_EXE}"
    CreateDirectory "${SHORTCUT_DIR}"
    CreateShortCut "${SHORTCUT}" "$INSTDIR\rose-launcher.exe"

    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT_NAME}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${BOOTSTRAP_VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\rose-launcher.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\${UNINSTALL_EXE}"'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
    SetOutPath "$TEMP"
    ReadRegDWORD $0 HKCU "${UNINSTALL_KEY}" "InstalledGameDefault"
    ClearErrors
    Delete "$INSTDIR\rose-launcher.exe"
    Delete "$INSTDIR\launcher.toml"
    Delete "$INSTDIR\update-public.key"
    Delete "$INSTDIR\asset.key"
    Delete "$INSTDIR\LICENSE"
    StrCmp $0 "1" 0 +2
        Delete "$INSTDIR\game-default.toml"
    Delete "${SHORTCUT}"
    IfErrors 0 files_removed
        MessageBox MB_OK|MB_ICONSTOP "Could not remove all bootstrap files. Close the launcher and try uninstalling again." /SD IDOK
        Abort
files_removed:
    Delete "$INSTDIR\${UNINSTALL_EXE}"
    RMDir "${SHORTCUT_DIR}"
    RMDir "$INSTDIR"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
