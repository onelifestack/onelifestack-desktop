; Installer hook (tauri.conf.json: bundle.windows.nsis.installerHooks).
;
; Why: the app used to be called "OneLifeStack" and is now "My Digital Well Being". The install folder, the
; uninstall entry, the Start menu and desktop shortcuts and the remembered folder are all named after the product, so
; an update from the old app would install a SECOND copy next to the old one. After this install has finished, this
; removes the old copy by hand.
;
; Why not run the old uninstaller: it can be told to delete the person's app data (the WebView's folder named after
; the app's identifier), and that must survive the rename. So this deletes the old program files (the uninstaller's
; file too, without ever running it), shortcuts and registry entries, one by one, and never a whole folder tree, never
; the app's data folders, and it starts no program.
;
; The in-app update starts this installer and only then quits, so the old exe may still be in use for a moment: its
; delete is tried for up to 15 s. If it still can't go (the old copy is running), the old copy is left whole, with its
; entry and shortcuts (the new copy's shortcuts are made already), and the next install tries again.

!macro NSIS_HOOK_POSTINSTALL
  ; where the old copy lives (Tauri wrote it, quoted or not)
  ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OneLifeStack" "InstallLocation"
  StrCpy $R1 $R0 1
  StrCmp $R1 '"' 0 +2
    StrCpy $R0 $R0 "" 1
  StrCpy $R1 $R0 1 -1
  StrCmp $R1 '"' 0 +2
    StrCpy $R0 $R0 -1

  ; a trailing backslash on either side doesn't make it another folder (StrCmp ignores case)
  StrCpy $R1 $R0 1 -1
  StrCmp $R1 "\" 0 +2
    StrCpy $R0 $R0 -1
  StrCpy $R3 $INSTDIR
  StrCpy $R1 $R3 1 -1
  StrCmp $R1 "\" 0 +2
    StrCpy $R3 $R3 -1

  ; nothing to do: no old copy
  StrCmp $R0 "" ols_old_copy_done

  ; An update (/UPDATE) makes no shortcuts of its own for a renamed product, and the old ones are removed below. So
  ; first give the new copy its Start menu shortcut (it carries the id Windows toasts need), and a desktop one if the
  ; old copy had one.
  StrCpy $R2 "0"
  IfFileExists "$DESKTOP\OneLifeStack.lnk" 0 +2
    StrCpy $R2 "1"
  IfFileExists "$SMPROGRAMS\${PRODUCTNAME}.lnk" ols_old_have_start 0
    CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  ols_old_have_start:
  StrCmp $R2 "1" 0 ols_old_no_desktop
  IfFileExists "$DESKTOP\${PRODUCTNAME}.lnk" ols_old_no_desktop 0
    CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
  ols_old_no_desktop:

  ; the same folder: its files are this copy's now (both builds' program is onelifestack-desktop.exe, so a file there
  ; can't tell the old copy from this one: only the folder can). Only the old registration goes.
  StrCmp $R0 $R3 ols_old_registration

  ; its program files, by exact name; a file that isn't there is fine. Tried every 0.5 s, 30 times.
  StrCpy $R1 0
  ols_old_exe_retry:
  ClearErrors
  IfFileExists "$R0\OneLifeStack.exe" 0 ols_old_no_exe_1
    Delete "$R0\OneLifeStack.exe"
  ols_old_no_exe_1:
  IfFileExists "$R0\onelifestack-desktop.exe" 0 ols_old_no_exe_2
    Delete "$R0\onelifestack-desktop.exe"
  ols_old_no_exe_2:
  IfErrors 0 ols_old_exe_gone
    IntOp $R1 $R1 + 1
    ; still running after 15 s: leave everything as it is
    IntCmp $R1 30 ols_old_copy_done 0 ols_old_copy_done
    Sleep 500
    Goto ols_old_exe_retry
  ols_old_exe_gone:

  ; the program is gone: its uninstaller file goes too (never run). If that one delete fails, the stray file is
  ; harmless once nothing points at it, so the registration still goes.
  Delete "$R0\uninstall.exe"
  ; only goes if the folder is empty now
  RMDir "$R0"

  ols_old_registration:
  Delete "$SMPROGRAMS\OneLifeStack.lnk"
  Delete "$DESKTOP\OneLifeStack.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OneLifeStack"
  DeleteRegKey HKCU "Software\OneLifeStack\OneLifeStack"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OneLifeStack"
  ols_old_copy_done:
!macroend
