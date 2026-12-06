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
; The old copy must not be running when it is removed. The old app's in-app update starts this installer (passive) and
; only then quits, and a setup run by hand may find it in the tray. So before anything is installed
; (NSIS_HOOK_PREINSTALL, below; Tauri's own running-app check looks only at the new folder), the installer waits up to
; 10 s for the old program to quit, then closes it through the Restart Manager the way Tauri closes its own app (the old
; app gets the end-of-session messages and gives its page a last take). In a setup run by hand the person is asked
; first; Cancel stops the setup before anything is installed.
;
; After install the old exe's delete is still tried for up to 15 s. If it still can't go, its files and uninstall entry
; stay (it can be uninstalled from Settings, and the next install tries again), but its shortcuts and its start at
; login go anyway, so only the new copy shows and starts.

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
    ; still running after 15 s: its files and uninstall entry stay, its shortcuts and start at login go
    IntCmp $R1 30 ols_old_give_up 0 ols_old_give_up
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
  Goto ols_old_copy_done

  ols_old_give_up:
  Delete "$SMPROGRAMS\OneLifeStack.lnk"
  Delete "$DESKTOP\OneLifeStack.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OneLifeStack"
  ols_old_copy_done:
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; where the old copy lives, as after install (quotes and a trailing backslash trimmed)
  ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OneLifeStack" "InstallLocation"
  StrCpy $R1 $R0 1
  StrCmp $R1 '"' 0 +2
    StrCpy $R0 $R0 "" 1
  StrCpy $R1 $R0 1 -1
  StrCmp $R1 '"' 0 +2
    StrCpy $R0 $R0 -1
  StrCpy $R1 $R0 1 -1
  StrCmp $R1 "\" 0 +2
    StrCpy $R0 $R0 -1
  StrCpy $R3 $INSTDIR
  StrCpy $R1 $R3 1 -1
  StrCmp $R1 "\" 0 +2
    StrCpy $R3 $R3 -1

  ; no old copy, or in this very folder (Tauri's own check closes that one), or its program is gone already. The old
  ; program is onelifestack-desktop.exe (0.1.2 set no mainBinaryName either; a test checks this build's)
  StrCmp $R0 "" ols_pre_done
  StrCmp $R0 $R3 ols_pre_done
  IfFileExists "$R0\onelifestack-desktop.exe" 0 ols_pre_done

  ; the in-app update: the old app quits on its own just after starting this. A running exe can't be opened for
  ; writing; nothing is written to it. Tried every 0.5 s, 20 times.
  StrCpy $R1 0
  ols_pre_wait:
  ClearErrors
  FileOpen $R2 "$R0\onelifestack-desktop.exe" a
  IfErrors ols_pre_running
    FileClose $R2
    Goto ols_pre_done
  ols_pre_running:
  IntOp $R1 $R1 + 1
  IntCmp $R1 20 ols_pre_close 0 ols_pre_close
  Sleep 500
  Goto ols_pre_wait

  ; still running after 10 s: closed through the Restart Manager (asked first in a setup run by hand)
  ols_pre_close:
  IfSilent ols_pre_shut 0
  StrCmp $PassiveMode 1 ols_pre_shut 0
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "OneLifeStack is still running. Choose OK to close it, so My Digital Well Being can take its place." IDOK ols_pre_shut
    Abort "OneLifeStack is still running. Quit it from the tray, then run this setup again."
  ols_pre_shut:
  !insertmacro RestartManager_ShutdownFile "$R0\onelifestack-desktop.exe" $R2
  ols_pre_done:
!macroend
