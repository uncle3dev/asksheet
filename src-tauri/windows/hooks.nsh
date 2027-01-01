; Gỡ app thì xoá luôn model đã tải, bộ nhớ đệm, lịch sử chat, cài đặt và khoá API.
; Không xoá khi cập nhật (/UPDATE), và khi cài bản mới đè lên: lúc đó trình gỡ cũ chạy ngay trong thư mục cài đặt,
; còn khi người dùng tự gỡ thì Windows chạy nó từ một bản sao trong thư mục tạm.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $EXEDIR != $INSTDIR
    SetShellVarContext current
    RMDir /r "$APPDATA\${BUNDLEID}"
    RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
    ; Cùng tên với VAULT trong provider.rs; 1 = CRED_TYPE_GENERIC.
    System::Call 'advapi32::CredDeleteW(w "AskSheet-API-key", i 1, i 0)'
  ${EndIf}
!macroend
