Unicode true
Name "RLxMusic Community"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\RLxMusic Community"
RequestExecutionLevel user
SetCompressor /SOLID lzma
Icon "..\assets\icon.ico"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
Section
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
Section "Uninstall"
  SetShellVarContext current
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
