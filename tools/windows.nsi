Unicode true
!include "MUI2.nsh"
Name "RLxMusic Community"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\RLxMusic Community"
RequestExecutionLevel user
SetCompressor /SOLID lzma
!define MUI_ICON "..\assets\icon.ico"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\rlxmusic.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "SimpChinese"

Section "RLxMusic Community" SecApp
  SectionIn RO
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File "${INPUT}\rlxmusic.exe"
  File "${INPUT}\LICENSE"
  File "${INPUT}\NOTICE"
  File "${INPUT}\ThirdPartyNotices.zip"
  File "${INPUT}\README.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortCut "$SMPROGRAMS\RLxMusic Community.lnk" "$INSTDIR\rlxmusic.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RLxMusicCommunity" "DisplayName" "RLxMusic Community"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RLxMusicCommunity" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RLxMusicCommunity" "UninstallString" '"$INSTDIR\Uninstall.exe"'
SectionEnd

Section "创建桌面快捷方式" SecDesktop
  SetShellVarContext current
  CreateShortCut "$DESKTOP\RLxMusic Community.lnk" "$INSTDIR\rlxmusic.exe"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecApp} "安装播放器并创建开始菜单快捷方式。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "在当前用户的桌面上创建快捷方式。"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  SetShellVarContext current
  Delete "$DESKTOP\RLxMusic Community.lnk"
  Delete "$SMPROGRAMS\RLxMusic Community.lnk"
  Delete "$INSTDIR\rlxmusic.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\NOTICE"
  Delete "$INSTDIR\ThirdPartyNotices.zip"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RLxMusicCommunity"
SectionEnd
