; keyden 安装包脚本（NSIS 3 Unicode，仅当前用户）
; 入参由调用方通过 !define 提供：VERSION、OUTFILE、GUI、ICON、MIT_LICENSE、APACHE_LICENSE

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

Unicode true
Name "keyden"
OutFile "${OUTFILE}"
RequestExecutionLevel user

InstallDir "$LOCALAPPDATA\keyden"
InstallDirRegKey HKCU "Software\keyden" ""

; MUI2 界面保持默认参数，仅设置程序图标与双语选择
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_LANGDLL_ALLLANGUAGES

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_RESERVEFILE_LANGDLL

; 版本资源：VIProductVersion 需四段版本号，VERSION 形如 0.1.0
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "keyden"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "keyden"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "Copyright (c) 2024 tasselx; Copyright (c) 2026 r3d"

; 运行中或程序文件被占用时的提示
LangString KEYDEN_RUNNING ${LANG_SIMPCHINESE} "keyden 正在运行，请先退出后重试。"
LangString KEYDEN_RUNNING ${LANG_ENGLISH} "keyden is running. Please exit it and try again."
LangString KEYDEN_LOCKED ${LANG_SIMPCHINESE} "keyden 程序文件正被占用，请先退出 keyden 后重试。"
LangString KEYDEN_LOCKED ${LANG_ENGLISH} "The keyden program file is in use. Please exit keyden and try again."
LangString KEYDEN_UNSUPPORTED ${LANG_SIMPCHINESE} "keyden 仅支持 64 位 Windows，无法继续安装。"
LangString KEYDEN_UNSUPPORTED ${LANG_ENGLISH} "keyden requires 64-bit Windows and cannot be installed on this system."

Section "keyden"
  Call CheckNotRunning
  ${If} $1 == "1"
    Abort
  ${EndIf}

  SetOutPath "$INSTDIR"
  File /oname=keyden-app.exe "${GUI}"
  File /oname=LICENSE "${MIT_LICENSE}"
  File /oname=LICENSE-APACHE "${APACHE_LICENSE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\keyden.lnk" "$INSTDIR\keyden-app.exe" "" "$INSTDIR\keyden-app.exe" 0
  CreateShortcut "$DESKTOP\keyden.lnk" "$INSTDIR\keyden-app.exe" "" "$INSTDIR\keyden-app.exe" 0

  ; 当前用户安装目录与卸载登记项
  WriteRegStr HKCU "Software\keyden" "" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "DisplayName" "keyden"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "Publisher" "keyden"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "DisplayIcon" '"$INSTDIR\keyden-app.exe",0'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Call un.CheckNotRunning
  ${If} $1 == "1"
    Abort
  ${EndIf}

  ; 仅删除本脚本安装的文件
  Delete "$INSTDIR\keyden-app.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\LICENSE-APACHE"
  Delete "$INSTDIR\uninstall.exe"

  ; 仅删除本脚本创建的两个快捷方式
  Delete "$SMPROGRAMS\keyden.lnk"
  Delete "$DESKTOP\keyden.lnk"

  ; Run\keyden 仅在严格匹配已安装程序命令行时移除，保留便携版自启项
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "keyden"
  ${If} $0 S== '"$INSTDIR\keyden-app.exe" --hidden'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "keyden"
  ${EndIf}

  ; 仅删除本脚本写入的登记项
  DeleteRegValue HKCU "Software\keyden" ""
  DeleteRegKey /ifempty HKCU "Software\keyden"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\keyden"

  ; 仅当安装目录为空时移除，不递归、不触碰账户数据
  RMDir "$INSTDIR"
SectionEnd

; 运行实例或文件占用检查：仅提示并要求退出，不终止进程
!macro KEYDEN_CHECK_NOT_RUNNING FN
Function ${FN}
  ; 已有实例：keyden GPUI 托盘隐藏窗口类
  FindWindow $0 "KeydenGpuiTray" ""
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(KEYDEN_RUNNING)"
    StrCpy $1 "1"
    Return
  ${EndIf}

  ; 程序文件被占用：运行中的 exe 无法以追加方式打开
  ${If} ${FileExists} "$INSTDIR\keyden-app.exe"
    ClearErrors
    FileOpen $0 "$INSTDIR\keyden-app.exe" a
    ${If} ${Errors}
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(KEYDEN_LOCKED)"
      StrCpy $1 "1"
      Return
    ${EndIf}
    FileClose $0
  ${EndIf}

  StrCpy $1 "0"
FunctionEnd
!macroend

!insertmacro KEYDEN_CHECK_NOT_RUNNING CheckNotRunning
!insertmacro KEYDEN_CHECK_NOT_RUNNING un.CheckNotRunning

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "$(KEYDEN_UNSUPPORTED)"
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext current
  !insertmacro MUI_LANGDLL_DISPLAY
  Call CheckNotRunning
  ${If} $1 == "1"
    Abort
  ${EndIf}
FunctionEnd

Function un.onInit
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
  SetShellVarContext current
  Call un.CheckNotRunning
  ${If} $1 == "1"
    Abort
  ${EndIf}
FunctionEnd
