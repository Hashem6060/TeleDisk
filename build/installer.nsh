; Installs WinFsp together with TeleDisk (needed for the drive without a file size limit).
; Only installs if it is not already there. Windows asks for administrator permission for WinFsp.
!macro customInstall
  IfFileExists "$PROGRAMFILES32\WinFsp\bin\winfsp-x64.dll" teledisk_winfsp_ok 0
  IfFileExists "$PROGRAMFILES64\WinFsp\bin\winfsp-x64.dll" teledisk_winfsp_ok 0
  IfFileExists "$INSTDIR\resources\vendor\winfsp.msi" 0 teledisk_winfsp_ok
    DetailPrint "Installing WinFsp (the disk drive component)..."
    ExecWait '"$SYSDIR\msiexec.exe" /i "$INSTDIR\resources\vendor\winfsp.msi" /passive /norestart' $0
    DetailPrint "WinFsp: code $0"
  teledisk_winfsp_ok:
!macroend
