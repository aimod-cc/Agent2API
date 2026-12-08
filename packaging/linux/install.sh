#!/usr/bin/env bash
# Agent2API 服务端安装脚本（Linux，无界面形态）。
#
#   sudo bash install.sh                   安装 / 重装（默认以当前登录账号运行，不新建系统账号）
#   sudo bash install.sh --user <用户名>   指定某个已存在的登录账号运行或切换（含 root）
#   sudo bash install.sh --upgrade         升级程序与界面（保留数据与配置；旧版隔离安装会自动迁移至当前登录账号）
#   sudo bash install.sh --uninstall       卸载（保留数据目录，除非再加 --purge；绝不删除个人登录账号）
#
# 脚本假定它与 agent2api-server、ui/、agent2api.service、
# agent2api.env.example 在同一个目录里（发行包解包后就是这个布局）。
#
# ── 运行账号与安全边界 ──────────────────────────────────────
#   1. 直接使用你平时登录服务器的已有账号运行（sudo 运行自动取当前登录用户，
#      root 直登则取 root），不再新建无法登录的系统小号。
#   2. 仅放行数据目录（默认 /var/lib/agent2api）与该用户主目录的读写权限，
#      程序目录（/opt/agent2api）、系统目录与其他用户主目录均保持只读保护。
#   3. 开箱支持远程切换客户端账号、配置客户端、安装 MCP/Skill 与直连用量采集；
#      如需完全隔离部署，请使用 Docker 镜像。
#
# ── 旧版升级与自动迁移 ──────────────────────────────────────
#   早期版本以隔离系统账号 agent2api 安装的机器，在运行 install.sh --upgrade
#   或重新运行 install.sh 时会自动无损迁移至当前登录账号，数据、账号与配置全部保留。
#
# ── systemd 一键更新 ────────────────────────────────────────
#   程序目录 /opt/agent2api 始终归 root 所有。独立的按需升级程序通过本机
#   socket 接收请求，只允许替换官网校验通过的新版服务端包，不提供通用提权。

set -euo pipefail

SERVICE_NAME="agent2api"
LEGACY_ISOLATED_USER="agent2api"
LEGACY_ISOLATED_GROUP="agent2api"
INSTALL_DIR="/opt/agent2api"
DEFAULT_DATA_DIR="/var/lib/agent2api"
CONF_DIR="/etc/agent2api"
UNIT_PATH="/etc/systemd/system/${SERVICE_NAME}.service"

MODE="install"
USER_FLAG_SET=0
REQUESTED_USER=""
PURGE=0

while [ $# -gt 0 ]; do
  case "$1" in
    --upgrade)
      if [ "$MODE" = "uninstall" ]; then
        echo "错误: --upgrade 与 --uninstall 不能同时使用" >&2
        exit 1
      fi
      MODE="upgrade"
      ;;
    --uninstall)
      if [ "$MODE" = "upgrade" ]; then
        echo "错误: --uninstall 与 --upgrade 不能同时使用" >&2
        exit 1
      fi
      MODE="uninstall"
      ;;
    --purge)
      PURGE=1
      ;;
    --user)
      USER_FLAG_SET=1
      if [ $# -ge 2 ] && [[ "$2" != -* ]]; then
        REQUESTED_USER="$2"
        shift
      fi
      ;;
    --user=*)
      USER_FLAG_SET=1
      REQUESTED_USER="${1#--user=}"
      if [ -z "$REQUESTED_USER" ]; then
        echo "错误: --user= 后面请提供用户名；若要使用当前登录账号，直接省略 --user 即可" >&2
        exit 1
      fi
      ;;
    -h|--help)
      sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "未知参数: $1（可用：--user <用户名> / --upgrade / --uninstall / --purge）" >&2
      exit 1
      ;;
  esac
  shift
done

if [ "$MODE" = "uninstall" ] && [ "$USER_FLAG_SET" -eq 1 ]; then
  echo "错误: --user 不能与 --uninstall 同时使用" >&2
  exit 1
fi
if [ "$PURGE" -eq 1 ] && [ "$MODE" != "uninstall" ]; then
  echo "错误: --purge 只能配合 --uninstall 使用" >&2
  exit 1
fi

# ── 通用辅助函数 ────────────────────────────────────────────

valid_username() {
  local name="$1"
  [ -n "$name" ] && [ "${#name}" -le 64 ] && [[ "$name" =~ ^[a-zA-Z0-9._-]+$ ]]
}

is_non_login_shell() {
  local shell_name="${1##*/}"
  [ -z "$shell_name" ] || [ "$shell_name" = "nologin" ] || [ "$shell_name" = "false" ]
}

passwd_entry() {
  local user="$1"
  if command -v getent >/dev/null 2>&1; then
    getent passwd "$user" 2>/dev/null | head -n 1 || true
  else
    awk -F: -v target="$user" '$1 == target { print; exit }' /etc/passwd 2>/dev/null || true
  fi
}

is_login_user() {
  local user="$1"
  valid_username "$user" || return 1
  local entry shell home
  entry=$(passwd_entry "$user")
  [ -n "$entry" ] || return 1
  home=$(printf '%s\n' "$entry" | awk -F: '{print $6}')
  shell=$(printf '%s\n' "$entry" | awk -F: '{print $7}')
  if is_non_login_shell "$shell"; then
    return 1
  fi
  [ -n "$home" ] && [[ "$home" == /* ]] && [ "$home" != "/" ] && [ -d "$home" ]
}

resolve_login_user() {
  local user="$1"
  if [ -z "$user" ]; then
    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
      user="$SUDO_USER"
    else
      user="root"
    fi
  fi
  if ! valid_username "$user"; then
    echo "错误: 用户名无效: $user" >&2
    exit 1
  fi
  if [ "$user" = "$LEGACY_ISOLATED_USER" ]; then
    echo "错误: $LEGACY_ISOLATED_USER 是旧版不可登录系统账号，不能作为运行账号；请指定实际登录用户名" >&2
    exit 1
  fi
  if ! TARGET_UID=$(id -u "$user" 2>/dev/null); then
    echo "错误: 系统用户不存在: $user" >&2
    exit 1
  fi
  local entry shell home
  entry=$(passwd_entry "$user")
  if [ -z "$entry" ]; then
    echo "错误: 无法从系统用户表读取账号信息: $user" >&2
    exit 1
  fi
  home=$(printf '%s\n' "$entry" | awk -F: '{print $6}')
  shell=$(printf '%s\n' "$entry" | awk -F: '{print $7}')
  if is_non_login_shell "$shell"; then
    echo "错误: 账号 $user 为不可登录账号（shell: ${shell:-空}），请使用实际登录账号或通过 --user <用户名> 指定" >&2
    exit 1
  fi
  if [ -z "$home" ] || [[ "$home" != /* ]] || [ "$home" = "/" ] || [ ! -d "$home" ]; then
    echo "错误: 账号 $user 的个人主目录不存在或不可用（${home:-空}）" >&2
    exit 1
  fi
  TARGET_USER="$user"
  TARGET_GROUP=$(id -gn "$user")
  TARGET_HOME="$home"
  TARGET_HOME_REAL=$(cd "$home" && pwd -P)
}

systemd_escape() {
  local value="$1"
  value=${value//\\/\\\\}
  value=${value//\"/\\\"}
  value=${value//%/%%}
  printf '%s' "$value"
}

resolve_data_dir() {
  local dir="$DEFAULT_DATA_DIR"
  if [ -f "$CONF_DIR/agent2api.env" ]; then
    local raw
    raw=$(grep -E '^[[:space:]]*AGENT2API_PROXY_HOME=' "$CONF_DIR/agent2api.env" 2>/dev/null \
      | tail -n 1 | cut -d= -f2- | sed 's/^[[:space:]]*//; s/[[:space:]]*$//' || true)
    if [[ "$raw" == \"*\" ]] && [ "${#raw}" -ge 2 ]; then
      raw="${raw:1:${#raw}-2}"
    elif [[ "$raw" == \'*\' ]] && [ "${#raw}" -ge 2 ]; then
      raw="${raw:1:${#raw}-2}"
    fi
    if [ -n "$raw" ]; then
      dir="$raw"
    fi
  fi
  while [ "$dir" != "/" ] && [[ "$dir" == */ ]]; do
    dir="${dir%/}"
  done
  case "$dir" in
    ""|"/"|"/bin"|"/boot"|"/dev"|"/etc"|"/home"|"/lib"|"/lib64"|"/opt"|"/proc"|"/root"|"/run"|"/sbin"|"/sys"|"/tmp"|"/usr"|"/var")
      echo "错误: AGENT2API_PROXY_HOME 指向不安全的系统目录: $dir" >&2
      exit 1
      ;;
  esac
  if [[ "$dir" != /* ]]; then
    echo "错误: AGENT2API_PROXY_HOME 必须是绝对路径: $dir" >&2
    exit 1
  fi
  DATA_DIR="$dir"
}

detect_existing_service() {
  EXISTING_MODE=""
  EXISTING_USER=""
  if [ ! -f "$UNIT_PATH" ]; then
    return 0
  fi
  local unit_user unit_group unit_exec unit_work unit_env
  unit_user=$(systemctl show "$SERVICE_NAME" --property=User --value 2>/dev/null || true)
  unit_group=$(systemctl show "$SERVICE_NAME" --property=Group --value 2>/dev/null || true)
  unit_exec=$(systemctl show "$SERVICE_NAME" --property=ExecStart --value 2>/dev/null || true)
  unit_work=$(systemctl show "$SERVICE_NAME" --property=WorkingDirectory --value 2>/dev/null || true)
  unit_env=$(systemctl show "$SERVICE_NAME" --property=Environment --value 2>/dev/null || true)
  if [ -z "$unit_user" ]; then
    unit_user="root"
  fi
  if [ -z "$unit_group" ] && valid_username "$unit_user"; then
    unit_group=$(id -gn "$unit_user" 2>/dev/null || true)
  fi
  if [[ "$unit_exec" != *"path=$INSTALL_DIR/agent2api-server ;"* ]] || [ "$unit_work" != "$INSTALL_DIR" ]; then
    EXISTING_MODE="custom"
    EXISTING_USER="$unit_user"
    return 0
  fi
  if [[ " $unit_env " == *" AGENT2API_LINUX_SERVICE_MODE=user "* ]]; then
    EXISTING_MODE="user"
    EXISTING_USER="$unit_user"
  elif [ "$unit_user" = "$LEGACY_ISOLATED_USER" ] && [ "$unit_group" = "$LEGACY_ISOLATED_GROUP" ]; then
    EXISTING_MODE="legacy_isolated"
    EXISTING_USER="$LEGACY_ISOLATED_USER"
  else
    EXISTING_MODE="custom"
    EXISTING_USER="$unit_user"
  fi
}

write_service_unit() {
  local esc_data esc_home esc_home_real rw_paths
  esc_data=$(systemd_escape "$DATA_DIR")
  esc_home=$(systemd_escape "$TARGET_HOME")
  esc_home_real=$(systemd_escape "$TARGET_HOME_REAL")

  rw_paths="\"${esc_data}\""
  if [ "$TARGET_HOME" != "$DATA_DIR" ]; then
    rw_paths="${rw_paths} \"${esc_home}\""
  fi
  if [ "$TARGET_HOME_REAL" != "$TARGET_HOME" ] && [ "$TARGET_HOME_REAL" != "$DATA_DIR" ]; then
    rw_paths="${rw_paths} \"${esc_home_real}\""
  fi

  cat > "$UNIT_PATH" <<EOF
[Unit]
Description=Agent2API 网关（多提供商本地网关，无界面服务形态）
Documentation=https://github.com/Agent2API/agent2api
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=600
StartLimitBurst=5

[Service]
Type=simple
User=${TARGET_USER}
Group=${TARGET_GROUP}
WorkingDirectory=${INSTALL_DIR}
Environment=AGENT2API_LINUX_SERVICE_MODE=user
Environment="HOME=${esc_home}"
Environment="PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${esc_home}/.local/bin"
Environment="AGENT2API_PROXY_HOME=${esc_data}"
Environment=AGENT2API_UI_DIR=${INSTALL_DIR}/ui
EnvironmentFile=${CONF_DIR}/agent2api.env
Environment=AGENT2API_SELF_UPDATE=0
ExecStart=${INSTALL_DIR}/agent2api-server
Restart=always
RestartSec=3
KillSignal=SIGTERM
TimeoutStopSec=65
LimitNOFILE=65535
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=no
ReadWritePaths=${rw_paths}

[Install]
WantedBy=multi-user.target
EOF
  chmod 0644 "$UNIT_PATH"
}

handoff_runtime_permissions() {
  mkdir -p "$DATA_DIR"
  chown -R "$TARGET_USER:$TARGET_GROUP" "$DATA_DIR"
  chmod 0750 "$DATA_DIR"
  if [ -f "$CONF_DIR/agent2api.env" ]; then
    chmod 0640 "$CONF_DIR/agent2api.env"
    chown root:"$TARGET_GROUP" "$CONF_DIR/agent2api.env"
  fi
}

# ── 前置检查 ────────────────────────────────────────────────
if [ "$(id -u)" -ne 0 ]; then
  echo "错误: 需要 root 权限（请用 sudo 运行）" >&2
  exit 1
fi

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [ "$MODE" != "uninstall" ]; then
  for required in agent2api-server ui; do
    if [ ! -e "$HERE/$required" ]; then
      echo "错误: 找不到 $HERE/$required —— 请在解包后的发行目录里运行本脚本" >&2
      exit 1
    fi
  done
  if ! command -v systemctl >/dev/null 2>&1; then
    echo "错误: 没找到 systemctl —— 本脚本面向 systemd 发行版" >&2
    echo "      其它 init 系统请直接前台运行 agent2api-server（见安装文档）" >&2
    exit 1
  fi
fi

# 升级组件由脚本生成：保持发行包原有文件清单，不依赖额外附件。
# 同时兼容标准登录用户模式（AGENT2API_LINUX_SERVICE_MODE=user）与历史遗留的隔离模式。
configure_updater() {
  local unit_user unit_group unit_exec unit_work unit_env unit_mode expected_uid expected_group socket_mode
  unit_user=$(systemctl show "$SERVICE_NAME" --property=User --value) || return 1
  unit_group=$(systemctl show "$SERVICE_NAME" --property=Group --value) || return 1
  unit_exec=$(systemctl show "$SERVICE_NAME" --property=ExecStart --value) || return 1
  unit_work=$(systemctl show "$SERVICE_NAME" --property=WorkingDirectory --value) || return 1
  unit_env=$(systemctl show "$SERVICE_NAME" --property=Environment --value) || return 1

  if [ -z "$unit_user" ]; then
    unit_user="root"
  fi
  if [ -z "$unit_group" ] && valid_username "$unit_user"; then
    unit_group=$(id -gn "$unit_user" 2>/dev/null || true)
  fi

  unit_mode=""
  if [[ " $unit_env " == *" AGENT2API_LINUX_SERVICE_MODE=user "* ]]; then
    unit_mode="user"
  elif [ "$unit_user" = "$LEGACY_ISOLATED_USER" ] && [ "$unit_group" = "$LEGACY_ISOLATED_GROUP" ]; then
    unit_mode="legacy_isolated"
  fi

  if [ -z "$unit_mode" ] \
    || [[ "$unit_exec" != *"path=$INSTALL_DIR/agent2api-server ;"* ]] \
    || [ "$unit_work" != "$INSTALL_DIR" ]; then
    echo "⚠️ 检测到自定义服务配置，保持原样，未启用一键更新。"
    echo "   请按原部署方式升级；一键更新需要官方安装路径和受管服务配置。"
    return
  fi

  if ! valid_username "$unit_user" || ! expected_uid=$(id -u "$unit_user" 2>/dev/null); then
    echo "⚠️ 服务账号 $unit_user 无效，保持原样，未启用一键更新。"
    return
  fi
  expected_group=$(id -gn "$unit_user" 2>/dev/null || true)
  if [ "$unit_group" != "$expected_group" ]; then
    echo "⚠️ 检测到自定义服务用户组配置，保持原样，未启用一键更新。"
    return
  fi
  if [ "$unit_mode" = "user" ]; then
    if [ "$unit_user" = "$LEGACY_ISOLATED_USER" ] || ! is_login_user "$unit_user"; then
      echo "⚠️ 服务账号 $unit_user 不是有效的登录用户，未启用一键更新。"
      return
    fi
  fi

  if [ "$expected_uid" -eq 0 ]; then
    socket_mode="0600"
  else
    socket_mode="0660"
  fi

  local state_dir="/var/lib/agent2api-updater"
  local dropin="${UNIT_PATH}.d"
  install -d -m 0755 -o root -g root "$state_dir" "$dropin" || return 1
  if [ -L "$state_dir/ready.json" ]; then
    echo "错误: 升级就绪文件不能是符号链接" >&2
    return 1
  fi
  if [ ! -e "$state_dir/ready.json" ]; then
    install -m 0660 -o root -g "$unit_group" /dev/null "$state_dir/ready.json" || return 1
  fi
  chown root:"$unit_group" "$state_dir/ready.json" || return 1
  chmod 0660 "$state_dir/ready.json" || return 1
  if [ ! -e "$CONF_DIR/updater.env" ]; then
    printf '# 更新只通过官网获取；需要代理时可在此配置 HTTPS_PROXY。\n' > "$CONF_DIR/updater.env" || return 1
    chmod 0600 "$CONF_DIR/updater.env" || return 1
  fi
  cat > /etc/systemd/system/agent2api-updater.socket <<EOF || return 1
[Unit]
Description=Agent2API local update channel
[Socket]
ListenStream=/run/agent2api-updater/control.sock
SocketUser=root
SocketGroup=${unit_group}
SocketMode=${socket_mode}
DirectoryMode=0755
Accept=yes
MaxConnections=4
[Install]
WantedBy=sockets.target
EOF
  cat > /etc/systemd/system/agent2api-updater@.service <<EOF || return 1
[Unit]
Description=Agent2API restricted update worker
CollectMode=inactive-or-failed
[Service]
Type=exec
User=root
Group=root
ExecStart=$INSTALL_DIR/agent2api-server --systemd-updater
WorkingDirectory=/
StandardInput=socket
StandardOutput=socket
StandardError=journal
Environment=AGENT2API_UPDATER_UID=${expected_uid}
Environment=AGENT2API_UPDATER_USER=${unit_user}
EnvironmentFile=-$CONF_DIR/updater.env
NoNewPrivileges=true
PrivateTmp=true
ProtectHome=true
ProtectSystem=strict
ReadWritePaths=$INSTALL_DIR $state_dir
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
RuntimeMaxSec=600
TimeoutStopSec=10
EOF
  # 只新增自己负责的 drop-in，不覆盖主单元、用户 drop-in 或环境配置。
  cat > "$dropin/50-updater.conf" <<EOF || return 1
[Unit]
After=agent2api-updater.socket
[Service]
ReadWritePaths=$state_dir/ready.json
EOF
  systemctl daemon-reload || return 1
  systemctl enable agent2api-updater.socket >/dev/null || return 1
  systemctl restart agent2api-updater.socket || return 1
  echo "→ 一键更新组件已配置（运行账号：${unit_user}，程序目录仍归 root 保护）"
}

# ── 卸载 ────────────────────────────────────────────────────
if [ "$MODE" = "uninstall" ]; then
  resolve_data_dir
  echo "→ 停止并禁用服务"
  systemctl stop "$SERVICE_NAME" 2>/dev/null || true
  systemctl disable "$SERVICE_NAME" 2>/dev/null || true
  systemctl disable --now agent2api-updater.socket 2>/dev/null || true
  systemctl stop 'agent2api-updater@*.service' 2>/dev/null || true
  rm -f /etc/systemd/system/agent2api-updater.socket /etc/systemd/system/agent2api-updater@.service
  rm -f "${UNIT_PATH}.d/50-updater.conf"
  rmdir "${UNIT_PATH}.d" 2>/dev/null || true
  rm -f "$UNIT_PATH"
  systemctl daemon-reload
  echo "→ 删除程序目录 $INSTALL_DIR"
  rm -rf "$INSTALL_DIR"
  if [ "$PURGE" -eq 1 ]; then
    echo "→ 删除数据（$DATA_DIR）与配置（$CONF_DIR）"
    rm -rf "$DATA_DIR" "$CONF_DIR"
    # 仅清理早期版本遗留的隔离系统小号，绝不删除任何个人登录账号
    if id -u "$LEGACY_ISOLATED_USER" >/dev/null 2>&1; then
      userdel "$LEGACY_ISOLATED_USER" 2>/dev/null || true
    fi
  else
    echo "→ 数据与配置已保留：$DATA_DIR / $CONF_DIR"
    echo "   （连它们一起删用 --purge）"
  fi
  echo "✅ 卸载完成"
  exit 0
fi

# ── 升级：换程序与界面；若当前为旧版隔离模式则自动无损迁移 ──
if [ "$MODE" = "upgrade" ]; then
  if [ ! -d "$INSTALL_DIR" ]; then
    echo "错误: $INSTALL_DIR 不存在 —— 这台机器还没装过，请直接运行 sudo bash install.sh" >&2
    exit 1
  fi
  resolve_data_dir
  detect_existing_service

  TARGET_USER=""
  TARGET_GROUP=""
  TARGET_UID=""
  TARGET_HOME=""
  TARGET_HOME_REAL=""
  MIGRATE_UNIT=0

  if [ "$EXISTING_MODE" = "legacy_isolated" ]; then
    resolve_login_user "$REQUESTED_USER"
    MIGRATE_UNIT=1
    echo "→ 检测到旧版隔离模式（${LEGACY_ISOLATED_USER}），本次升级将自动迁移至登录账号 ${TARGET_USER}（主目录 ${TARGET_HOME}），原有数据与配置将保留"
  elif [ "$EXISTING_MODE" = "user" ]; then
    if [ "$USER_FLAG_SET" -eq 1 ]; then
      resolve_login_user "$REQUESTED_USER"
      if [ "$TARGET_USER" != "$EXISTING_USER" ]; then
        MIGRATE_UNIT=1
        echo "→ 切换运行账号：${EXISTING_USER} → ${TARGET_USER}（主目录 ${TARGET_HOME}），原有数据与配置将保留"
      fi
    fi
  elif [ "$USER_FLAG_SET" -eq 1 ]; then
    echo "错误: 检测到自定义服务配置，--upgrade 不会改写自定义单元；如需改用官方配置请直接运行 sudo bash install.sh --user ${REQUESTED_USER}" >&2
    exit 1
  fi

  echo "→ 停止服务"
  systemctl stop "$SERVICE_NAME"
  # 先备份旧二进制：新版本起不来时能立刻换回去
  if [ -f "$INSTALL_DIR/agent2api-server" ]; then
    cp -f "$INSTALL_DIR/agent2api-server" "$INSTALL_DIR/agent2api-server.bak"
  fi
  echo "→ 替换程序与界面"
  install -m 0755 "$HERE/agent2api-server" "$INSTALL_DIR/agent2api-server"
  rm -rf "$INSTALL_DIR/ui"
  cp -r "$HERE/ui" "$INSTALL_DIR/ui"
  chown -R root:root "$INSTALL_DIR"

  if [ "$MIGRATE_UNIT" -eq 1 ]; then
    echo "→ 移交数据与配置权限给 ${TARGET_USER}"
    handoff_runtime_permissions
    echo "→ 更新 systemd 单元"
    write_service_unit
    systemctl daemon-reload
  fi

  # 组件写入失败也要把已经升级的主服务拉起来，不让迁移故障变成停机。
  if ! configure_updater; then
    systemctl start "$SERVICE_NAME" || true
    echo "错误: 程序已替换，但一键更新组件配置失败，请检查上面的错误后重跑升级。" >&2
    exit 1
  fi
  echo "→ 启动服务"
  systemctl start "$SERVICE_NAME"
  if [ "$MIGRATE_UNIT" -eq 1 ]; then
    echo "✅ 升级并迁移完成（运行账号：${TARGET_USER}，主目录：${TARGET_HOME}；旧版本备份在 $INSTALL_DIR/agent2api-server.bak）"
  else
    echo "✅ 升级完成（旧版本备份在 $INSTALL_DIR/agent2api-server.bak）"
  fi
  systemctl status "$SERVICE_NAME" --no-pager --lines=5 || true
  exit 0
fi

# ── 安装 / 重装 / 迁移 ──────────────────────────────────────
resolve_data_dir
detect_existing_service

TARGET_USER=""
TARGET_GROUP=""
TARGET_UID=""
TARGET_HOME=""
TARGET_HOME_REAL=""

if [ "$USER_FLAG_SET" -eq 1 ]; then
  resolve_login_user "$REQUESTED_USER"
elif [ "$EXISTING_MODE" = "user" ] && is_login_user "$EXISTING_USER"; then
  resolve_login_user "$EXISTING_USER"
  echo "→ 沿用当前已配置的运行账号：${TARGET_USER}（主目录 ${TARGET_HOME}）"
else
  resolve_login_user ""
fi

if [ "$EXISTING_MODE" = "legacy_isolated" ]; then
  echo "→ 检测到旧版隔离模式（${LEGACY_ISOLATED_USER}），将自动无损迁移至登录账号 ${TARGET_USER}（主目录 ${TARGET_HOME}），原有数据与配置将保留"
elif [ "$EXISTING_MODE" = "user" ] && [ "$EXISTING_USER" != "$TARGET_USER" ]; then
  echo "→ 切换运行账号：${EXISTING_USER} → ${TARGET_USER}（主目录 ${TARGET_HOME}），原有数据与配置将保留"
fi

if systemctl is-active --quiet "$SERVICE_NAME" 2>/dev/null; then
  echo "→ 停止现有服务（以便安全更新程序与权限）"
  systemctl stop "$SERVICE_NAME"
fi

echo "→ 使用登录账号运行：${TARGET_USER}（主目录 ${TARGET_HOME}）"

echo "→ 安装程序到 $INSTALL_DIR"
mkdir -p "$INSTALL_DIR"
install -m 0755 "$HERE/agent2api-server" "$INSTALL_DIR/agent2api-server"
rm -rf "$INSTALL_DIR/ui"
cp -r "$HERE/ui" "$INSTALL_DIR/ui"
chown -R root:root "$INSTALL_DIR"

echo "→ 准备配置 $CONF_DIR/agent2api.env"
mkdir -p "$CONF_DIR"
if [ ! -f "$CONF_DIR/agent2api.env" ]; then
  if [ -f "$HERE/agent2api.env.example" ]; then
    cp "$HERE/agent2api.env.example" "$CONF_DIR/agent2api.env"
  else
    # 发行包里没带 example（理论上不该发生）时给个能跑的最小配置
    printf 'AGENT2API_HOST=0.0.0.0\nAGENT2API_PROXY_PORT=3065\n' \
      > "$CONF_DIR/agent2api.env"
  fi
  echo "   已生成（首次安装）"
else
  echo "   已存在，保持原配置内容（重装与迁移不会覆盖你的配置）"
fi

echo "→ 准备数据目录 $DATA_DIR"
handoff_runtime_permissions

echo "→ 安装 systemd 单元"
write_service_unit
systemctl daemon-reload
configure_updater
systemctl enable "$SERVICE_NAME" >/dev/null
systemctl restart "$SERVICE_NAME"

# ── 启动结果 ────────────────────────────────────────────────
sleep 2
if systemctl is-active --quiet "$SERVICE_NAME"; then
  PORT=$(grep -E '^AGENT2API_PROXY_PORT=' "$CONF_DIR/agent2api.env" 2>/dev/null \
    | tail -1 | cut -d= -f2 | tr -d '[:space:]')
  PORT=${PORT:-3065}
  cat <<EOF

✅ 安装完成

   运行账号 ${TARGET_USER}（主目录：${TARGET_HOME}）
   面板     http://<本机IP>:${PORT}/
   网关     http://<本机IP>:${PORT}/v1

   配置文件 ${CONF_DIR}/agent2api.env
   数据目录 ${DATA_DIR}
   查看日志 journalctl -u ${SERVICE_NAME} -f

接下来：
   1. 浏览器打开上面的面板地址，首次进入会引导注册管理员账号
   2. 登录后在「网关 Key」页创建一把 API Key
   3. 客户端 base_url 填 http://<本机IP>:${PORT}/v1，api_key 填刚建的那把

⚠️  未创建 API Key 之前 /v1/* 会拒绝服务（fail-closed），这是预期行为。
EOF
else
  echo "❌ 服务没能启动。排查："
  echo "   systemctl status $SERVICE_NAME"
  echo "   journalctl -u $SERVICE_NAME -n 50 --no-pager"
  exit 1
fi
