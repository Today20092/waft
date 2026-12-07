; "Send with Waft" in Explorer's right-click menu, for files and folders.
; Explorer runs `waft.exe "<path>"` once per selected item; the running app
; takes each one (src-tauri/src/external.rs). Windows 11 lists it under
; "Show more options". The MSI writes the same keys: send-with-waft.wxs.
; SHCTX is HKCU for a per-user install and HKLM for a per-machine one.

!macro WAFT_SEND_WITH KIND
  WriteRegStr SHCTX "Software\Classes\${KIND}\shell\Waft" "" "Send with Waft"
  WriteRegStr SHCTX "Software\Classes\${KIND}\shell\Waft" "Icon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
  ; Keeps the entry when more than 15 items are selected.
  WriteRegStr SHCTX "Software\Classes\${KIND}\shell\Waft" "MultiSelectModel" "Player"
  WriteRegStr SHCTX "Software\Classes\${KIND}\shell\Waft\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro WAFT_SEND_WITH "*"
  !insertmacro WAFT_SEND_WITH "Directory"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  DeleteRegKey SHCTX "Software\Classes\*\shell\Waft"
  DeleteRegKey SHCTX "Software\Classes\Directory\shell\Waft"
!macroend
