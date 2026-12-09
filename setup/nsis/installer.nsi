; SPDX-License-Identifier: MIT
Unicode true
ManifestDPIAware true
RequestExecutionLevel admin
SetCompressor /SOLID lzma
Name "Venera"
OutFile "${OUTFILE}"
BrandingText "Venera ${VERSION}"
VIProductVersion "${NUMVERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "Venera"
VIAddVersionKey /LANG=1033 "FileDescription" "Venera Setup"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) 2026 Aleksana and the Venera contributors"

!include MUI2.nsh
!include LogicLib.nsh
!include Sections.nsh
!include WordFunc.nsh
!include nsDialogs.nsh

Var RequestedTask
Var Task
Var CliSelection
Var TestSigningOption
Var Status
Var Installed
Var InstalledVersion
Var Selection
Var UpgradeAvailable
Var TransportReady
Var TransportInstalled
Var TransportAvailable
Var TestSigning
Var TransportDescription
Var FinishText
Var UpdateRadio
Var ModifyRadio
Var RepairRadio

!define MUI_ICON "${ICON}"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "${HEADERBMP}"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${WELCOMEBMP}"
!define MUI_LANGDLL_ALLLANGUAGES
!define MUI_LANGDLL_WINDOWTITLE "Venera · Language / 语言"
!define MUI_LANGDLL_INFO "Choose your language. / 请选择语言。"
ShowInstDetails show

!define MUI_WELCOMEPAGE_TEXT "$(WelcomeBody)"
!insertmacro MUI_PAGE_WELCOME
Page custom MaintenancePage MaintenanceLeave
!define MUI_LICENSEPAGE_TEXT_TOP "$(LicenseIntro)"
!define MUI_LICENSEPAGE_TEXT_BOTTOM "$(LicenseBottom)"
!define MUI_LICENSEPAGE_BUTTON "$(ContinueButton)"
!insertmacro MUI_PAGE_LICENSE "${LICENSEFILE}"
!define MUI_PAGE_CUSTOMFUNCTION_PRE ComponentsPre
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE ComponentsLeave
!define MUI_COMPONENTSPAGE_TEXT_TOP "$(ComponentsIntro)"
!define MUI_COMPONENTSPAGE_TEXT_DESCRIPTION_INFO "$(ComponentsHint)"
!insertmacro MUI_PAGE_COMPONENTS
Page custom ConfirmPage
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_NOREBOOTSUPPORT
!define MUI_FINISHPAGE_TEXT "$FinishText"
!define MUI_FINISHPAGE_TEXT_LARGE
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"
!include "strings.nsh"

Section "$(GraphicsName)" Graphics
  SectionIn RO
SectionEnd

Section /o "$(PanelName)" Panel
SectionEnd

Section /o "$(CollectorName)" Collector
SectionEnd

Section /o "$(TransportName)" Transport
SectionEnd

Section "-VeneraSetup"
  Call ExecuteTask
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${Graphics} "$(GraphicsDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${Panel} "$(PanelDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${Collector} "$(CollectorDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${Transport} "$TransportDescription"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

!include "engine.nsh"
!include "venera-pages.nsh"

Function .onInit
  Call ParseOptions
  ${If} $Status != 0
    ${Unless} ${Silent}
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(Usage)"
    ${EndUnless}
    SetErrorLevel $Status
    Abort
  ${EndIf}
  ${If} $RequestedTask == "/?"
    ${Unless} ${Silent}
      MessageBox MB_OK|MB_ICONINFORMATION "$(Usage)"
    ${EndUnless}
    SetErrorLevel 0
    Abort
  ${EndIf}

  SetErrorLevel 1602
  !insertmacro MUI_LANGDLL_DISPLAY
  Call ExtractEngine
  ${If} $Status == 0
    StrCpy $Task $RequestedTask
    ${Unless} ${Silent}
      Call InspectMachine
    ${EndUnless}
  ${EndIf}
  ${If} $Status != 0
    SetErrorLevel $Status
    ${Unless} ${Silent}
      MessageBox MB_OK|MB_ICONSTOP "$(InspectFailed)"
    ${EndUnless}
    Abort
  ${EndIf}
  SetErrorLevel 1602
FunctionEnd
