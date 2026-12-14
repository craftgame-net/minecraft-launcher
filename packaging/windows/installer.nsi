; NSIS installer for CraftGame Launcher. Per-user, no elevation.
;
; Build: makensis /DVERSION=1.0.0 /DVERSION_NUM=1.0.0.0 /DEXE=<path\cgnml.exe> \
;                 /DOUTFILE=<path\CraftGameLauncher-Setup-1.0.0.exe> installer.nsi
;
; Flags: /S (silent), /D=<dir> (install dir, NSIS standard), --updated (set by
; the in-app updater): relaunch the app after a silent install.
;
; If the launcher is running, the installer asks the user to close it. A silent
; install without --updated exits with code 5 instead.
;
; An earlier install (the previous installer, appId "cgn.mcl", or this one) is
; found through its uninstall registry key, removed silently, and the new
; version is installed into the same folder. Exception: the legacy product
; name "cgn-launcher-setup" is migrated to the "CraftGame Launcher" folder.
; User data (%APPDATA%\CraftGame Launcher, %APPDATA%\Minecraft, game data) is
; never touched; the app migrates its own config.

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
ManifestDPIAware true

!ifndef VERSION
  !error "pass /DVERSION=x.y.z"
!endif
!ifndef VERSION_NUM
  !error "pass /DVERSION_NUM=x.y.z.0"
!endif
!ifndef EXE
  !error "pass /DEXE=path\to\cgnml.exe"
!endif
!ifndef OUTFILE
  !define OUTFILE "CraftGameLauncher-Setup-${VERSION}.exe"
!endif

!define PRODUCT_NAME "CraftGame Launcher"
!define LEGACY_NAME "cgn-launcher-setup"
!define PUBLISHER "CraftGame.net"
; GUID the previous installer wrote for appId "cgn.mcl" (UUID v5).
!define APP_GUID "58a8e862-c00e-5135-9b2a-df6be6cc3c85"
!define UNINSTALL_ROOT "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define UNINSTALL_EXE "Uninstall ${PRODUCT_NAME}.exe"

Name "${PRODUCT_NAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${PRODUCT_NAME}"
BrandingText "${PUBLISHER}"

VIProductVersion "${VERSION_NUM}"
VIAddVersionKey "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "FileDescription" "${PRODUCT_NAME} installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (C) ${PUBLISHER}"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!insertmacro GetParameters
!insertmacro GetOptions
!insertmacro GetParent
!insertmacro GetFileName

!define MUI_ICON "..\icons\icon.ico"
!define MUI_UNICON "..\icons\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\cgnml.exe"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Russian"

LangString AppRunning ${LANG_ENGLISH} "${PRODUCT_NAME} is running.$\r$\nClose it, then click Retry."
LangString AppRunning ${LANG_RUSSIAN} "${PRODUCT_NAME} запущен.$\r$\nЗакройте его и нажмите «Повтор»."

Var Updated
Var OldKey
Var OldUninst
Var OldDir
Var DefaultDir

; --- helpers (shared) -------------------------------------------------------

; Reads $R8 (UninstallString), writes $R7 = executable path (quotes and
; arguments stripped).
Function ParseUninstallString
  StrCpy $R7 ""
  StrCpy $R6 $R8 1
  ${If} $R6 == '"'
    StrCpy $R5 1
    ${Do}
      StrCpy $R6 $R8 1 $R5
      ${If} $R6 == '"'
      ${OrIf} $R6 == ""
        ${Break}
      ${EndIf}
      IntOp $R5 $R5 + 1
    ${Loop}
    IntOp $R5 $R5 - 1
    StrCpy $R7 $R8 $R5 1
  ${Else}
    ; Unquoted: cut at the first " /".
    StrCpy $R5 0
    ${Do}
      StrCpy $R6 $R8 2 $R5
      ${If} $R6 == " /"
      ${OrIf} $R6 == ""
        ${Break}
      ${EndIf}
      IntOp $R5 $R5 + 1
    ${Loop}
    StrCpy $R7 $R8 $R5
  ${EndIf}
FunctionEnd

; --- previous install detection ---------------------------------------------

; $R9 = Uninstall subkey name. Sets $OldKey/$OldUninst/$OldDir on first hit.
Function TryUninstallKey
  ${If} $OldKey != ""
    Return
  ${EndIf}
  ReadRegStr $R8 HKCU "${UNINSTALL_ROOT}\$R9" "UninstallString"
  ${If} $R8 == ""
    Return
  ${EndIf}
  Call ParseUninstallString
  ${IfNot} ${FileExists} "$R7"
    Return
  ${EndIf}
  StrCpy $OldKey $R9
  StrCpy $OldUninst $R7
  ReadRegStr $OldDir HKCU "${UNINSTALL_ROOT}\$R9" "InstallLocation"
  ${If} $OldDir == ""
    ReadRegStr $OldDir HKCU "Software\{${APP_GUID}}" "InstallLocation"
  ${EndIf}
  ${If} $OldDir == ""
    ReadRegStr $OldDir HKCU "Software\${APP_GUID}" "InstallLocation"
  ${EndIf}
  ${If} $OldDir == ""
    ${GetParent} "$OldUninst" $OldDir
  ${EndIf}
FunctionEnd

Function FindOldInstall
  StrCpy $OldKey ""
  StrCpy $OldUninst ""
  StrCpy $OldDir ""
  ; Known names: the previous installer used the app GUID (with or without
  ; braces) on current versions and the appId on older ones.
  StrCpy $R9 "{${APP_GUID}}"
  Call TryUninstallKey
  StrCpy $R9 "${APP_GUID}"
  Call TryUninstallKey
  StrCpy $R9 "cgn.mcl"
  Call TryUninstallKey
  ; Fallback: scan HKCU uninstall entries by display name.
  ${If} $OldKey == ""
    StrCpy $R4 0
    ${Do}
      EnumRegKey $R9 HKCU "${UNINSTALL_ROOT}" $R4
      ${If} $R9 == ""
        ${Break}
      ${EndIf}
      ReadRegStr $R3 HKCU "${UNINSTALL_ROOT}\$R9" "DisplayName"
      ${If} $R3 == "${PRODUCT_NAME}"
      ${OrIf} $R3 == "${LEGACY_NAME}"
        Call TryUninstallKey
      ${EndIf}
      IntOp $R4 $R4 + 1
    ${Loop}
  ${EndIf}
FunctionEnd

; --- running app check -----------------------------------------------------

; Windows keeps a running exe locked against writing, so a failed write-open
; means the launcher is running. An interactive install waits until the user
; closes it. A silent install without --updated exits with code 5. A silent
; --updated install continues: the updater is closing the app and the install
; section retries the delete.
Function CheckAppRunning
  ${IfNot} ${FileExists} "$INSTDIR\cgnml.exe"
    Return
  ${EndIf}
  ${Do}
    ClearErrors
    FileOpen $R0 "$INSTDIR\cgnml.exe" a
    ${IfNot} ${Errors}
      FileClose $R0
      ${Break}
    ${EndIf}
    ${If} ${Silent}
      ${If} $Updated == 1
        ${Break}
      ${EndIf}
      SetErrorLevel 5
      Abort
    ${EndIf}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(AppRunning)" IDRETRY retry
    Abort
    retry:
  ${Loop}
FunctionEnd

; --- init -------------------------------------------------------------------

Function .onInit
  StrCpy $Updated 0
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "--updated" $R1
  ${IfNot} ${Errors}
    StrCpy $Updated 1
  ${EndIf}

  StrCpy $DefaultDir "$LOCALAPPDATA\Programs\${PRODUCT_NAME}"
  Call FindOldInstall

  ; /D=<dir> wins over everything; otherwise reuse the old install folder,
  ; except for the legacy product folder, which migrates to the new one.
  ${If} $INSTDIR == $DefaultDir
  ${AndIf} $OldDir != ""
    ${GetFileName} "$OldDir" $R2
    ${If} $R2 == "${LEGACY_NAME}"
      ; Legacy location (it contains cgnml.exe in practice): migrate.
    ${Else}
      StrCpy $INSTDIR "$OldDir"
    ${EndIf}
  ${EndIf}

  Call CheckAppRunning
FunctionEnd

; --- install ----------------------------------------------------------------

Function RemoveOldInstall
  ${If} $OldUninst == ""
    Return
  ${EndIf}
  ${GetParent} "$OldUninst" $R0
  ; _?= keeps the uninstaller in place and makes ExecWait wait for it.
  ExecWait '"$OldUninst" /S /currentuser _?=$R0' $R1
  Delete "$OldUninst"

  ; Fallback when the old uninstaller failed: remove a recognisable launcher
  ; folder by hand. Never recurse into a folder with an unknown name.
  ${If} ${FileExists} "$OldDir\cgnml.exe"
    ${GetFileName} "$OldDir" $R2
    ${If} $R2 == "${LEGACY_NAME}"
    ${OrIf} $R2 == "${PRODUCT_NAME}"
      RMDir /r "$OldDir"
    ${EndIf}
  ${EndIf}
  ; Remove the legacy folder when it is empty (no-op otherwise).
  RMDir "$OldDir"
  DeleteRegKey HKCU "${UNINSTALL_ROOT}\$OldKey"
FunctionEnd

Section "Install"
  Call RemoveOldInstall

  ; Legacy shortcuts (desktop / start menu).
  Delete "$DESKTOP\${LEGACY_NAME}.lnk"
  Delete "$SMPROGRAMS\${LEGACY_NAME}.lnk"
  RMDir "$SMPROGRAMS\${LEGACY_NAME}"

  SetOutPath "$INSTDIR"

  ; The previous app may still be shutting down: retry while the exe is locked.
  StrCpy $R0 0
  ${While} ${FileExists} "$INSTDIR\cgnml.exe"
    ClearErrors
    Delete "$INSTDIR\cgnml.exe"
    ${IfNot} ${Errors}
      ${Break}
    ${EndIf}
    IntOp $R0 $R0 + 1
    ${If} $R0 > 20
      ${Break}
    ${EndIf}
    Sleep 500
  ${EndWhile}

  File "${EXE}"
  WriteUninstaller "$INSTDIR\${UNINSTALL_EXE}"

  ; Shortcuts.
  CreateShortCut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\cgnml.exe" "" "$INSTDIR\cgnml.exe" 0
  CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}.lnk" "$INSTDIR\cgnml.exe" "" "$INSTDIR\cgnml.exe" 0

  ; Pins and custom shortcuts (taskbar, Start, subfolders) that still point at
  ; the legacy cgn-launcher-setup.exe: re-point them to the new exe. Best
  ; effort: a failure here must never fail the install.
  InitPluginsDir
  FileOpen $R0 "$PLUGINSDIR\relink.ps1" w
  FileWrite $R0 `param([string]$$exe)$\r$\n`
  FileWrite $R0 `$$ErrorActionPreference = 'SilentlyContinue'$\r$\n`
  FileWrite $R0 `$$dirs = @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'), "$$env:APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned")$\r$\n`
  FileWrite $R0 `$$sh = New-Object -ComObject WScript.Shell$\r$\n`
  FileWrite $R0 `foreach ($$d in $$dirs) { Get-ChildItem -LiteralPath $$d -Filter *.lnk -Recurse | ForEach-Object {$\r$\n`
  FileWrite $R0 `  $$l = $$sh.CreateShortcut($$_.FullName)$\r$\n`
  FileWrite $R0 `  if ([IO.Path]::GetFileName($$l.TargetPath) -ieq '${LEGACY_NAME}.exe') {$\r$\n`
  FileWrite $R0 `    $$l.TargetPath = $$exe; $$l.WorkingDirectory = Split-Path $$exe; $$l.IconLocation = "$$exe,0"; $$l.Save()$\r$\n`
  FileWrite $R0 `  } } }$\r$\n`
  FileClose $R0
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\relink.ps1" "$INSTDIR\cgnml.exe"`
  Pop $R0

  ; cgnml:// scheme (same layout as crates/app/src/platform/windows.rs).
  WriteRegStr HKCU "Software\Classes\cgnml" "" "URL:cgnml"
  WriteRegStr HKCU "Software\Classes\cgnml" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\cgnml\DefaultIcon" "" '"$INSTDIR\cgnml.exe",0'
  WriteRegStr HKCU "Software\Classes\cgnml\shell\open\command" "" '"$INSTDIR\cgnml.exe" "%1"'

  ; Uninstall entry under the key name the previous installer wrote, so later
  ; updates find it.
  !define UK "${UNINSTALL_ROOT}\{${APP_GUID}}"
  WriteRegStr HKCU "${UK}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UK}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UK}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UK}" "DisplayIcon" "$INSTDIR\cgnml.exe"
  WriteRegStr HKCU "${UK}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UK}" "UninstallString" '"$INSTDIR\${UNINSTALL_EXE}" /currentuser'
  WriteRegStr HKCU "${UK}" "QuietUninstallString" '"$INSTDIR\${UNINSTALL_EXE}" /currentuser /S'
  WriteRegDWORD HKCU "${UK}" "NoModify" 1
  WriteRegDWORD HKCU "${UK}" "NoRepair" 1
  WriteRegStr HKCU "Software\{${APP_GUID}}" "InstallLocation" "$INSTDIR"

  ; Silent update: bring the app back (the interactive flow has a "Run" box).
  ${If} $Updated == 1
  ${AndIf} ${Silent}
    Exec '"$INSTDIR\cgnml.exe"'
  ${EndIf}
SectionEnd

; --- uninstall --------------------------------------------------------------

Section "Uninstall"
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"
  Delete "$SMPROGRAMS\${PRODUCT_NAME}.lnk"
  ReadRegStr $R0 HKCU "Software\Classes\cgnml\shell\open\command" ""
  ${If} $R0 == '"$INSTDIR\cgnml.exe" "%1"'
    DeleteRegKey HKCU "Software\Classes\cgnml"
  ${EndIf}
  DeleteRegKey HKCU "${UNINSTALL_ROOT}\{${APP_GUID}}"
  DeleteRegKey HKCU "Software\{${APP_GUID}}"
  Delete "$INSTDIR\cgnml.exe"
  Delete "$INSTDIR\${UNINSTALL_EXE}"
  ; Only removes the folder when nothing else is in it. User data lives elsewhere.
  RMDir "$INSTDIR"
SectionEnd
