; TaroMesh Windows 安装程序（NSIS）
;
; 由 scripts/package-windows-installer.ps1 调用，也可手工：
;   makensis /DVERSION=0.1.2 /DVERSION4=0.1.2.0 /DSTAGE=<stage> /DOUTFILE=<out.exe> taromesh.nsi
;
; 设计要点：
;   * 程序文件安装到 Program Files（只读），配置/数据放 ProgramData\TaroMesh；
;   * 检测到旧版本（注册表 Uninstall\TaroMesh）先静默卸载旧程序，配置不删；
;   * 安装时自动注册系统服务（安装器整体以管理员权限运行，即 UAC 授权）；
;   * 卸载先停服务再删程序文件，配置/数据默认保留（/PURGE 可一并删除）；
;   * 绿色免安装目录没有注册表项，不会被当成“已安装”。

Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2

!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include x64.nsh

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef VERSION4
  !define VERSION4 "0.0.0.0"
!endif
; x64 / arm64：仅在编译期决定拒绝错误系统架构。
!ifndef ARCH
  !define ARCH "x64"
!endif
!ifndef STAGE
  !error "必须通过 /DSTAGE=<安装暂存目录> 指定文件来源"
!endif
!ifndef OUTFILE
  !define OUTFILE "TaroMesh-Setup.exe"
!endif
!ifndef ICONFILE
  !define ICONFILE ""
!endif

!define PRODUCT_NAME "TaroMesh"
!define PRODUCT_PUBLISHER "TaroMesh"
!define APP_KEY "Software\TaroMesh"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaroMesh"
; $APPDATA 在 SetShellVarContext all 下就是 C:\ProgramData（NSIS 没有
; $COMMONAPPDATA 这个内置变量）。
!define DATA_DIR "$APPDATA\TaroMesh"
!define CONFIG_FILE "$APPDATA\TaroMesh\config.ini"

Name "${PRODUCT_NAME}"
OutFile "${OUTFILE}"
BrandingText "${PRODUCT_NAME} ${VERSION}"
InstallDir "$PROGRAMFILES64\TaroMesh"
InstallDirRegKey HKLM "${APP_KEY}" "InstallDir"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
SetCompressorDictSize 32

VIProductVersion "${VERSION4}"
VIAddVersionKey "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey "FileDescription" "${PRODUCT_NAME} 安装程序"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" ""

!define MUI_ABORTWARNING
!if "${ICONFILE}" != ""
  !define MUI_ICON "${ICONFILE}"
  !define MUI_UNICON "${ICONFILE}"
!endif
!define MUI_FINISHPAGE_NOAUTOCLOSE
!define MUI_FINISHPAGE_TEXT "$(TAROMESH_FINISH_TEXT)"
!define MUI_UNCONFIRMPAGE_TEXT_TOP "$(TAROMESH_UNINSTALL_CONFIRM)"
; 完成页“运行 TaroMesh”复选框：默认勾选，交给用户决定是否打开界面。
; MUI2 用 MUI_FINISHPAGE_RUN 的存在与否决定是否画复选框，
; 真正的启动动作由 MUI_FINISHPAGE_RUN_FUNCTION 覆盖（以登录用户启动）。
!define MUI_FINISHPAGE_RUN "$INSTDIR\client-gui.exe"
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchTaroMesh
!define MUI_FINISHPAGE_RUN_TEXT "$(TAROMESH_RUN_APP)"
!define MUI_FINISHPAGE_RUN_CHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; ---------------------------------------------------------------- 中英文案
LangString TAROMESH_FINISH_TEXT ${LANG_SIMPCHINESE} "TaroMesh 已安装，后台服务已注册为开机自启。$\r$\n$\r$\n配置文件位于 ProgramData\TaroMesh\config.ini（升级/默认卸载不会覆盖或删除）。"
LangString TAROMESH_FINISH_TEXT ${LANG_ENGLISH} "TaroMesh has been installed and the background service is registered to start at boot.$\r$\n$\r$\nThe configuration file is ProgramData\TaroMesh\config.ini (never overwritten or removed by upgrades/default uninstall)."
LangString TAROMESH_UNINSTALL_CONFIRM ${LANG_SIMPCHINESE} "卸载将停止并删除 TaroMesh 服务与程序文件。配置与数据默认保留；如需一并删除，请运行 uninstall.exe /PURGE。"
LangString TAROMESH_UNINSTALL_CONFIRM ${LANG_ENGLISH} "This will stop and remove the TaroMesh service and program files. Config and data are kept by default; run uninstall.exe /PURGE to remove them too."
LangString TAROMESH_RUN_APP ${LANG_SIMPCHINESE} "运行 TaroMesh 界面"
LangString TAROMESH_RUN_APP ${LANG_ENGLISH} "Run TaroMesh"
LangString TAROMESH_X64_REQUIRED ${LANG_SIMPCHINESE} "TaroMesh 仅支持 64 位 Windows。"
LangString TAROMESH_X64_REQUIRED ${LANG_ENGLISH} "TaroMesh requires 64-bit Windows."
LangString TAROMESH_ARM64_REQUIRED ${LANG_SIMPCHINESE} "此安装包适用于 Windows ARM64。"
LangString TAROMESH_ARM64_REQUIRED ${LANG_ENGLISH} "This package is for Windows on ARM64."
LangString TAROMESH_DETECT_OLD ${LANG_SIMPCHINESE} "检测到已安装的 TaroMesh，先卸载旧程序（保留配置与数据）："
LangString TAROMESH_DETECT_OLD ${LANG_ENGLISH} "Existing TaroMesh installation found; uninstalling the old program first (config and data are preserved):"
LangString TAROMESH_CONFIG_CREATED ${LANG_SIMPCHINESE} "已创建配置文件："
LangString TAROMESH_CONFIG_CREATED ${LANG_ENGLISH} "Created configuration file:"
LangString TAROMESH_CONFIG_MIGRATED ${LANG_SIMPCHINESE} "已迁移旧配置到："
LangString TAROMESH_CONFIG_MIGRATED ${LANG_ENGLISH} "Migrated old config to:"
LangString TAROMESH_DATA_MIGRATED ${LANG_SIMPCHINESE} "已迁移旧数据库到："
LangString TAROMESH_DATA_MIGRATED ${LANG_ENGLISH} "Migrated old database to:"
LangString TAROMESH_CONFIG_KEPT ${LANG_SIMPCHINESE} "保留已有配置："
LangString TAROMESH_CONFIG_KEPT ${LANG_ENGLISH} "Keeping existing configuration:"
LangString TAROMESH_REGISTER_SERVICE ${LANG_SIMPCHINESE} "注册后台服务..."
LangString TAROMESH_REGISTER_SERVICE ${LANG_ENGLISH} "Registering background service..."
LangString TAROMESH_SERVICE_OK ${LANG_SIMPCHINESE} "后台服务已注册并启动。"
LangString TAROMESH_SERVICE_OK ${LANG_ENGLISH} "Background service registered and started."
LangString TAROMESH_SERVICE_FAILED ${LANG_SIMPCHINESE} "服务注册失败（退出码）："
LangString TAROMESH_SERVICE_FAILED ${LANG_ENGLISH} "Service registration failed (exit code):"
LangString TAROMESH_SERVICE_MISSING ${LANG_SIMPCHINESE} "缺少 service-installer.exe，无法注册服务。"
LangString TAROMESH_SERVICE_MISSING ${LANG_ENGLISH} "service-installer.exe is missing; the service could not be registered."
LangString TAROMESH_SERVICE_FAILED_BOX ${LANG_SIMPCHINESE} "程序文件已安装，但后台服务注册失败。$\r$\n$\r$\n请打开 TaroMesh，在设置页重新安装服务；或查看 ProgramData\TaroMesh\service-install.log"
LangString TAROMESH_SERVICE_FAILED_BOX ${LANG_ENGLISH} "Program files were installed, but the background service could not be registered.$\r$\n$\r$\nOpen TaroMesh and retry from Settings, or check ProgramData\TaroMesh\service-install.log"
LangString TAROMESH_UNINSTALL_SHORTCUT ${LANG_SIMPCHINESE} "卸载 TaroMesh"
LangString TAROMESH_UNINSTALL_SHORTCUT ${LANG_ENGLISH} "Uninstall TaroMesh"
LangString TAROMESH_WEBVIEW2_MISSING ${LANG_SIMPCHINESE} "未检测到 WebView2 Runtime，桌面界面可能无法启动。$\r$\n$\r$\nWindows 11 通常已内置；Windows 10 请安装：$\r$\nhttps://developer.microsoft.com/microsoft-edge/webview2/"
LangString TAROMESH_WEBVIEW2_MISSING ${LANG_ENGLISH} "WebView2 Runtime was not detected; the desktop UI may fail to start.$\r$\n$\r$\nWindows 11 usually includes it. On Windows 10 install it from:$\r$\nhttps://developer.microsoft.com/microsoft-edge/webview2/"
LangString TAROMESH_PURGE_DELETE ${LANG_SIMPCHINESE} "按 /PURGE 删除配置与数据："
LangString TAROMESH_PURGE_DELETE ${LANG_ENGLISH} "Removing config and data (/PURGE):"
LangString TAROMESH_KEEP_DATA ${LANG_SIMPCHINESE} "已保留配置与数据："
LangString TAROMESH_KEEP_DATA ${LANG_ENGLISH} "Config and data preserved:"

Var ServiceFailed
Var KeepData
Var OldInstallDir
Var ReuseOldDir


; ---------------------------------------------------------------- 安装初始化
Function .onInit
  ; 不弹启动语言框：部分系统上 MUI_LANGDLL_DISPLAY 会卡在不可见对话框，
  ; 表现为“双击安装器没反应”。默认按系统语言选择中文/英文，命令行可用
  ; /LANG=2052（简体中文）或 /LANG=1033（英文）覆盖。
  ${GetParameters} $R0
  ${GetOptions} $R0 "/LANG=" $R1
  ${IfNot} ${Errors}
    ${If} $R1 != ""
      StrCpy $LANGUAGE $R1
    ${EndIf}
  ${EndIf}
  ; $APPDATA 在 all 上下文下解析为 C:\ProgramData。
  SetShellVarContext all

!if "${ARCH}" == "arm64"
  ; x86 NSIS 壳在 ARM64 上以仿真运行，PROCESSOR_ARCHITEW6432 才是原生架构。
  ReadEnvStr $0 "PROCESSOR_ARCHITEW6432"
  ${If} $0 != "ARM64"
    MessageBox MB_ICONSTOP "$(TAROMESH_ARM64_REQUIRED)"
    Abort
  ${EndIf}
!else
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "$(TAROMESH_X64_REQUIRED)"
    Abort
  ${EndIf}
!endif

  ; WebView2 Runtime：Tauri 桌面端依赖。Windows 11 默认内置，旧 Win10
  ; 可能没有；这里只提示，不阻断安装（服务端组件不依赖它）。
  ReadRegStr $0 HKLM "Software\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${If} $0 == ""
    ReadRegStr $0 HKLM "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${EndIf}
  ${If} $0 == ""
    ReadRegStr $0 HKCU "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${EndIf}
  ${If} $0 == ""
    ${If} ${Silent}
      DetailPrint "$(TAROMESH_WEBVIEW2_MISSING)"
    ${Else}
      MessageBox MB_ICONEXCLAMATION|MB_OK "$(TAROMESH_WEBVIEW2_MISSING)"
    ${EndIf}
  ${EndIf}

  ; 安装过（注册表有记录）才卸载；绿色目录没有注册项，不会被误判。
  ; 先查机器级安装（本安装器），再查每用户安装（旧 Tauri NSIS 默认）。
  StrCpy $ReuseOldDir "0"
  ReadRegStr $0 HKLM "${UNINST_KEY}" "InstallLocation"
  ${If} $0 != ""
    StrCpy $ReuseOldDir "1"
  ${Else}
    ReadRegStr $0 HKCU "${UNINST_KEY}" "InstallLocation"
    ${If} $0 == ""
      ReadRegStr $0 HKLM "${APP_KEY}" "InstallDir"
      ${If} $0 != ""
        StrCpy $ReuseOldDir "1"
      ${EndIf}
    ${EndIf}
  ${EndIf}

  ; Tauri/NSIS 可能把路径写成带引号的形式。先确认首尾都是引号再一起去掉。
  StrCpy $1 $0 1
  ${If} $1 == "$\""
    StrCpy $2 $0 1 -1
    ${If} $2 == "$\""
      StrCpy $0 $0 -1 1
    ${EndIf}
  ${EndIf}

  ${If} $0 != ""
    StrCpy $OldInstallDir $0
    ; 只复用机器级旧安装位置；旧的每用户安装（AppData）不沿用，
    ; 避免把系统服务装进某个用户目录。
    ${If} $ReuseOldDir == "1"
      StrCpy $INSTDIR $0
    ${EndIf}
  ${EndIf}
FunctionEnd

; 完成页勾选“运行 TaroMesh”时调用。安装器是提权进程，直接 Exec 会让 GUI
; 也以管理员身份运行；经 explorer.exe 交给当前登录用户的 shell 启动。
Function LaunchTaroMesh
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\client-gui.exe"'
FunctionEnd

; ---------------------------------------------------------------- 安装
Section "TaroMesh" SecMain
  SetShellVarContext all

  ; 用户点了「安装」之后才真正卸载旧版本：只打开安装器再取消，不能删任何
  ; 东西。旧安装的配置/数据库先迁移到 ProgramData（目标存在则不覆盖）。
  ${If} $OldInstallDir != ""
    ${If} ${FileExists} "$OldInstallDir\config.ini"
      ${IfNot} ${FileExists} "${CONFIG_FILE}"
        CreateDirectory "${DATA_DIR}"
        CopyFiles /SILENT "$OldInstallDir\config.ini" "${CONFIG_FILE}"
        DetailPrint "$(TAROMESH_CONFIG_MIGRATED) ${CONFIG_FILE}"
      ${EndIf}
    ${EndIf}
    ${If} ${FileExists} "$OldInstallDir\service\taromesh.db"
      ${IfNot} ${FileExists} "${DATA_DIR}\taromesh.db"
        CreateDirectory "${DATA_DIR}"
        CopyFiles /SILENT "$OldInstallDir\service\*.db" "${DATA_DIR}"
        CopyFiles /SILENT "$OldInstallDir\service\*.db-wal" "${DATA_DIR}"
        CopyFiles /SILENT "$OldInstallDir\service\*.db-shm" "${DATA_DIR}"
        DetailPrint "$(TAROMESH_DATA_MIGRATED) ${DATA_DIR}"
      ${EndIf}
    ${EndIf}
    ${If} ${FileExists} "$OldInstallDir\service\certs\dev-ca.crt"
      ${IfNot} ${FileExists} "${DATA_DIR}\certs\dev-ca.crt"
        CreateDirectory "${DATA_DIR}\certs"
        CopyFiles /SILENT "$OldInstallDir\service\certs\dev-ca.crt" "${DATA_DIR}\certs"
      ${EndIf}
    ${EndIf}

    ${If} ${FileExists} "$OldInstallDir\uninstall.exe"
      DetailPrint "$(TAROMESH_DETECT_OLD) $OldInstallDir"
      ExecWait '"$OldInstallDir\uninstall.exe" /S'
      ; 等旧卸载器释放文件（最多约 20 秒）。
      StrCpy $2 0
      ${Do}
        ${IfNot} ${FileExists} "$OldInstallDir\uninstall.exe"
          ${ExitDo}
        ${EndIf}
        Sleep 500
        IntOp $2 $2 + 1
        ${If} $2 >= 40
          ${ExitDo}
        ${EndIf}
      ${Loop}
    ${EndIf}
  ${EndIf}

  SetOutPath "$INSTDIR"
  File "${STAGE}\client-gui.exe"
  File "${STAGE}\taromesh-updater.exe"
  ; 配置模板/CA 先落地到程序目录，再按“不存在才复制”写进 ProgramData。
  File /oname=config.ini.template "${STAGE}\config.ini"
  File /oname=dev-ca.crt "${STAGE}\certs\dev-ca.crt"

  SetOutPath "$INSTDIR\service"
  File "${STAGE}\service\client.exe"
  File "${STAGE}\service\service-installer.exe"
  File "${STAGE}\service\taromesh-tray.exe"
  File "${STAGE}\service\wintun.dll"
  SetOutPath "$INSTDIR"

  ; ---- 配置/数据：存在就绝不覆盖 ----
  CreateDirectory "${DATA_DIR}"
  CreateDirectory "${DATA_DIR}\certs"

  ; 安装目录里如果带着旧绿色包的 config.ini（用户手工放到 Program Files），
  ; 先迁到 ProgramData，再改名，避免 GUI 读程序目录、服务读 ProgramData
  ; 造成“同一实例两套配置”。
  ${If} ${FileExists} "$INSTDIR\config.ini"
    ${IfNot} ${FileExists} "${CONFIG_FILE}"
      CopyFiles /SILENT "$INSTDIR\config.ini" "${CONFIG_FILE}"
      DetailPrint "$(TAROMESH_CONFIG_MIGRATED) ${CONFIG_FILE}"
    ${EndIf}
    Rename "$INSTDIR\config.ini" "$INSTDIR\config.ini.green-backup"
  ${EndIf}
  ; 旧绿色包的数据库/身份同样迁移（ProgramData 已有库时不动）。
  ${If} ${FileExists} "$INSTDIR\service\taromesh.db"
    ${IfNot} ${FileExists} "${DATA_DIR}\taromesh.db"
      CopyFiles /SILENT "$INSTDIR\service\*.db" "${DATA_DIR}"
      CopyFiles /SILENT "$INSTDIR\service\*.db-wal" "${DATA_DIR}"
      CopyFiles /SILENT "$INSTDIR\service\*.db-shm" "${DATA_DIR}"
      DetailPrint "$(TAROMESH_DATA_MIGRATED) ${DATA_DIR}"
    ${EndIf}
  ${EndIf}

  ${IfNot} ${FileExists} "${CONFIG_FILE}"
    CopyFiles /SILENT "$INSTDIR\config.ini.template" "${CONFIG_FILE}"
    DetailPrint "$(TAROMESH_CONFIG_CREATED) ${CONFIG_FILE}"
  ${Else}
    DetailPrint "$(TAROMESH_CONFIG_KEPT) ${CONFIG_FILE}"
  ${EndIf}
  ${IfNot} ${FileExists} "${DATA_DIR}\certs\dev-ca.crt"
    CopyFiles /SILENT "$INSTDIR\dev-ca.crt" "${DATA_DIR}\certs\dev-ca.crt"
  ${EndIf}
  Delete "$INSTDIR\config.ini.template"
  Delete "$INSTDIR\dev-ca.crt"

  ; 服务以 LocalSystem 运行，数据目录必须让普通用户可写（GUI 要改配置、
  ; 写 RDP 共享文件）。SID 形式避免中英文系统 Users 组名不同。
  nsExec::ExecToLog 'icacls "${DATA_DIR}" /grant *S-1-5-32-545:(OI)(CI)M /T /C /Q'

  ; ---- 注册系统服务（管理员权限已由 RequestExecutionLevel 取得）----
  StrCpy $ServiceFailed "0"
  ${If} ${FileExists} "$INSTDIR\service\service-installer.exe"
    ; 先删掉可能残留的同路径服务（旧卸载器失败/注册表被手工清掉），
    ; 保证新服务的可执行路径与 --data-dir 参数一定生效。
    nsExec::ExecToLog '"$INSTDIR\service\service-installer.exe" uninstall "$INSTDIR\service" --config "${CONFIG_FILE}"'
    DetailPrint "$(TAROMESH_REGISTER_SERVICE)"
    nsExec::ExecToStack '"$INSTDIR\service\service-installer.exe" install "$INSTDIR\service" --config "${CONFIG_FILE}" --data-dir "${DATA_DIR}"'
    Pop $0
    Pop $1
    ${If} $0 != "0"
      StrCpy $ServiceFailed "1"
      DetailPrint "$(TAROMESH_SERVICE_FAILED) $0 $1"
    ${Else}
      DetailPrint "$(TAROMESH_SERVICE_OK)"
    ${EndIf}
  ${Else}
    StrCpy $ServiceFailed "1"
    DetailPrint "$(TAROMESH_SERVICE_MISSING)"
  ${EndIf}

  ; ---- 卸载器与快捷方式 ----
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; 留一份安装期生成的卸载器原件：更新器替换程序目录后可据此恢复，
  ; 且它带的是本次实际 $INSTDIR（不是编译默认值）。
  CopyFiles /SILENT "$INSTDIR\uninstall.exe" "$INSTDIR\service"
  Rename "$INSTDIR\service\uninstall.exe" "$INSTDIR\service\TaroMeshUninstall.exe.template"
  CreateDirectory "$SMPROGRAMS\TaroMesh"
  CreateShortcut "$SMPROGRAMS\TaroMesh\TaroMesh.lnk" "$INSTDIR\client-gui.exe" "" "$INSTDIR\client-gui.exe" 0
  CreateShortcut "$SMPROGRAMS\TaroMesh\$(TAROMESH_UNINSTALL_SHORTCUT).lnk" "$INSTDIR\uninstall.exe"
  CreateShortcut "$DESKTOP\TaroMesh.lnk" "$INSTDIR\client-gui.exe" "" "$INSTDIR\client-gui.exe" 0

  ; ---- 注册表（升级检测 + 控制面板卸载项）----
  WriteRegStr HKLM "${APP_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKLM "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$\"$INSTDIR\client-gui.exe$\""
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" "$\"$INSTDIR\uninstall.exe$\" /S"
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKLM "${UNINST_KEY}" "EstimatedSize" "$0"

  ; 给运维/诊断留一份安装清单（升级时覆盖，配置本身不动）。
  WriteINIStr "${DATA_DIR}\install.ini" "Install" "version" "${VERSION}"
  WriteINIStr "${DATA_DIR}\install.ini" "Install" "install_dir" "$INSTDIR"
  WriteINIStr "${DATA_DIR}\install.ini" "Install" "config" "${CONFIG_FILE}"
  WriteINIStr "${DATA_DIR}\install.ini" "Install" "data_dir" "${DATA_DIR}"
  WriteINIStr "${DATA_DIR}\install.ini" "Install" "platform" "windows"

  ${If} $ServiceFailed == "1"
    ${If} ${Silent}
      DetailPrint "$(TAROMESH_SERVICE_FAILED_BOX)"
    ${Else}
      MessageBox MB_ICONEXCLAMATION|MB_OK "$(TAROMESH_SERVICE_FAILED_BOX)"
    ${EndIf}
  ${EndIf}
  ; 某些 MUI/NSIS 组合下完成页仍会按 SetAutoClose 自动关闭；这里显式
  ; 关掉，确保用户能看到“运行 TaroMesh”复选框。
  SetAutoClose false
SectionEnd

; ---------------------------------------------------------------- 卸载

Function un.onInit
  ; 卸载器模板以安装器默认目录编译；安装到自定义目录时由安装器在运行期
  ; 写入实际 $INSTDIR。更新后从 service 模板补回的卸载器也靠这里读取真实
  ; 安装目录，避免把 Program Files 默认值当成用户选择的路径。
  ReadRegStr $0 HKLM "${APP_KEY}" "InstallDir"
  ${If} $0 != ""
    StrCpy $INSTDIR $0
  ${EndIf}
  ${GetParameters} $R0
  ${GetOptions} $R0 "/LANG=" $R1
  ${IfNot} ${Errors}
    ${If} $R1 != ""
      StrCpy $LANGUAGE $R1
    ${EndIf}
  ${EndIf}
  ${GetOptions} $R0 "/PURGE" $R1
  ${If} ${Errors}
    StrCpy $KeepData "1"
  ${Else}
    StrCpy $KeepData "0"
  ${EndIf}
FunctionEnd

Section "Uninstall"
  SetShellVarContext all

  ; 先停服务、删服务注册与防火墙规则；配置路径必须和安装时一致（服务名
  ; 由配置路径派生）。service-installer 不在时仍继续删程序文件。
  ${If} ${FileExists} "$INSTDIR\service\service-installer.exe"
    ; 更新器或系统繁忙时卸载可能瞬时失败：重试几次，别继续删程序目录
    ; 留下一个没人能再用卸载器清掉的服务注册。
    StrCpy $3 0
    ${Do}
      nsExec::ExecToStack '"$INSTDIR\service\service-installer.exe" uninstall "$INSTDIR\service" --config "${CONFIG_FILE}"'
      Pop $0
      Pop $1
      ${If} $0 == "0"
        ${ExitDo}
      ${EndIf}
      Sleep 1000
      IntOp $3 $3 + 1
      ${If} $3 >= 3
        ${ExitDo}
      ${EndIf}
    ${Loop}
    ${If} $0 != "0"
      DetailPrint "卸载后台服务失败（退出码 $0）：$1"
    ${EndIf}
  ${EndIf}

  ; client.exe 名称太通用，不能按映像名全局结束（可能误杀别的软件）；
  ; 守护进程由 service-installer uninstall 停止。
  nsExec::ExecToLog 'taskkill /F /IM taromesh-tray.exe'
  nsExec::ExecToLog 'taskkill /F /IM client-gui.exe'

  Delete "$SMPROGRAMS\TaroMesh\TaroMesh.lnk"
  Delete "$SMPROGRAMS\TaroMesh\$(TAROMESH_UNINSTALL_SHORTCUT).lnk"
  RMDir "$SMPROGRAMS\TaroMesh"
  Delete "$DESKTOP\TaroMesh.lnk"

  ; 只对确属本程序的目录做递归删除（防止用户把安装目录改成盘符根）。
  ${If} ${FileExists} "$INSTDIR\client-gui.exe"
    RMDir /r "$INSTDIR"
  ${ElseIf} ${FileExists} "$INSTDIR\service\service-installer.exe"
    RMDir /r "$INSTDIR"
  ${Else}
    Delete "$INSTDIR\client-gui.exe"
    Delete "$INSTDIR\taromesh-updater.exe"
    Delete "$INSTDIR\uninstall.exe"
    Delete "$INSTDIR\service\client.exe"
    Delete "$INSTDIR\service\service-installer.exe"
    Delete "$INSTDIR\service\taromesh-tray.exe"
    Delete "$INSTDIR\service\wintun.dll"
    RMDir "$INSTDIR\service"
    RMDir "$INSTDIR"
  ${EndIf}

  DeleteRegKey HKLM "${UNINST_KEY}"
  DeleteRegKey HKLM "${APP_KEY}"

  ${If} $KeepData == "0"
    DetailPrint "$(TAROMESH_PURGE_DELETE) ${DATA_DIR}"
    RMDir /r "${DATA_DIR}"
  ${Else}
    ; 配置/数据保留；只删除安装清单，避免下次安装误判为“已安装”。
    Delete "${DATA_DIR}\install.ini"
    DetailPrint "$(TAROMESH_KEEP_DATA) ${DATA_DIR}"
  ${EndIf}
SectionEnd
