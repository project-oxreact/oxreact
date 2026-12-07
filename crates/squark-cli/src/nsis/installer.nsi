; SPDX-License-Identifier: MIT
Unicode true
RequestExecutionLevel user
SetCompressor zlib
!if ${NSIS_PACKEDVERSION} < 0x03011000
  !error "Use the audited NSIS 3.11 toolchain or pass --no-installer."
!endif
!if ${NSIS_PACKEDVERSION} >= 0x03012000
  !error "Use the audited NSIS 3.11 toolchain or pass --no-installer."
!endif
!include LogicLib.nsh
!include FileFunc.nsh
!include Win\COM.nsh
!include Win\Propkey.nsh
!include config.nsh
Name "${ID}"
Caption "$DisplayName"
OutFile "package.exe"
Icon "app.ico"
UninstallIcon "app.ico"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
ShowInstDetails show
AutoCloseWindow true
!define ARP "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ID}"
!define CLASSES "Software\Classes"
!define APP "$INSTDIR\current\app.exe"
!define OPEN '"${APP}" -- "%1"'
!define META "$INSTDIR\current\metadata.ini"
Var DisplayName
Var Stage
Var Previous
Var Relaunch
Var Index
Var Manifest
Var KeepManifest
Var Key
Var Label
Var Link
Var WaitPid

!macro Init PREFIX
Function ${PREFIX}.onInit
  SetShellVarContext current
  SetRegView 64
  ; Override /D and _?= for every operation on installed files.
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\${ID}"
  !if "${PREFIX}" == ""
    InitPluginsDir
    File "/oname=$PLUGINSDIR\metadata.ini" "metadata.ini"
    StrCpy $Manifest "$PLUGINSDIR\metadata.ini"
  !else
    StrCpy $Manifest "${META}"
  !endif
  ReadINIStr $DisplayName "$Manifest" app name
  ReadINIStr $Link "$Manifest" app link
  System::Call 'kernel32::CreateMutexW(p0,i0,w "Local\StrangeQuark.Install.${ID}")p.r0 ?e'
  Pop $1
  StrCmp $0 0 busy
  IntCmp $1 183 busy
  Return
busy:
  SetErrorLevel 1618
  Quit
FunctionEnd
!macroend
!insertmacro Init ""
!insertmacro Init "un"

Function ReadArguments
  System::Call 'kernel32::GetCommandLineW()p.r0'
  System::Call 'shell32::CommandLineToArgvW(p r0,*i .r1)p.r2'
  StrCmp $2 0 invalid
  StrCpy $3 1
next:
  IntCmp $3 $1 done
  IntOp $4 $3 * ${NSIS_PTR_SIZE}
  IntOp $4 $4 + $2
  System::Call '*$4(p.r5)'
  System::Call '*$5(&w${NSIS_MAX_STRLEN}.r6)'
  StrCmp $6 "/RELAUNCH" 0 +2
  StrCpy $Relaunch 1
  StrCmp $6 "/WAITPID" invalid
  StrCpy $7 $6 9
  StrCmp $7 "/WAITPID=" 0 advance
  StrCpy $7 $6 "" 9
  IntFmt $8 "%u" $7
  StrCmpS $8 $7 0 invalid
  StrCmp $7 "0" invalid
  StrCpy $WaitPid $7
advance:
  IntOp $3 $3 + 1
  Goto next
done:
  System::Call 'kernel32::LocalFree(p r2)'
  StrCmp $WaitPid "" finished
  System::Call 'kernel32::OpenProcess(i 0x100000,i0,i $WaitPid)p.r0 ?e'
  Pop $1
  StrCmp $0 0 0 wait
  IntCmp $1 87 finished
  SetErrorLevel 5
  Quit
wait:
  System::Call 'kernel32::WaitForSingleObject(p r0,i 15000)i.r1'
  System::Call 'kernel32::CloseHandle(p r0)'
  IntCmp $1 0 finished
  SetErrorLevel 1460
  Quit
invalid:
  SetErrorLevel 87
  Quit
finished:
FunctionEnd

; A process that has just exited can hold its executable a moment longer, so
; retry the exclusive open every 100 ms for 5 s before refusing.
!macro CheckIdle PREFIX
Function ${PREFIX}CheckIdle
  Push $0
  Push $1
  IfFileExists "${APP}" 0 idle
  StrCpy $1 50
retry:
  System::Call 'kernel32::CreateFileW(w "${APP}",i 0x40000000,i0,p0,i3,i0,p0)p.r0'
  StrCmp $0 -1 0 opened
  IntCmp $1 0 locked
  IntOp $1 $1 - 1
  Sleep 100
  Goto retry
opened:
  System::Call 'kernel32::CloseHandle(p r0)'
idle:
  Pop $1
  Pop $0
  Return
locked:
  SetErrorLevel 32
  IfSilent +2
  MessageBox MB_OK|MB_ICONEXCLAMATION "Close the running application and try again."
  Quit
FunctionEnd
!macroend
!insertmacro CheckIdle ""
!insertmacro CheckIdle "un."

; Remove only the registry values that still describe this particular app.
; Keep the default file-type value and Explorer's UserChoice intact.
!macro Clean PREFIX
Function ${PREFIX}CleanRegistrations
  StrCpy $Index 0
scheme:
  ReadINIStr $Key "$Manifest" schemes "$Index"
  StrCmp $Key "" files
  ReadINIStr $2 "$KeepManifest" scheme-set "$Key"
  StrCmp $2 "1" nextscheme
  ReadRegStr $0 HKCU "${CLASSES}\$Key\shell\open\command" ""
  StrCmp $0 '${OPEN}' 0 nextscheme
  DeleteRegValue HKCU "${CLASSES}\$Key\shell\open\command" ""
  DeleteRegKey /ifempty HKCU "${CLASSES}\$Key\shell\open\command"
  DeleteRegKey /ifempty HKCU "${CLASSES}\$Key\shell\open"
  DeleteRegKey /ifempty HKCU "${CLASSES}\$Key\shell"
  DeleteRegValue HKCU "${CLASSES}\$Key" "URL Protocol"
  ReadRegStr $0 HKCU "${CLASSES}\$Key" ""
  StrCmp $0 "URL:$Key" 0 +2
  DeleteRegValue HKCU "${CLASSES}\$Key" ""
  DeleteRegKey /ifempty HKCU "${CLASSES}\$Key"
nextscheme:
  IntOp $Index $Index + 1
  Goto scheme
files:
  ClearErrors
  StrCpy $Index 0
ext:
  ReadINIStr $Key "$Manifest" extensions "$Index"
  StrCmp $Key "" finished
  ReadINIStr $2 "$KeepManifest" extension-set "$Key"
  StrCmp $2 "1" nextext
  StrCpy $1 "${ID}.File.$Key"
  ReadRegStr $0 HKCU "${CLASSES}\$1\shell\open\command" ""
  StrCmp $0 '${OPEN}' 0 nextext
  ReadRegStr $0 HKCU "${CLASSES}\.$Key\OpenWithProgids" "$1"
  StrCmp $0 "" 0 +2
  DeleteRegValue HKCU "${CLASSES}\.$Key\OpenWithProgids" "$1"
  DeleteRegKey /ifempty HKCU "${CLASSES}\.$Key\OpenWithProgids"
  DeleteRegKey /ifempty HKCU "${CLASSES}\.$Key"
  ReadRegStr $0 HKCU "${CLASSES}\$1\shell\open\command" ""
  StrCmp $0 '${OPEN}' 0 nextext
  DeleteRegValue HKCU "${CLASSES}\$1\shell\open\command" ""
  DeleteRegKey /ifempty HKCU "${CLASSES}\$1\shell\open\command"
  DeleteRegKey /ifempty HKCU "${CLASSES}\$1\shell\open"
  DeleteRegKey /ifempty HKCU "${CLASSES}\$1\shell"
  ReadRegStr $0 HKCU "${CLASSES}\$1" ""
  ReadINIStr $Label "$Manifest" labels "$Index"
  StrCmp $0 $Label 0 +2
  DeleteRegValue HKCU "${CLASSES}\$1" ""
  DeleteRegKey /ifempty HKCU "${CLASSES}\$1"
nextext:
  IntOp $Index $Index + 1
  Goto ext
finished:
  ClearErrors
FunctionEnd
!macroend
!insertmacro Clean ""
!insertmacro Clean "un."

; Read the two underlying Classes hives explicitly in the native view.
!macro SkipExisting ROOT CLASS LABEL
  System::Call 'advapi32::RegOpenKeyExW(p ${ROOT},w "Software\Classes\${CLASS}",i0,i 0x20119,*p .r3)i.r4'
  ${If} $4 = 0
    System::Call 'advapi32::RegCloseKey(p r3)'
    Goto ${LABEL}
  ${ElseIf} $4 != 2
  ${AndIf} $4 != 3
    Goto ${LABEL}
  ${EndIf}
!macroend

Function Register
  StrCpy $Index 0
scheme:
  ReadINIStr $Key "$Manifest" schemes "$Index"
  StrCmp $Key "" files
  ; Never replace an existing handler, including a machine-wide handler.
  ReadRegStr $0 HKCU "${CLASSES}\$Key\shell\open\command" ""
  StrCmp $0 '${OPEN}' nextscheme
  !insertmacro SkipExisting 0x80000001 "$Key" nextscheme
  !insertmacro SkipExisting 0x80000002 "$Key" nextscheme
  ClearErrors
  WriteRegStr HKCU "${CLASSES}\$Key" "" "URL:$Key"
  WriteRegStr HKCU "${CLASSES}\$Key" "URL Protocol" ""
  WriteRegStr HKCU "${CLASSES}\$Key\shell\open\command" "" '${OPEN}'
  IfErrors failed
nextscheme:
  IntOp $Index $Index + 1
  Goto scheme
files:
  ClearErrors
  StrCpy $Index 0
ext:
  ReadINIStr $Key "$Manifest" extensions "$Index"
  StrCmp $Key "" arp
  ReadINIStr $Label "$Manifest" labels "$Index"
  StrCpy $1 "${ID}.File.$Key"
  ReadRegStr $0 HKCU "${CLASSES}\$1\shell\open\command" ""
  StrCmp $0 '${OPEN}' writeext
  !insertmacro SkipExisting 0x80000001 "$1" skipext
  !insertmacro SkipExisting 0x80000002 "$1" skipext
writeext:
  ClearErrors
  WriteRegStr HKCU "${CLASSES}\$1" "" "$Label"
  WriteRegStr HKCU "${CLASSES}\$1\shell\open\command" "" '${OPEN}'
  WriteRegStr HKCU "${CLASSES}\.$Key\OpenWithProgids" "$1" ""
  IfErrors failed
skipext:
  IntOp $Index $Index + 1
  Goto ext
arp:
  ClearErrors
  ReadINIStr $DisplayName "$Manifest" app name
  ReadINIStr $0 "$Manifest" app publisher
  ReadINIStr $1 "$Manifest" app version
  WriteRegStr HKCU "${ARP}" DisplayName "$DisplayName"
  WriteRegStr HKCU "${ARP}" Publisher "$0"
  WriteRegStr HKCU "${ARP}" DisplayVersion "$1"
  WriteRegStr HKCU "${ARP}" InstallLocation "$INSTDIR"
  WriteRegStr HKCU "${ARP}" DisplayIcon "${APP},0"
  WriteRegStr HKCU "${ARP}" UninstallString '"$INSTDIR\current\uninstall.exe"'
  WriteRegStr HKCU "${ARP}" QuietUninstallString '"$INSTDIR\current\uninstall.exe" /S'
  WriteRegDWORD HKCU "${ARP}" NoModify 1
  WriteRegDWORD HKCU "${ARP}" NoRepair 1
  Return
failed:
  SetErrors
FunctionEnd

; Create the link away from the Start menu until its AppUserModelID is saved.
Function MakeLink
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  StrCmp $0 0 failed
  ${IShellLink::SetPath} $0 '("${APP}").r9'
  IntCmp $9 0 +2
  Goto release
  ${IUnknown::QueryInterface} $0 '("${IID_IPropertyStore}",.r1).r9'
  IntCmp $9 0 +2
  Goto release
  System::Call '*${SYSSTRUCT_PROPERTYKEY}(${PKEY_AppUserModel_ID})p.r2'
  System::Call '*(&w${NSIS_MAX_STRLEN} "${ID}")p.r3'
  System::Call '*${SYSSTRUCT_PROPVARIANT}(${VT_LPWSTR},,p r3)p.r4'
  ${IPropertyStore::SetValue} $1 '($2,$4).r9'
  System::Free $4
  System::Free $3
  System::Free $2
  StrCmp $9 0 0 propertydone
  ${IPropertyStore::Commit} $1 '().r9'
propertydone:
  ${IUnknown::Release} $1 ""
  IntCmp $9 0 +2
  Goto release
  ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1).r9'
  IntCmp $9 0 +2
  Goto release
  ${IPersistFile::Save} $1 '("$Stage\start.lnk",1).r9'
  ${IUnknown::Release} $1 ""
release:
  ${IUnknown::Release} $0 ""
  StrCmp $9 0 ok
failed:
  SetErrors
  Return
ok:
  ClearErrors
FunctionEnd

; Return "absent", "owned" or "foreign" for the requested Start link.
; Read the stored target without resolving it or executing the link.
!macro LinkOwner PREFIX
Function ${PREFIX}LinkOwner
  StrCpy $R8 "foreign"
  StrCmp $R7 "" done
  StrCpy $1 0
character:
  StrCpy $0 $R7 1 $1
  StrCmp $0 "" valid
  StrCmp $0 "\" done
  StrCmp $0 "/" done
  StrCmp $0 ":" done
  IntOp $1 $1 + 1
  Goto character
valid:
  StrCpy $R6 "$SMPROGRAMS\${ID}\$R7.lnk"
  IfFileExists "$R6" load
  StrCpy $R8 "absent"
  Return
load:
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  StrCmp $0 0 done
  ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1).r9'
  StrCmp $9 0 0 release
  ${IPersistFile::Load} $1 '("$R6",0).r9'
  ${IUnknown::Release} $1 ""
  StrCmp $9 0 0 release
  ${IShellLink::GetPath} $0 '(.r2,${NSIS_MAX_STRLEN},0,4).r9'
  StrCmp $9 0 0 release
  StrCmp $2 "${APP}" 0 release
  StrCpy $R8 "owned"
release:
  ${IUnknown::Release} $0 ""
done:
  ClearErrors
FunctionEnd
!macroend
!insertmacro LinkOwner ""
!insertmacro LinkOwner "un."

!macro CleanPayload DIR
  Delete "${DIR}\app.exe"
  Delete "${DIR}\uninstall.exe"
  Delete "${DIR}\metadata.ini"
  Delete "${DIR}\start.lnk"
  Delete "${DIR}\LICENSE.txt"
  Delete "${DIR}\THIRD_PARTY_NOTICES.txt"
  RMDir "${DIR}"
!macroend

; Move just the files owned by setup. Other files in the installed directory
; keep their names and locations across upgrades, rollbacks and uninstall.
!macro MoveOne FROM TO FILE FAILURE
  IfFileExists "${FROM}\${FILE}" 0 +3
  Rename "${FROM}\${FILE}" "${TO}\${FILE}"
  IfErrors ${FAILURE}
!macroend

!macro MovePayload FROM TO FAILURE
  !insertmacro MoveOne "${FROM}" "${TO}" uninstall.exe ${FAILURE}
  !insertmacro MoveOne "${FROM}" "${TO}" start.lnk ${FAILURE}
  !insertmacro MoveOne "${FROM}" "${TO}" THIRD_PARTY_NOTICES.txt ${FAILURE}
  !insertmacro MoveOne "${FROM}" "${TO}" LICENSE.txt ${FAILURE}
  !insertmacro MoveOne "${FROM}" "${TO}" metadata.ini ${FAILURE}
  !insertmacro MoveOne "${FROM}" "${TO}" app.exe ${FAILURE}
!macroend

Section "Install"
  Call ReadArguments
  Call CheckIdle
  StrCpy $R7 $Link
  Call LinkOwner
  StrCmp $R8 "foreign" failed
  ReadRegStr $0 HKCU "${ARP}" InstallLocation
  StrCmp $0 "" locationok
  StrCmp $0 "$INSTDIR" 0 failed
locationok:
  CreateDirectory "$INSTDIR"
  ClearErrors
  GetTempFileName $Stage "$INSTDIR"
  IfErrors failed
  Delete "$Stage"
  SetOutPath "$Stage"
  File "app.exe"
  File "metadata.ini"
  File "THIRD_PARTY_NOTICES.txt"
  !ifdef APP_LICENSE
    File "LICENSE.txt"
  !endif
  WriteUninstaller "$Stage\uninstall.exe"
  IfErrors stagefailed
  Call MakeLink
  IfErrors stagefailed
  SetOutPath "$TEMP"
  IfFileExists "${META}" upgrade
  IfFileExists "${APP}" stagefailed
  IfFileExists "$INSTDIR\current\uninstall.exe" stagefailed
  IfFileExists "$INSTDIR\current\start.lnk" stagefailed
  IfFileExists "$INSTDIR\current\LICENSE.txt" stagefailed
  IfFileExists "$INSTDIR\current\THIRD_PARTY_NOTICES.txt" stagefailed
  Goto activate
upgrade:
  ReadINIStr $0 "${META}" app identifier
  StrCmp $0 "${ID}" 0 stagefailed
  GetTempFileName $Previous "$INSTDIR"
  IfErrors stagefailed
  Delete "$Previous"
  CreateDirectory "$Previous"
  IfErrors stagefailed
  !insertmacro MovePayload "$INSTDIR\current" "$Previous" restore
activate:
  ClearErrors
  CreateDirectory "$INSTDIR\current"
  IfErrors restore
  !insertmacro MovePayload "$Stage" "$INSTDIR\current" discardnew
  StrCmp $Previous "" register
  StrCpy $Manifest "$Previous\metadata.ini"
  StrCpy $KeepManifest "${META}"
  Call CleanRegistrations
register:
  StrCpy $Manifest "${META}"
  Call Register
  IfErrors rollback
  CreateDirectory "$SMPROGRAMS\${ID}"
  IfErrors rollback
  GetTempFileName $R5 "$SMPROGRAMS\${ID}"
  IfErrors rollback
  System::Call 'kernel32::CopyFileW(w "$INSTDIR\current\start.lnk",w "$R5",i0)i.r0'
  StrCmp $0 0 linkfailed
  System::Call 'kernel32::MoveFileExW(w "$R5",w "$SMPROGRAMS\${ID}\$Link.lnk",i 9)i.r0'
  StrCmp $0 0 linkfailed
  StrCmp $Previous "" success
  ReadINIStr $0 "$Previous\metadata.ini" app link
  StrCmp $0 "$Link" cleanprevious
  StrCpy $R7 $0
  Call LinkOwner
  StrCmp $R8 "owned" 0 +2
  System::Call 'kernel32::DeleteFileW(w "$R6")'
cleanprevious:
  !insertmacro CleanPayload "$Previous"
success:
  RMDir "$Stage"
  System::Call 'shell32::SHChangeNotify(i 0x08000000,i0,p0,p0)'
  StrCmp $Previous "" done
  StrCmp $Relaunch 1 0 done
  IfSilent 0 done
  ClearErrors
  Exec '"${APP}"'
  IfErrors failed
done:
  SetErrorLevel 0
  Return
linkfailed:
  Delete "$R5"
rollback:
  StrCpy $KeepManifest ""
  StrCmp $Previous "" +2
  StrCpy $KeepManifest "$Previous\metadata.ini"
  Call CleanRegistrations
  DeleteRegKey HKCU "${ARP}"
discardnew:
  !insertmacro CleanPayload "$INSTDIR\current"
restore:
  StrCmp $Previous "" stagefailed
  ClearErrors
  CreateDirectory "$INSTDIR\current"
  !insertmacro MovePayload "$Previous" "$INSTDIR\current" stagefailed
  RMDir "$Previous"
  StrCpy $Manifest "${META}"
  Call Register
stagefailed:
  SetOutPath "$TEMP"
  !insertmacro CleanPayload "$Stage"
failed:
  SetErrorLevel 1
  Abort
SectionEnd

Section "Uninstall"
  ReadINIStr $0 "${META}" app identifier
  StrCmp $0 "${ID}" +3
  SetErrorLevel 1
  Quit
  Call un.CheckIdle
  StrCpy $Manifest "${META}"
  Call un.CleanRegistrations
  ReadRegStr $0 HKCU "${ARP}" InstallLocation
  StrCmp $0 "$INSTDIR" 0 +2
  DeleteRegKey HKCU "${ARP}"
  StrCpy $R7 $Link
  Call un.LinkOwner
  StrCmp $R8 "owned" 0 +2
  System::Call 'kernel32::DeleteFileW(w "$R6")'
  RMDir "$SMPROGRAMS\${ID}"
  SetOutPath "$TEMP"
  !insertmacro CleanPayload "$INSTDIR\current"
  RMDir "$INSTDIR"
  System::Call 'shell32::SHChangeNotify(i 0x08000000,i0,p0,p0)'
  SetErrorLevel 0
SectionEnd
