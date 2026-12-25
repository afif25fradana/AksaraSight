; Pre-install check for Microsoft Visual C++ v14 Redistributable (x64, 14.52 or later).
; Uses the 64-bit registry view instead of $SYSDIR to avoid WOW64 redirection.
; Requires Major > 14 or (Major == 14 and Minor >= 52) for the MSVC runtime used by llama.cpp b13368.
!macro NSIS_HOOK_PREINSTALL
  !define _AKSARA_VCREDIST_UID ${__LINE__}

  Push $0
  Push $1
  Push $2

  StrCpy $2 0

  SetRegView 64
  ClearErrors
  ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Installed"
  ${IfNot} ${Errors}
  ${AndIf} $0 = 1
    ClearErrors
    ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Major"
    ${IfNot} ${Errors}
      IntCmp $0 14 _aksara_vcredist_chk_minor_${_AKSARA_VCREDIST_UID} _aksara_vcredist_done_${_AKSARA_VCREDIST_UID} _aksara_vcredist_ok_${_AKSARA_VCREDIST_UID}
    _aksara_vcredist_chk_minor_${_AKSARA_VCREDIST_UID}:
      ClearErrors
      ReadRegDWORD $1 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Minor"
      ${IfNot} ${Errors}
        IntCmp $1 52 _aksara_vcredist_ok_${_AKSARA_VCREDIST_UID} _aksara_vcredist_done_${_AKSARA_VCREDIST_UID} _aksara_vcredist_ok_${_AKSARA_VCREDIST_UID}
      ${EndIf}
      Goto _aksara_vcredist_done_${_AKSARA_VCREDIST_UID}
    _aksara_vcredist_ok_${_AKSARA_VCREDIST_UID}:
      StrCpy $2 1
    _aksara_vcredist_done_${_AKSARA_VCREDIST_UID}:
    ${EndIf}
  ${EndIf}
  ClearErrors
  SetRegView lastused

  ${If} $2 <> 1
    Pop $2
    Pop $1
    Pop $0
    MessageBox MB_YESNO|MB_ICONEXCLAMATION "AksaraSight requires the Microsoft Visual C++ v14 Redistributable (x64, 14.52 or later).$\r$\n$\r$\nPlease install the x64 Visual C++ Redistributable and re-run this installer.$\r$\n$\r$\nOpen the Microsoft download page now?" /SD IDNO IDYES _aksara_open_vcredist_${_AKSARA_VCREDIST_UID}
    Goto _aksara_cleanup_vcredist_${_AKSARA_VCREDIST_UID}
  _aksara_open_vcredist_${_AKSARA_VCREDIST_UID}:
    ExecShell "open" "https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist"
  _aksara_cleanup_vcredist_${_AKSARA_VCREDIST_UID}:
    ; Release the $INSTDIR working-directory handle set by Section Install before RMDir.
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
    ${If} ${Silent}
      Abort
    ${Else}
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${EndIf}

  Pop $2
  Pop $1
  Pop $0

  !undef _AKSARA_VCREDIST_UID
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RMDir /r "$LOCALAPPDATA\AksaraSight\models"
    RMDir /r "$LOCALAPPDATA\AksaraSight\runtimes"
    RMDir /r "$LOCALAPPDATA\AksaraSight\logs"
    SetOutPath "$TEMP"
    RMDir "$LOCALAPPDATA\AksaraSight"
    RMDir "$INSTDIR"
    Delete "$APPDATA\AksaraSight\settings.json"
    Delete "$APPDATA\AksaraSight\settings.json.tmp"
    Delete "$APPDATA\AksaraSight\settings.json.*.tmp"
    RMDir "$APPDATA\AksaraSight"
  ${EndIf}
!macroend
