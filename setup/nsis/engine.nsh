; SPDX-License-Identifier: MIT

!macro ChooseCliTask ARG
  ${If} $RequestedTask != ""
    StrCpy $Status 87
  ${EndIf}
  StrCpy $RequestedTask "${ARG}"
!macroend

Function ParseOptions
  StrCpy $Status 0
  System::Call 'kernel32::GetCommandLineW() p.r0'
  System::Call 'shell32::CommandLineToArgvW(p r0, *i .r1) p.r0'
  ${If} $0 == 0
    StrCpy $Status 1603
    Return
  ${EndIf}
  StrCpy $2 $0
  StrCpy $3 1
  ${While} $3 < $1
    System::Int64Op $2 + ${NSIS_PTR_SIZE}
    Pop $2
    System::Call '*$2(p.r4)'
    System::Call 'kernel32::lstrcpynW(w .r5, p r4, i ${NSIS_MAX_STRLEN}) p'
    ${If} $5 == "/S"
    ${OrIf} $5 == "/quiet"
      SetSilent silent
    ${ElseIf} $5 == "/cleanup"
      SetSilent silent
      !insertmacro ChooseCliTask "/cleanup"
    ${ElseIf} $5 == "/modify"
      !insertmacro ChooseCliTask "/modify"
    ${ElseIf} $5 == "/repair"
      !insertmacro ChooseCliTask "/repair"
    ${ElseIf} $5 == "/uninstall"
      !insertmacro ChooseCliTask "/uninstall"
    ${ElseIf} $5 == "/testsigning"
      StrCpy $TestSigningOption " /testsigning"
    ${ElseIf} $5 == "/?"
    ${AndIf} $1 == 2
      StrCpy $RequestedTask "/?"
    ${Else}
      StrCpy $6 $5 12
      ${If} $6 == "/components="
      ${AndIf} $CliSelection == ""
        StrCpy $5 $5 "" 12
        Call ParseComponents
      ${Else}
        StrCpy $Status 87
      ${EndIf}
    ${EndIf}
    IntOp $3 $3 + 1
  ${EndWhile}
  System::Call 'kernel32::LocalFree(p r0) p'

  ${If} $RequestedTask == "/repair"
  ${OrIf} $RequestedTask == "/uninstall"
  ${OrIf} $RequestedTask == "/cleanup"
    ${If} $CliSelection != ""
      StrCpy $Status 87
    ${EndIf}
  ${EndIf}
  ${If} $RequestedTask == "/uninstall"
  ${OrIf} $RequestedTask == "/cleanup"
    ${If} $TestSigningOption != ""
      StrCpy $Status 87
    ${EndIf}
  ${EndIf}
FunctionEnd

; Parse the component list in $5 into the same mask used by inspection.
Function ParseComponents
  StrCpy $CliSelection 0
  ${Do}
    StrCpy $6 0
    ${Do}
      StrCpy $7 $5 1 $6
      ${If} $7 == ","
      ${OrIf} $7 == ""
        ${ExitDo}
      ${EndIf}
      IntOp $6 $6 + 1
    ${Loop}
    StrCpy $8 $5 $6
    ${If} $8 == "graphics"
      StrCpy $9 1
    ${ElseIf} $8 == "panel"
      StrCpy $9 2
    ${ElseIf} $8 == "collector"
      StrCpy $9 4
    ${ElseIf} $8 == "transport"
      StrCpy $9 8
    ${Else}
      StrCpy $Status 87
      Return
    ${EndIf}
    IntOp $8 $CliSelection & $9
    ${If} $8 != 0
      StrCpy $Status 87
      Return
    ${EndIf}
    IntOp $CliSelection $CliSelection | $9
    ${If} $7 == ""
      ${ExitDo}
    ${EndIf}
    IntOp $6 $6 + 1
    StrCpy $5 $5 "" $6
  ${Loop}
  IntOp $8 $CliSelection & 1
  ${If} $8 == 0
    StrCpy $Status 87
  ${EndIf}
FunctionEnd

Function ExtractEngine
  SetErrorLevel 1603
  ClearErrors
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  SetOverwrite try
  File /oname=venera-engine.exe "${ENGINE}"
  SetOverwrite on
  ${If} ${Errors}
    StrCpy $Status 1603
  ${EndIf}
FunctionEnd

Function InspectMachine
  ClearErrors
  ExecWait '"$PLUGINSDIR\venera-engine.exe" "/inspect=$PLUGINSDIR\state.ini"' $Status
  ${If} ${Errors}
    StrCpy $Status 1603
  ${EndIf}
  ${If} $Status != 0
    Return
  ${EndIf}

  ReadINIStr $Installed "$PLUGINSDIR\state.ini" "Venera" "Installed"
  ReadINIStr $InstalledVersion "$PLUGINSDIR\state.ini" "Venera" "InstalledVersion"
  ReadINIStr $Selection "$PLUGINSDIR\state.ini" "Venera" "Selection"
  ReadINIStr $TransportReady "$PLUGINSDIR\state.ini" "Venera" "TransportReady"
  ReadINIStr $TransportInstalled "$PLUGINSDIR\state.ini" "Venera" "TransportInstalled"
  ReadINIStr $TransportAvailable "$PLUGINSDIR\state.ini" "Venera" "TransportAvailable"
  ReadINIStr $TestSigning "$PLUGINSDIR\state.ini" "Venera" "TestSigning"
  IntOp $0 $Selection & 1
  ${If} $0 != 1
  ${OrIf} $Selection > 15
    StrCpy $Status 1603
    Return
  ${EndIf}
  ${If} $Installed != 0
  ${AndIf} $Installed != 1
    StrCpy $Status 1603
    Return
  ${EndIf}

  StrCpy $UpgradeAvailable 0
  ${If} $Installed == 1
    ; Use the four numeric parts for ordering, and display the full build version.
    ${WordFind} "$InstalledVersion" "." "+4{" $0
    ${If} $0 != ""
      ${VersionCompare} "${NUMVERSION}" "$0" $1
      ${If} $1 == 1
        StrCpy $UpgradeAvailable 1
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} $InstalledVersion == ""
    StrCpy $InstalledVersion "$(UnknownVersion)"
  ${EndIf}
  ${If} $CliSelection != ""
    StrCpy $Selection $CliSelection
  ${EndIf}
  Call SetComponentChecks
FunctionEnd

Function ExecuteTask
  StrCpy $0 ""
  ${If} $Task == ""
  ${OrIf} $Task == "update"
  ${OrIf} $Task == "/modify"
    ${If} ${Silent}
      ; In unattended mode the engine chooses the default selection.
      StrCpy $Selection $CliSelection
    ${EndIf}
    ${If} $Selection != ""
      StrCpy $0 " /components=graphics"
      IntOp $1 $Selection & 2
      ${If} $1 != 0
        StrCpy $0 "$0,panel"
      ${EndIf}
      IntOp $1 $Selection & 4
      ${If} $1 != 0
        StrCpy $0 "$0,collector"
      ${EndIf}
      IntOp $1 $Selection & 8
      ${If} $1 != 0
        StrCpy $0 "$0,transport"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  StrCpy $1 $Task
  ${If} $Task == "update"
    StrCpy $1 ""
  ${EndIf}
  StrCpy $2 $TestSigningOption
  ${If} $Task == "/uninstall"
  ${OrIf} $Task == "/cleanup"
    StrCpy $2 ""
  ${EndIf}

  DetailPrint "$(Working)"
  ClearErrors
  ExecWait '"$PLUGINSDIR\venera-engine.exe" /S "/frontend=$EXEPATH" $1$0$2' $Status
  ${If} ${Errors}
    StrCpy $Status 1603
  ${EndIf}
  SetErrorLevel $Status
  ${If} $Status == 0
    StrCpy $FinishText "$(Finished)"
  ${ElseIf} $Status == 3010
    StrCpy $FinishText "$(RestartRequired)"
    DetailPrint "$FinishText"
  ${Else}
    DetailPrint "$(OperationFailed)"
    DetailPrint "$(LogLocation)"
    Abort "$(OperationFailed)"
  ${EndIf}
FunctionEnd
