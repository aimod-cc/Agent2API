; Agent2API 的 NSIS 安装器钩子（由 tauri.conf.json 的
; bundle.windows.nsis.installerHooks 引入）。
;
; ── 这个钩子补的是什么 ──────────────────────────────────────────
; 主程序的产物名从 `workbuddy-proxy-desktop.exe` 改成了 `agent2api.exe`
; （tauri.conf.json 的 mainBinaryName）。模板自带的「应用正在运行」检查只认
; 当前这一个名字（installer.nsi 里的 `CheckIfAppIsRunning "${MAINBINARYNAME}.exe"`），
; 于是「用户手动运行新安装包、旧版本还开着」时模板认不出那个旧进程：
; 安装本身会成功，但紧接着模板删旧主程序的那一步
; （`Delete "$INSTDIR\$OldMainBinaryName"`）会因为文件被占用而静默失败，
; 旧 exe 就留在安装目录里 —— 白占十几 MB 之外，卸载时结尾那句
; `RMDir "$INSTDIR"` 也会因为这个残留文件删不掉整个目录。
;
; 这里在复制文件之前对旧名进程做一次同样的检查，交互与模板逐字一致：
; 静默安装直接结束它，图形安装弹「是否结束该程序」，用户点取消就中止安装。
;
; ── 什么时候可以删掉 ────────────────────────────────────────────
; 这是过渡期补丁，只在「用户机器上还可能装着改名前的版本」时有意义。
; 改名后的版本发出足够久（用户基本都升过一次）之后，磁盘上不会再出现旧名主程序，
; 届时删掉本文件与 tauri.conf.json 里的 installerHooks 即可。
; 若主程序将来再次改名，按同一思路把「上一次的名字」加进来。

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CheckIfAppIsRunning "workbuddy-proxy-desktop.exe" "${PRODUCTNAME}"
!macroend

; ── 清理旧版残留（安装/升级与卸载阶段）────────────────────────
; 桌面端采用 perMachine 安装模式，程序位于受保护的 Program Files：
; 普通权限运行应用时无法删除旧版残留，放到安装/卸载钩子中借助管理员
; 权限一次性清理。
;
; 注意：绝对不能对 $INSTDIR\_up_ 或 $INSTDIR\resources 使用 RMDir /r！
; 当前版本的开源协议（LICENSE / licenses）就打包在 $INSTDIR\_up_\_up_ 下，
; 仅允许精确删除废弃的子目录 _up_\ui 与旧运行环境文件，父目录只在空时移除。
;
; 过渡期结束后（旧版 1.x / 早期 2.x 用户基本完成覆盖升级）可撤掉此段。
!macro CleanupLegacyInstallArtifacts
  ${If} $INSTDIR != ""
    RMDir /r "$INSTDIR\_up_\ui"
    RMDir "$INSTDIR\_up_"
    Delete "$INSTDIR\resources\node.exe"
    Delete "$INSTDIR\resources\server.cjs"
    RMDir "$INSTDIR\resources"
    ClearErrors
  ${EndIf}
!macroend

; ── 清理覆盖安装强杀旧进程留下的运行标记 ──────────────────────
; 直接双击安装包覆盖安装时，NSIS 的 CheckIfAppIsRunning 会强行结束仍在运行的
; 旧进程，导致它来不及删除 desktop-running.json，新版首次启动会误报「上次异常退出」。
; 此处清理当前用户及自定义配置目录的运行标记，并在安装目录写入 .last-install
; 时间戳供异账户 UAC 提权安装场景兜底识别（卸载时一并移除）。
!macro ClearDesktopRunningMarker
  Push $0
  ${If} $PROFILE != ""
    Delete "$PROFILE\.agent2api\desktop-running.json"
  ${EndIf}
  ReadEnvStr $0 "AGENT2API_PROXY_HOME"
  ${If} $0 != ""
    Delete "$0\desktop-running.json"
  ${EndIf}
  ${If} $INSTDIR != ""
    ClearErrors
    FileOpen $0 "$INSTDIR\.last-install" w
    ${IfNot} ${Errors}
      FileWrite $0 "installed$\r$\n"
      FileClose $0
    ${EndIf}
  ${EndIf}
  Pop $0
  ClearErrors
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro CleanupLegacyInstallArtifacts
  !insertmacro ClearDesktopRunningMarker
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  !insertmacro CleanupLegacyInstallArtifacts
  ${If} $INSTDIR != ""
    Delete "$INSTDIR\.last-install"
    RMDir "$INSTDIR"
    ClearErrors
  ${EndIf}
!macroend
