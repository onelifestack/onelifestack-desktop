; Installer hook (tauri.conf.json: bundle.windows.nsis.installerHooks).
;
; Since 14 Dec 2026 (owner) the app installs for all users (perMachine, so setup asks for administrator rights) in
; C:\Program Files\OneLifeStack\MyDigitalWellbeing. Tauri's own default would be "Program Files\My Digital Wellbeing":
; ols_default_dir below swaps that default for ours, on the folder page (.onGUIInit) and, for a silent setup that
; shows no pages, just before the files go in. A folder the person picks, a /D= one or the remembered one stays.
; A per-machine setup writes shortcuts for all users; the older per-user copies' shortcuts and registry entries live
; in the person's own profile, so the clean-ups below switch to it (SetShellVarContext current) and back.
;
; Why: the app used to be called "OneLifeStack", then "My Digital Well Being" (0.3.0), and is now "My Digital Wellbeing"
; (owner, 19 Dec 2026). The part right below is for the OneLifeStack copy; the one called OLS_PREVIOUS_NAME has its own
; macros further down. The install folder, the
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

; the app's name up to 0.3.0. Never ${PRODUCTNAME}: these are the names that copy registered itself under
!define OLS_PREVIOUS_NAME "My Digital Well Being"
!define OLS_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define OLS_RUN "Software\Microsoft\Windows\CurrentVersion\Run"
!define OLS_RUN_APPROVED "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"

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
  SetShellVarContext current
  StrCpy $R2 "0"
  IfFileExists "$DESKTOP\OneLifeStack.lnk" 0 +2
    StrCpy $R2 "1"
  SetShellVarContext all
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
  SetShellVarContext current
  Delete "$SMPROGRAMS\OneLifeStack.lnk"
  Delete "$DESKTOP\OneLifeStack.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OneLifeStack"
  DeleteRegKey HKCU "Software\OneLifeStack\OneLifeStack"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OneLifeStack"
  Goto ols_old_copy_done

  ols_old_give_up:
  SetShellVarContext current
  Delete "$SMPROGRAMS\OneLifeStack.lnk"
  Delete "$DESKTOP\OneLifeStack.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OneLifeStack"
  ols_old_copy_done:
  SetShellVarContext all

  ; 0.3.0 for all users, then an older one installed for this user only
  !insertmacro OLS_REMOVE_PREVIOUS_COPY HKLM all
  !insertmacro OLS_REMOVE_PREVIOUS_COPY HKCU current
  !insertmacro OLS_KEEP_START_AT_LOGIN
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
  StrCmp $OneClick 1 +2 0 ; a one-click install (installer.nsi) is a setup run by hand: ask
  StrCmp $PassiveMode 1 ols_pre_shut 0
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "OneLifeStack is still running. Choose OK to close it, so My Digital Wellbeing can take its place." IDOK ols_pre_shut
    Abort "OneLifeStack is still running. Quit it from the tray, then run this setup again."
  ols_pre_shut:
  !insertmacro RestartManager_ShutdownFile "$R0\onelifestack-desktop.exe" $R2
  ols_pre_done:

  ; a silent setup showed no folder page: Tauri's default becomes ours here (the folder Tauri just made is empty)
  !insertmacro OLS_DEFAULT_DIR
  StrCmp $R4 "1" 0 +3
    RMDir "$PROGRAMFILES64\${PRODUCTNAME}"
    SetOutPath $INSTDIR

  !insertmacro OLS_CLOSE_PREVIOUS_COPY HKLM
  !insertmacro OLS_CLOSE_PREVIOUS_COPY HKCU
!macroend

; ---- the default folder: C:\Program Files\OneLifeStack\MyDigitalWellbeing (owner, 14 Dec 2026) ----
; where the previous copy for HIVE (HKLM: all users, HKCU: this user) lives, quotes and a trailing backslash trimmed:
; $R0, "" when there is none. $R3 is the new copy's folder the same way.
!macro OLS_PREVIOUS_DIR HIVE
  ReadRegStr $R0 ${HIVE} "${OLS_UNINSTALL}\${OLS_PREVIOUS_NAME}" "InstallLocation"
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
!macroend

; Tauri's default becomes ours, or the folder 0.3.0 was installed in: Tauri remembers that one by the product's name, so
; after the rename it doesn't find it. $R4 is "1" when Tauri's default was swapped
!macro OLS_DEFAULT_DIR
  StrCpy $R4 "0"
  StrCmp $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}" 0 ols_dir_done
    StrCpy $R4 "1"
    StrCpy $INSTDIR "$PROGRAMFILES64\OneLifeStack\MyDigitalWellbeing"
    !insertmacro OLS_PREVIOUS_DIR HKLM
    StrCmp $R0 "" +2
      StrCpy $INSTDIR $R0
  ols_dir_done:
!macroend

; MUI2 calls this before the first page, after .onInit has set Tauri's default or the remembered folder
!define MUI_CUSTOMFUNCTION_GUIINIT OlsGuiInit
Function OlsGuiInit
  !insertmacro OLS_DEFAULT_DIR
FunctionEnd

; ---- the copy called "My Digital Well Being" ----
; 0.3.0 installed for all users, usually in the very folder this one goes in (HIVE HKLM, CTX all); older builds for one
; user, in the user's local programs folder (HKCU, current). Without this an update would leave it beside the new one.
; Same rules as the OneLifeStack copy above: its program and uninstaller FILES by exact name (never run, never a whole
; tree, never the app's data, which both copies share: same identifier), then its shortcuts and registration.

; before install: wait for it to quit (the in-app update), then close it (asked first in a setup run by hand). In the
; same folder Tauri's own running-app check does that.
!macro OLS_CLOSE_PREVIOUS_COPY HIVE
  !insertmacro OLS_PREVIOUS_DIR ${HIVE}
  StrCmp $R0 "" ols_prev_pre_done_${HIVE}
  StrCmp $R0 $R3 ols_prev_pre_done_${HIVE}
  IfFileExists "$R0\onelifestack-desktop.exe" 0 ols_prev_pre_done_${HIVE}
  StrCpy $R1 0
  ols_prev_pre_wait_${HIVE}:
  ClearErrors
  FileOpen $R2 "$R0\onelifestack-desktop.exe" a
  IfErrors ols_prev_pre_running_${HIVE}
    FileClose $R2
    Goto ols_prev_pre_done_${HIVE}
  ols_prev_pre_running_${HIVE}:
  IntOp $R1 $R1 + 1
  IntCmp $R1 20 ols_prev_pre_close_${HIVE} 0 ols_prev_pre_close_${HIVE}
  Sleep 500
  Goto ols_prev_pre_wait_${HIVE}
  ols_prev_pre_close_${HIVE}:
  IfSilent ols_prev_pre_shut_${HIVE} 0
  StrCmp $OneClick 1 +2 0 ; a one-click install (installer.nsi) is a setup run by hand: ask
  StrCmp $PassiveMode 1 ols_prev_pre_shut_${HIVE} 0
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "${OLS_PREVIOUS_NAME} is still running. Choose OK to close it, so the new version can take its place." IDOK ols_prev_pre_shut_${HIVE}
    Abort "${OLS_PREVIOUS_NAME} is still running. Quit it from the tray, then run this setup again."
  ols_prev_pre_shut_${HIVE}:
  !insertmacro RestartManager_ShutdownFile "$R0\onelifestack-desktop.exe" $R2
  ols_prev_pre_done_${HIVE}:
!macroend

; after install: its files, then its shortcuts and registration (the new copy's are all-users ones, under the new name)
!macro OLS_REMOVE_PREVIOUS_COPY HIVE CTX
  !insertmacro OLS_PREVIOUS_DIR ${HIVE}
  StrCmp $R0 "" ols_prev_done_${HIVE}

  ; the new copy gets a Start menu shortcut (an update makes none under a new name), and a desktop one if the old had one
  SetShellVarContext ${CTX}
  StrCpy $R2 "0"
  IfFileExists "$DESKTOP\${OLS_PREVIOUS_NAME}.lnk" 0 +2
    StrCpy $R2 "1"
  SetShellVarContext all
  IfFileExists "$SMPROGRAMS\${PRODUCTNAME}.lnk" ols_prev_have_start_${HIVE} 0
    CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  ols_prev_have_start_${HIVE}:
  StrCmp $R2 "1" 0 ols_prev_no_desktop_${HIVE}
  IfFileExists "$DESKTOP\${PRODUCTNAME}.lnk" ols_prev_no_desktop_${HIVE} 0
    CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
  ols_prev_no_desktop_${HIVE}:

  ; the same folder: its files are this copy's now. Only the old shortcuts and registration go
  StrCmp $R0 $R3 ols_prev_registration_${HIVE}

  StrCpy $R1 0
  ols_prev_exe_retry_${HIVE}:
  ClearErrors
  IfFileExists "$R0\onelifestack-desktop.exe" 0 ols_prev_no_exe_${HIVE}
    Delete "$R0\onelifestack-desktop.exe"
  ols_prev_no_exe_${HIVE}:
  IfErrors 0 ols_prev_exe_gone_${HIVE}
    IntOp $R1 $R1 + 1
    IntCmp $R1 30 ols_prev_give_up_${HIVE} 0 ols_prev_give_up_${HIVE}
    Sleep 500
    Goto ols_prev_exe_retry_${HIVE}
  ols_prev_exe_gone_${HIVE}:
  Delete "$R0\uninstall.exe"
  RMDir "$R0"

  ols_prev_registration_${HIVE}:
  SetShellVarContext ${CTX}
  Delete "$SMPROGRAMS\${OLS_PREVIOUS_NAME}.lnk"
  Delete "$DESKTOP\${OLS_PREVIOUS_NAME}.lnk"
  DeleteRegKey ${HIVE} "${OLS_UNINSTALL}\${OLS_PREVIOUS_NAME}"
  DeleteRegKey ${HIVE} "Software\OneLifeStack\${OLS_PREVIOUS_NAME}"
  SetShellVarContext all
  Goto ols_prev_done_${HIVE}

  ; still running after 15 s: its files and uninstall entry stay, its shortcuts go
  ols_prev_give_up_${HIVE}:
  SetShellVarContext ${CTX}
  Delete "$SMPROGRAMS\${OLS_PREVIOUS_NAME}.lnk"
  Delete "$DESKTOP\${OLS_PREVIOUS_NAME}.lnk"
  SetShellVarContext all
  ols_prev_done_${HIVE}:
!macroend

; "Start at sign-in" is kept under the product's name too (tauri-plugin-autostart: the program, then --minimized). A
; person who turned it on keeps it, and one who switched it off in Task Manager keeps that: Windows' own note about it
; (12 bytes) is copied as it is.
!macro OLS_KEEP_START_AT_LOGIN
  ReadRegStr $R0 HKCU "${OLS_RUN}" "${OLS_PREVIOUS_NAME}"
  StrCmp $R0 "" ols_login_done
  ReadRegStr $R1 HKCU "${OLS_RUN}" "${PRODUCTNAME}"
  StrCmp $R1 "" 0 ols_login_moved
    WriteRegStr HKCU "${OLS_RUN}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --minimized'
    System::Alloc 64
    Pop $R1
    System::Call 'advapi32::RegGetValueW(p 0x80000001, w "${OLS_RUN_APPROVED}", w "${OLS_PREVIOUS_NAME}", i 0x8, p 0, p R1, *i 64 R2) i.R3'
    StrCmp $R3 "0" 0 +2
      System::Call 'advapi32::RegSetKeyValueW(p 0x80000001, w "${OLS_RUN_APPROVED}", w "${PRODUCTNAME}", i 3, p R1, i R2) i.R3'
    System::Free $R1
  ols_login_moved:
  DeleteRegValue HKCU "${OLS_RUN}" "${OLS_PREVIOUS_NAME}"
  DeleteRegValue HKCU "${OLS_RUN_APPROVED}" "${OLS_PREVIOUS_NAME}"
  ols_login_done:
!macroend

; after uninstall: the OneLifeStack folder under Program Files goes too, only if nothing else is in it
!macro NSIS_HOOK_POSTUNINSTALL
  RMDir "$PROGRAMFILES64\OneLifeStack"
!macroend
