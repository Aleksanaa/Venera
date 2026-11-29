; SPDX-License-Identifier: MIT

!macro ApplyCheck SECTION BIT
  IntOp $0 $Selection & ${BIT}
  ${If} $0 == 0
    !insertmacro UnselectSection ${SECTION}
  ${Else}
    !insertmacro SelectSection ${SECTION}
  ${EndIf}
!macroend

Function SetComponentChecks
  !insertmacro ApplyCheck ${Panel} 2
  !insertmacro ApplyCheck ${Collector} 4
  !insertmacro ApplyCheck ${Transport} 8
FunctionEnd

Function DescribeTransport
  ${If} $TransportReady == 1
    StrCpy $TransportDescription "$(TransportReadyDesc)"
  ${ElseIf} $TransportInstalled == 1
    StrCpy $TransportDescription "$(TransportPendingDesc)"
  ${ElseIf} $TransportInstalled != 0
    StrCpy $TransportDescription "$(TransportUnknownDesc)"
  ${Else}
    StrCpy $TransportDescription "$(TransportAbsentDesc)"
  ${EndIf}
  ${If} $TransportAvailable == 1
    StrCpy $TransportDescription "$TransportDescription$\r$\n$(TransportPackaged)"
  ${Else}
    StrCpy $TransportDescription "$TransportDescription$\r$\n$(TransportNotPackaged)"
  ${EndIf}
FunctionEnd

Function MaintenancePage
  ${If} $RequestedTask != ""
  ${OrIf} $Installed != 1
    Abort
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "$(MaintenanceTitle)" "$(MaintenanceSubtitle)"
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    SetErrorLevel 1603
    Quit
  ${EndIf}
  StrCpy $UpdateRadio 0
  StrCpy $1 20
  ${If} $UpgradeAvailable == 1
    ${NSD_CreateLabel} 0 0 100% 20u "$(UpgradeVersions)"
    Pop $0
    ${NSD_CreateRadioButton} 0 20u 100% 11u "$(UpdateAction)"
    Pop $UpdateRadio
    ${NSD_CreateLabel} 11u 32u -11u 17u "$(UpdateDesc)"
    Pop $0
    StrCpy $1 50
  ${Else}
    ${NSD_CreateLabel} 0 0 100% 20u "$(InstalledOnly)"
    Pop $0
  ${EndIf}

  ${NSD_CreateRadioButton} 0 $1u 100% 11u "$(ModifyAction)"
  Pop $ModifyRadio
  IntOp $1 $1 + 12
  ${NSD_CreateLabel} 11u $1u -11u 17u "$(ModifyDesc)"
  Pop $0
  IntOp $1 $1 + 18
  ${NSD_CreateRadioButton} 0 $1u 100% 11u "$(RepairAction)"
  Pop $RepairRadio
  IntOp $1 $1 + 12
  ${NSD_CreateLabel} 11u $1u -11u 17u "$(RepairDesc)"
  Pop $0
  IntOp $1 $1 + 18
  ${NSD_CreateRadioButton} 0 $1u 100% 11u "$(RemoveAction)"
  Pop $2
  IntOp $1 $1 + 12
  ${NSD_CreateLabel} 11u $1u -11u 17u "$(RemoveDesc)"
  Pop $0

  ${If} $UpdateRadio != 0
  ${AndIf} $Task != "/modify"
  ${AndIf} $Task != "/repair"
  ${AndIf} $Task != "/uninstall"
    ${NSD_Check} $UpdateRadio
  ${ElseIf} $Task == "/repair"
    ${NSD_Check} $RepairRadio
  ${ElseIf} $Task == "/uninstall"
    ${NSD_Check} $2
  ${Else}
    ${NSD_Check} $ModifyRadio
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function MaintenanceLeave
  ${If} $UpdateRadio != 0
    ${NSD_GetState} $UpdateRadio $0
    ${If} $0 == ${BST_CHECKED}
      StrCpy $Task "update"
      Return
    ${EndIf}
  ${EndIf}
  ${NSD_GetState} $ModifyRadio $0
  ${NSD_GetState} $RepairRadio $1
  ${If} $0 == ${BST_CHECKED}
    StrCpy $Task "/modify"
  ${ElseIf} $1 == ${BST_CHECKED}
    StrCpy $Task "/repair"
  ${Else}
    StrCpy $Task "/uninstall"
  ${EndIf}
FunctionEnd

Function ComponentsPre
  ${If} $Task == "/repair"
  ${OrIf} $Task == "/uninstall"
    Abort
  ${EndIf}
  ; Resolve language strings with the wizard's active language table.
  Call DescribeTransport
FunctionEnd

!macro ReadCheck SECTION BIT
  ${If} ${SectionIsSelected} ${SECTION}
    IntOp $Selection $Selection | ${BIT}
  ${EndIf}
!macroend

Function ComponentsLeave
  StrCpy $Selection 1
  !insertmacro ReadCheck ${Panel} 2
  !insertmacro ReadCheck ${Collector} 4
  !insertmacro ReadCheck ${Transport} 8

  ${If} ${SectionIsSelected} ${Collector}
    ${Unless} ${SectionIsSelected} ${Panel}
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(NeedPanel)"
      Abort
    ${EndUnless}
    ${If} $TransportReady != 1
      ${Unless} ${SectionIsSelected} ${Transport}
        MessageBox MB_OK|MB_ICONEXCLAMATION "$(NeedTransport)"
        Abort
      ${EndUnless}
    ${EndIf}
  ${EndIf}
  ${If} ${SectionIsSelected} ${Transport}
  ${AndIf} $TransportReady != 1
  ${AndIf} $TransportAvailable != 1
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(TransportNotPackaged)"
    Abort
  ${EndIf}
FunctionEnd

Function ConfirmPage
  StrCpy $1 "$(InstallAction)"
  StrCpy $2 "$(InstallVersion)"
  StrCpy $3 ""
  StrCpy $4 ""
  ${If} $Task == "update"
    StrCpy $1 "$(UpdateAction)"
    StrCpy $2 "$(UpgradeVersions)"
  ${ElseIf} $Task == "/modify"
    StrCpy $1 "$(ModifyAction)"
    StrCpy $2 "$(InstalledOnly)"
  ${ElseIf} $Task == "/repair"
    StrCpy $1 "$(RepairAction)"
    StrCpy $2 "$(InstalledOnly)"
    StrCpy $3 "$(RepairDesc)"
  ${ElseIf} $Task == "/uninstall"
    StrCpy $1 "$(RemoveAction)"
    StrCpy $2 "$(InstalledOnly)"
    StrCpy $3 "$(RemoveSummary)"
  ${EndIf}
  ${If} $3 == ""
    StrCpy $3 "$(SelectedComponents)$\r$\n    $(GraphicsName)"
    IntOp $0 $Selection & 2
    ${If} $0 != 0
      StrCpy $3 "$3$\r$\n    $(PanelName)"
    ${EndIf}
    IntOp $0 $Selection & 4
    ${If} $0 != 0
      StrCpy $3 "$3$\r$\n    $(CollectorName)"
    ${EndIf}
    IntOp $0 $Selection & 8
    ${If} $0 != 0
      StrCpy $3 "$3$\r$\n    $(TransportName)"
    ${EndIf}
  ${EndIf}
  ${If} $Task != "/uninstall"
  ${AndIf} $TestSigning == 0
    ${If} $TestSigningOption == ""
      StrCpy $4 "$(TestSigningOff)"
    ${Else}
      StrCpy $4 "$(TestSigningRequested)"
    ${EndIf}
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "$(ConfirmTitle)" "$(ConfirmSubtitle)"
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    SetErrorLevel 1603
    Quit
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1
  SendMessage $0 ${WM_SETTEXT} 0 "STR:$1"
  ${NSD_CreateLabel} 0 0 100% 25u "$2"
  Pop $0
  ${NSD_CreateLabel} 0 32u 100% 64u "$3"
  Pop $0
  ${NSD_CreateLabel} 0 103u 100% 36u "$4"
  Pop $0
  nsDialogs::Show
FunctionEnd
