; phonecam installer (Windows 11, x64). Built by packaging/windows/build.sh dist:
;   makensis -DVERSION=1.0.0 -DBIN=<release dir> -DOUT=<setup.exe> phonecam.nsi
Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !error "VERSION not defined"
!endif

Name "phonecam"
OutFile "${OUT}"
InstallDir "$PROGRAMFILES64\phonecam"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
BrandingText "phonecam ${VERSION}"

!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\phonecam"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define CLSID "{11febcb2-31db-44ac-8740-bb7bb7a5f2c2}"

!define MUI_ICON "phonecam.ico"
!define MUI_UNICON "phonecam.ico"
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Start phonecam"
!define MUI_FINISHPAGE_RUN_FUNCTION StartUnelevated

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_COMPONENTS
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Stops phonecam and Windows' camera service so the DLL can be replaced
; (Frame Server keeps it loaded). An open call loses the camera briefly.
!macro StopEverything
  nsExec::Exec 'taskkill /im phonecam.exe /f'
  Pop $0
  nsExec::Exec 'net stop FrameServerMonitor'
  Pop $0
  nsExec::Exec 'net stop FrameServer'
  Pop $0
  Sleep 500
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "phonecam needs 64-bit Windows 11."
    Abort
  ${EndIf}
  SetRegView 64
  ReadRegStr $0 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion" "CurrentBuildNumber"
  ${If} $0 < 22000
    MessageBox MB_ICONSTOP "phonecam needs Windows 11."
    Abort
  ${EndIf}
FunctionEnd

Function StartUnelevated
  ; Through Explorer: the app runs as the signed-in user, not as admin.
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\phonecam.exe"'
FunctionEnd

Section "phonecam" SecMain
  SetRegView 64
  SetShellVarContext all
  !insertmacro StopEverything
  SetOutPath "$INSTDIR"
  File "${BIN}\phonecam.exe"
  File "${BIN}\phonecam_vcam.dll"
  File "/oname=phonecam.ico" "phonecam.ico"
  ExecWait '"$SYSDIR\regsvr32.exe" /s "$INSTDIR\phonecam_vcam.dll"' $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Registering the phonecam camera failed ($0)."
    Abort
  ${EndIf}

  ; Shared with the camera DLL (runs as LocalService). Users may only write
  ; output-size.txt (the picture size phonecam.exe advertises); the DLL's log
  ; folder is writable by SYSTEM, LocalService and Administrators only, so a
  ; standard user cannot redirect the service's file writes.
  CreateDirectory "$APPDATA\phonecam"
  nsExec::Exec 'icacls "$APPDATA\phonecam" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F /grant:r *S-1-5-32-544:(OI)(CI)F /grant:r *S-1-5-32-545:(OI)(CI)RX /grant:r *S-1-5-19:(OI)(CI)RX'
  Pop $0
  CreateDirectory "$APPDATA\phonecam\vcam"
  nsExec::Exec 'icacls "$APPDATA\phonecam\vcam" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F /grant:r *S-1-5-32-544:(OI)(CI)F /grant:r *S-1-5-19:(OI)(CI)M /grant:r *S-1-5-32-545:(OI)(CI)RX'
  Pop $0
  FileOpen $1 "$APPDATA\phonecam\output-size.txt" a
  FileClose $1
  nsExec::Exec 'icacls "$APPDATA\phonecam\output-size.txt" /grant *S-1-5-32-545:M'
  Pop $0

  nsExec::Exec 'netsh advfirewall firewall delete rule name="phonecam"'
  Pop $0
  nsExec::Exec 'netsh advfirewall firewall add rule name="phonecam" dir=in action=allow program="$INSTDIR\phonecam.exe" protocol=UDP profile=private'
  Pop $0

  WriteRegStr HKLM "${RUN_KEY}" "phonecam" '"$INSTDIR\phonecam.exe"'
  CreateShortcut "$SMPROGRAMS\phonecam.lnk" "$INSTDIR\phonecam.exe" "" "$INSTDIR\phonecam.ico"

  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "phonecam"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\phonecam.ico"
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKLM "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1

  nsExec::Exec 'net start FrameServer'
  Pop $0
SectionEnd

Section "un.phonecam" UnSecMain
  SectionIn RO
  SetRegView 64
  SetShellVarContext all
  !insertmacro StopEverything
  ExecWait '"$SYSDIR\regsvr32.exe" /s /u "$INSTDIR\phonecam_vcam.dll"'
  DeleteRegKey HKLM "Software\Classes\CLSID\${CLSID}"
  nsExec::Exec 'netsh advfirewall firewall delete rule name="phonecam"'
  Pop $0
  DeleteRegValue HKLM "${RUN_KEY}" "phonecam"
  Delete "$SMPROGRAMS\phonecam.lnk"
  Delete "$INSTDIR\phonecam.exe"
  Delete "$INSTDIR\phonecam_vcam.dll"
  Delete "$INSTDIR\phonecam.ico"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  RMDir /r "$APPDATA\phonecam"
  DeleteRegKey HKLM "${UNINST_KEY}"
  nsExec::Exec 'net start FrameServer'
  Pop $0
SectionEnd

Section /o "un.Also remove settings and pairing (all Windows accounts)" UnSecSettings
  ; The uninstaller runs elevated, maybe as another account (UAC with an
  ; administrator's password): remove phonecam's folders from every profile.
  SetRegView 64
  StrCpy $0 0
  loop:
    EnumRegKey $1 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList" $0
    StrCmp $1 "" done
    IntOp $0 $0 + 1
    ReadRegStr $2 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$1" "ProfileImagePath"
    StrCmp $2 "" loop
    ExpandEnvStrings $2 $2
    RMDir /r "$2\AppData\Roaming\phonecam"
    RMDir /r "$2\AppData\Local\phonecam"
    Goto loop
  done:
SectionEnd
