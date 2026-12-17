; Freefall-setup.exe: the folder of out\stage in one file that installs itself,
; for this user only and without administrator rights.
;
;   makensis /DVERSION=0.2.0-windows.4 setup.nsi      ->  out\Freefall-<version>-setup.exe
;
; Freefall-setup.exe /S installs without a window, uninstall.exe /S removes it.
Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
RequestExecutionLevel user

!ifndef VERSION
  !error "give the version: makensis /DVERSION=0.2.0-windows.4 setup.nsi"
!endif
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Freefall for Windows"

Name "Freefall"
OutFile "out\Freefall-${VERSION}-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Freefall"
BrandingText "Freefall ${VERSION}"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!define MUI_ICON "freefall.ico"
!define MUI_UNICON "freefall.ico"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TEXT "AI that uses your Windows apps: you say what you want done, and it does it.$\r$\n$\r$\nFreefall is installed for you only, in your own folder. You bring the AI: Claude Code or Codex signed in on this computer, or an API key.$\r$\n$\r$\nSpaleVoice 1.21.0 and newer brings Freefall along, so with it you do not need this."
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION OpenIt
!define MUI_FINISHPAGE_RUN_TEXT "Open Freefall"
!define MUI_FINISHPAGE_LINK "How to use it"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/spixyy7/freefall-windows#install"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "out\stage\LICENSE.txt"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "0.2.0.4"
VIAddVersionKey "ProductName" "Freefall for Windows"
VIAddVersionKey "FileDescription" "Freefall for Windows setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "(c) 2026 Freefall contributors, MIT"

; Its own folders are moved aside before they are replaced: that fails as a
; whole while Freefall runs, so a half-replaced program is never left behind.
!macro TAKE_AWAY folder
  ${If} ${FileExists} "$INSTDIR\${folder}\*.*"
    RMDir /r "$INSTDIR\${folder}.old"
    ClearErrors
    Rename "$INSTDIR\${folder}" "$INSTDIR\${folder}.old"
    ${If} ${Errors}
      MessageBox MB_OK|MB_ICONEXCLAMATION "Freefall is running. Close it, then start this again." /SD IDOK
      SetErrorLevel 2
      Quit
    ${EndIf}
    RMDir /r "$INSTDIR\${folder}.old"
  ${EndIf}
!macroend

Function OpenIt
  ExecShell "open" "$SMPROGRAMS\Freefall.lnk"
FunctionEnd

Section "Freefall"
  SetShellVarContext current
  ; The client holds bin open for as long as it lives, so it is asked first.
  !insertmacro TAKE_AWAY "bin"
  !insertmacro TAKE_AWAY "brain"
  SetOutPath "$INSTDIR"
  File /r "out\stage\*.*"
  File "freefall.ico"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Freefall.lnk" "$INSTDIR\freefall.cmd" "" "$INSTDIR\freefall.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Freefall for Windows"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Freefall contributors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\freefall.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/spixyy7/freefall-windows"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  SectionGetSize 0 $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  !insertmacro TAKE_AWAY "bin"
  !insertmacro TAKE_AWAY "brain"
  ; By name, so that nothing somebody else put there goes with it.
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\freefall.cmd"
  Delete "$INSTDIR\freefall-brain.cmd"
  Delete "$INSTDIR\freefall.ico"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Freefall.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
