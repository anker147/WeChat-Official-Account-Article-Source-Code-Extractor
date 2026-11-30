; 微信公众号推文源码提取工具 安装脚本（NSIS 3）
; 特性：
;  * 零注册表写入：只“读取”注册表以获取桌面/开始菜单的真实位置（桌面重定向到其他盘也能正确创建快捷方式）
;  * 用户级安装（%LOCALAPPDATA%\WxArticleExtractor），不需要管理员权限
;  * 增量安装：重复安装/升级只覆盖程序文件，config.json / history.json / 日志原样保留
;  * 卸载只删除本工具创建的文件与快捷方式（安装目录整体删除，无残余）

Unicode true

!define APPNAME "微信公众号推文源码提取工具"
!define EXENAME "wx-article-extractor.exe"
!define SHELLFOLDERS "Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders"

Name "${APPNAME}"
OutFile "..\target\installer\wx-article-extractor-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\WxArticleExtractor"
RequestExecutionLevel user
SetCompressor /SOLID lzma

VIProductVersion "0.1.15.0"
VIAddVersionKey /LANG=2052 "ProductName" "${APPNAME}"
VIAddVersionKey /LANG=2052 "FileDescription" "${APPNAME} 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "0.1.15"
VIAddVersionKey /LANG=2052 "ProductVersion" "0.1.15"
VIAddVersionKey /LANG=2052 "LegalCopyright" "黑龙江外国语学院信息工程学院"

; 中文安装向导（MUI2）：目录选择/安装/卸载页与按钮全部为简体中文
!include "MUI2.nsh"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

; 安装指针文件（非注册表）：记录上次安装路径，供下次安装自动寻找；
; 卸载时随之删除，无任何残余
!define INSTALLMARKDIR "$APPDATA\WxArticleExtractor"
!define INSTALLMARK "$APPDATA\WxArticleExtractor\installer.ini"

; 安装包启动时：自动寻找上次安装目录并预填。
; 注意：命令行显式给出 /D= 时（应用内静默更新），$INSTDIR 会不等于编译期默认目录，
; 此时必须无条件尊重 /D，不得用指针文件覆盖。
!define DEFAULTDIR "$LOCALAPPDATA\Programs\WxArticleExtractor"
Function .onInit
  ${If} $INSTDIR == "${DEFAULTDIR}"
    ; 未通过 /D 指定路径（使用默认值）：自动寻找上次安装目录
    ReadIniStr $R0 "${INSTALLMARK}" "install" "path"
    ${If} ${FileExists} "$R0\${EXENAME}"
      StrCpy $INSTDIR "$R0"
    ${ElseIf} ${FileExists} "$LOCALAPPDATA\WxArticleExtractor\${EXENAME}"
      ; 兜底：更早版本（v0.1.1）的默认安装位置
      StrCpy $INSTDIR "$LOCALAPPDATA\WxArticleExtractor"
    ${EndIf}
  ${EndIf}
FunctionEnd

; 读取用户真实桌面路径（含桌面重定向到其他盘的情况），结果存 $R0
Function GetDesktopDir
  ReadRegStr $R0 HKCU "${SHELLFOLDERS}" "Desktop"
  StrCmp $R0 "" 0 +2
    StrCpy $R0 "$DESKTOP"
  ExpandEnvStrings $R0 "$R0"
FunctionEnd

Function un.GetDesktopDir
  ReadRegStr $R0 HKCU "${SHELLFOLDERS}" "Desktop"
  StrCmp $R0 "" 0 +2
    StrCpy $R0 "$DESKTOP"
  ExpandEnvStrings $R0 "$R0"
FunctionEnd

Section "安装"
  ; 更新场景下主程序即将退出，稍候片刻避免文件占用
  Sleep 1000
  SetOutPath "$INSTDIR"
  File "..\target\release\${EXENAME}"
  File "..\README.md"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; 桌面快捷方式（真实桌面路径，桌面重定向也能正确放置）
  Call GetDesktopDir
  Pop $R0
  CreateShortCut "$R0\${APPNAME}.lnk" "$INSTDIR\${EXENAME}" "" "$INSTDIR\${EXENAME}" 0

  ; 开始菜单快捷方式（真实开始菜单路径，兜底 $SMPROGRAMS）
  ReadRegStr $R1 HKCU "${SHELLFOLDERS}" "Programs"
  StrCmp $R1 "" 0 +2
    StrCpy $R1 "$SMPROGRAMS"
  ExpandEnvStrings $R1 "$R1"
  CreateDirectory "$R1\${APPNAME}"
  CreateShortCut "$R1\${APPNAME}\${APPNAME}.lnk" "$INSTDIR\${EXENAME}" "" "$INSTDIR\${EXENAME}" 0
  CreateShortCut "$R1\${APPNAME}\卸载.lnk" "$INSTDIR\Uninstall.exe"

  ; 记录本次安装路径（供下次安装自动寻找，卸载时删除）
  CreateDirectory "${INSTALLMARKDIR}"
  WriteINIStr "${INSTALLMARK}" "install" "path" "$INSTDIR"

  ; 清理应用内更新下载的安装包所在 update\ 目录：
  ; 若本次安装器正是从该目录运行的，文件自身被占用无法立即删除，
  ; 因此启动一个延迟 3 秒的清理命令，待本安装器退出、文件解锁后删除
  IfFileExists "$INSTDIR\update\*.*" 0 +2
    Exec '"$SYSDIR\cmd.exe" /C ping -n 4 127.0.0.1 > nul & rmdir /s /q $\"$INSTDIR\update$\"'
SectionEnd

Section "Uninstall"
  ; 仅删除本工具创建的文件与目录（config/history/logs 为本工具数据，一并清除，无残余）
  RMDir /r "$INSTDIR\logs"
  RMDir /r "$INSTDIR\update"
  Delete "$INSTDIR\${EXENAME}"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\config.json"
  Delete "$INSTDIR\history.json"
  RMDir "$INSTDIR"

  Call un.GetDesktopDir
  Pop $R0
  Delete "$R0\${APPNAME}.lnk"

  ReadRegStr $R1 HKCU "${SHELLFOLDERS}" "Programs"
  StrCmp $R1 "" 0 +2
    StrCpy $R1 "$SMPROGRAMS"
  ExpandEnvStrings $R1 "$R1"
  Delete "$R1\${APPNAME}\${APPNAME}.lnk"
  Delete "$R1\${APPNAME}\卸载.lnk"
  RMDir "$R1\${APPNAME}"

  ; 删除安装指针文件（无残余）
  Delete "${INSTALLMARK}"
  RMDir "${INSTALLMARKDIR}"
SectionEnd
