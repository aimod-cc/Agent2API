# 설치와 배포

이 페이지는 세 가지 제공 형태 —— **데스크톱**(Windows / macOS / Linux), **서버**(Windows / Linux, 헤드리스), **Docker** —— 의 **전체 설치와 운영 안내**입니다. 무엇을 고를지 모르겠다면 아래 대조표를 먼저 보세요.

어느 형태든 설치 후 관리(계정 추가, 게이트웨이 키 생성, 리포트 확인)는 **브라우저 패널**에서 합니다 —— 패널은 게이트웨이와 같은 포트를 쓰고, 데스크톱 버전만 앱 창이 하나 더 있습니다.

[简体中文](./install.md) | [English](./install.en.md) | [繁體中文](./install.zh-Hant.md) | [日本語](./install.ja.md) | **한국어** | [Português (BR)](./install.pt-BR.md)

## 목차

- [어떤 형태를 고를까](#어떤-형태를-고를까)
- [데스크톱(Windows / macOS / Linux)](#데스크톱windows--macos--linux)
- [서버(Windows / Linux, 헤드리스)](#서버windows--linux-헤드리스)
- [Docker](#docker)
- [확인과 클라이언트 연결](#확인과-클라이언트-연결)
- [네트워크 접근](#네트워크-접근)
- [모바일](#모바일)

## 어떤 형태를 고를까

사용 중인 기기에 맞는 행을 고르세요:

| 형태 | 산출물 | 인터페이스 | 설명 |
| --- | --- | --- | --- |
| **Windows 데스크톱**(권장) | `Agent2API_<버전>_x64-setup.exe` | 앱 창 | NSIS 설치 프로그램, 기본 설치 경로 `C:\Program Files\Agent2API`, 설치 시 관리자 권한 필요 |
| **macOS 데스크톱** | `Agent2API_<버전>_universal.dmg` | 앱 창 | 유니버설 바이너리(Apple Silicon과 Intel을 각각 빌드해 병합). macOS 10.15 이상 |
| **Linux 데스크톱** | `Agent2API_<버전>_amd64.deb` 또는 `Agent2API_<버전>_amd64.AppImage` | 앱 창 | deb는 시스템에 설치(webkit2gtk-4.1 / gtk3 필요), AppImage는 설치가 필요 없는 단일 파일로 모든 배포판에서 실행 |
| **Windows 서버** (GUI 없음) | `agent2api-server-windows-amd64.zip` | **브라우저 패널** | 명령줄로 설치하고 Windows 서비스로 등록 —— [서버](#서버windows--linux-헤드리스) 참고 |
| **Linux 서버** (GUI 없음) | `agent2api-server-linux-<arch>.tar.gz` | **브라우저 패널** | 명령줄로 설치하고 systemd 로 상주. 같은 패키지가 컨테이너 내 업데이트 페이로드도 겸합니다 |
| **Docker** | `aimodcc/agent2api:latest` | **브라우저 패널** | amd64 / arm64 이미지, [Docker 배포](#docker) 참고 |

> 무엇을 고를까: **데스크톱이 있다**(트레이, 부팅 시 자동 시작, 본机 로그인 상태 가져오기가 필요) → 데스크톱 버전.
> **서버에 그래픽 인터페이스가 없다**(Windows Server / Linux 서버) → 서버 패키지.
> **이미 Docker 를 돌리고 있다** → 이미지.
>
> 데스크톱 버전은 그래픽 세션이 필요하며 **헤드리스 서버에는 설치할 수 없습니다**.
> 서버 패키지는 WebView / GTK 에 전혀 링크하지 않고, 실행 파일 하나와 `ui/` 디렉터리만 있으면 됩니다.

## 데스크톱(Windows / macOS / Linux)

**데스크톱**(Windows / macOS / Linux)은 설치 후 그냥 실행하면 됩니다. **Node나 다른 런타임이 필요 없으며**, 게이트웨이는 앱 프로세스 안에서 돌고 트레이에 상주합니다.

1. 첫 실행 시 앱 프로세스 안에서 로컬 게이트웨이(포트 3065)가 시작되고 메인 창이 열립니다. 이전 버전의 데이터 디렉터리나 데이터 파일이 발견되면 마이그레이션 안내 대화상자가 표시되며, 안내에 따라 진행하면 됩니다.
2. "계정" 페이지에서 "계정 추가"를 누르고 프로바이더를 고른 뒤, 대화상자 안내대로 로그인하거나 자격 증명을 입력하면 됩니다(웹 로그인 / SMS 인증 코드 / 자격 증명 붙여넣기 / 이 PC 로그인 상태 가져오기).
3. OpenAI 클라이언트의 `base_url`을 `http://127.0.0.1:3065/v1`로 설정하고 `api_key`는 아무 값이나 넣으면 됩니다(예: `sk-local`. 인증을 켜지 않으면 서버는 검사하지 않습니다).

창을 닫아도 기본적으로 트레이로 최소화될 뿐이며 게이트웨이는 백그라운드에서 계속 전달합니다. 완전히 종료하려면 트레이 아이콘을 오른쪽 클릭해 "종료"를 선택하세요.

> **macOS 첫 실행 및 로컬 네트워크 권한**: dmg 안의 앱은 기본적으로 임시(ad-hoc) 서명을 사용하며 유료 Apple Developer ID 서명 및 공증은 적용되지 않아 Gatekeeper가 첫 실행을 차단합니다. "시스템 설정 → 개인정보 보호 및 보안"에서 한 번 수동으로 허용하세요. macOS 15 이상에서 LAN 서비스에 처음 연결할 때는 로컬 네트워크 권한 요청을 허용하면 되며, 임시 서명 지문은 버전 업데이트마다 달라지므로 덮어쓰기 업그레이드 후 LAN 연결이 차단되면 "시스템 설정 → 개인정보 보호 및 보안 → 로컬 네트워크"에서 Agent2API 스위치를 껐다가 다시 켜 주세요.
>
> **Linux 데스크톱**: 트레이는 `libayatana-appindicator3`가 필요합니다(대부분의 데스크톱 환경에 포함). 아이콘이 보이지 않으면 `libayatana-appindicator3-1`을 설치하고 다시 실행하세요. AppImage는 첫 실행 전에 실행 권한이 필요합니다(`chmod +x`, "설치 프로그램 열기"를 선택하면 자동으로 부여됩니다). 업데이트: deb는 시스템 설치 프로그램을 거치고(설치 시 비밀번호를 한 번 묻습니다), AppImage는 파일을 교체하면 업그레이드됩니다.
>
> **데스크톱 버전의 차이**: AutoClaw와 智谱清言의 "이 PC 로그인 상태 가져오기"는 Windows에서만 사용할 수 있습니다(Windows DPAPI 암호문을 읽기 때문에 macOS / Linux에서는 해당 섹션이 숨겨집니다). 나머지(小浣熊 / CatPaw / Cline)는 `HOME` 아래 평문 파일을 읽으므로 세 플랫폼 모두에서 사용할 수 있습니다. 트레이, 자동 시작, 네트워크 접근, 웹 패널 호스팅은 macOS / Linux에서도 동일하게 지원됩니다.

## 서버(Windows / Linux, 헤드리스)

**그래픽 인터페이스가 없는 서버**(Windows Server, Linux 서버, 클라우드 인스턴스)용입니다. 산출물은 모두 같은 `agent2api-server` 바이너리로, 창도 트레이도 없고 WebView / GTK 에 링크하지 않으며 실행 시 Node 나 다른 런타임이 필요 없습니다. 명령은 **설치만** 담당하고, 그 이후의 관리(계정 추가, 키 생성, 리포트 확인)는 모두 브라우저 패널에서 합니다.

서비스는 시스템 서비스로 상주합니다: 부팅 시 자동 시작, 크래시 후 자동 재시작, 콘솔 없는 백그라운드 실행.

### Windows Server

`agent2api-server-windows-amd64.zip` 를 내려받아 압축을 풀고 **관리자 권한으로** PowerShell 을 엽니다:

```powershell
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg
.\install-service.ps1
```

스크립트는 프로그램을 `C:\Agent2API` 에, 데이터를 `C:\ProgramData\Agent2API` 에 넣고, `Agent2API` 라는 Windows 서비스(`LocalSystem`, 부팅 시 자동 시작)를 등록하고 방화벽 인바운드 규칙을 추가한 뒤 서비스를 시작합니다.

```powershell
# 위치와 포트 지정
.\install-service.ps1 -InstallDir D:\apps\agent2api -DataDir D:\data\agent2api -Port 8080

# 일상 관리
Get-Service Agent2API
Restart-Service Agent2API
Stop-Service Agent2API

# 제거(데이터 유지). -Purge 를 붙이면 프로그램과 데이터를 함께 삭제
.\install-service.ps1 -Uninstall
```

**원클릭 업데이트**: 표준 Windows 서비스는 설정 → 업데이트에서 원클릭 업데이트를 제공합니다. 확인 후 Windows x64 서버 패키지를 다운로드하고 공식 해시를 독립적으로 검증합니다. 임시 업데이트 프로세스가 서비스를 중지하고 파일 점유가 풀릴 때까지 기다린 후 백업·교체·재시작합니다. 새 버전 실행 확인 후 페이지가 새로 고쳐지며 계정, 설정 및 데이터는 유지됩니다.

**이전 설치 연결 / 수동 업그레이드**: 새 패키지를 새로운 폴더에 풀고 관리자 권한으로 `install-service.ps1`을 한 번 실행하세요. 등록된 설치·데이터 경로, 포트, 환경 설정 및 서비스 계정을 기본적으로 보존합니다. 포트처럼 명시한 옵션만 변경하며 디렉터리 이전은 별도로 진행합니다. 이후에는 패널에서 업데이트할 수 있습니다.

프로그램은 SYSTEM과 관리자만 쓸 수 있으며 작업 폴더는 `<설치 폴더>\.service-update`입니다. 상주 서비스는 추가하지 않습니다. 서비스 환경의 `AGENT2API_WINDOWS_UPDATE=0`으로 기능을 끌 수 있습니다. 사용자 지정 계정, 디렉터리 링크, 네트워크 경로 및 외부 작업 그룹 관리 환경은 자동 권한 상승 없이 수동으로 업그레이드합니다. 교체 실패 시 이전 파일을 복원하고 새 버전 시작 실패 시 로그와 백업을 남기며 데이터베이스를 자동으로 되돌리지 않습니다.

> **Windows 특유의 함정 두 가지는 스크립트가 이미 처리합니다**:
> 서비스 프로세스의 작업 디렉터리는 exe 가 있는 폴더가 아니라 `C:\Windows\system32` 입니다 —— UI 디렉터리는 exe 경로로 찾으므로 영향이 없습니다. 데이터 디렉터리는 서비스 레지스트리의 `AGENT2API_PROXY_HOME` 에 명시적으로 기록합니다(설정하지 않으면 LocalSystem 의 `C:\Windows\system32\config\systemprofile` 아래로 떨어져 찾기 어렵습니다).
> 서비스에는 콘솔이 없으므로 로그는 파일 `C:\ProgramData\Agent2API\logs\server.log` 에도 남습니다.

### Linux (systemd)

```bash
tar -xzf agent2api-server-linux-amd64.tar.gz
cd agent2api-server-linux-amd64      # 압축을 푼 디렉터리 이름에 맞추세요
sudo bash install.sh
```

스크립트는 기본적으로 **현재 로그인 계정**으로 서비스를 실행합니다(별도 로그인 불가 시스템 계정을 만들지 않으며 `sudo` 실행 시 호출 사용자, `root` 직접 실행 시 `root`를 사용합니다. 다른 기존 로그인 계정을 지정하려면 `sudo bash install.sh --user <사용자명>`을 사용하세요). 프로그램을 `/opt/agent2api` 에, 데이터를 `/var/lib/agent2api` 에, 설정을 `/etc/agent2api/agent2api.env` 에 두고 systemd 유닛을 `enable + start` 합니다.

쓰기 권한은 데이터 디렉터리와 해당 사용자 홈 디렉터리로만 제한되며(프로그램 디렉터리·시스템 경로·다른 사용자 홈은 읽기 전용으로 보호), 설치 직후부터 **원격 클라이언트 계정 전환, 서버 클라이언트 설정, MCP/Skill 설치, 직접 사용량 수집**이 모두 동작합니다. 완전한 격리가 필요하면 Docker 배포를 권장합니다.

```bash
# 업그레이드(데이터·설정 유지, 이전 바이너리는 .bak 백업. 이전 격리 모드 설치는 현재 로그인 계정으로 자동 전환)
sudo bash install.sh --upgrade

# 제거(데이터 유지). --purge 를 붙이면 데이터와 설정도 삭제(개인 로그인 계정은 삭제하지 않음)
sudo bash install.sh --uninstall

# 일상 관리
systemctl status agent2api
systemctl restart agent2api
journalctl -u agent2api -f
```

부팅 시 자동 시작, 크래시 후 자동 재시작(`Restart=always`), SIGTERM 우아한 종료(처리 중인 요청을 기다린 뒤 끝나므로 SSE 장기 연결이 끊기지 않습니다)가 모두 설정되어 있습니다. `/etc/agent2api/agent2api.env` 를 수정했다면 `systemctl restart agent2api` 로 반영합니다.

> **systemd 원클릭 업데이트**: 표준 설치에는 제한된 업데이트 프로그램이 포함됩니다. 패널에서 업데이트를 확인하면 다운로드, 공식 체크섬 독립 검증, 백업 및 교체, 재시작과 새 서비스 확인까지 수행합니다. 서비스 실행 계정, 계정 데이터 및 설정은 모두 유지되며 프로그램 파일은 항상 root 소유로 보호됩니다.
>
> 이전 격리 계정 `agent2api`로 설치된 환경에서도 패널 원클릭 업데이트는 정상 동작합니다. 원격 클라이언트 기능을 쓰기 위해 현재 로그인 계정으로 자동 전환하려면 새 서버 패키지를 받아 `sudo bash install.sh --upgrade`를 한 번 실행하세요(모든 계정과 설정이 유지됩니다). 공식 관리 대상이 아닌 사용자 지정 서비스 계정이나 경로는 덮어쓰지 않으므로 기존 배포 절차를 사용하세요. `AGENT2API_SYSTEMD_UPDATE=0`으로 패널 기능을 끄거나 `agent2api-updater.socket`을 비활성화해 업데이트 구성 요소를 끌 수 있습니다. `AGENT2API_SELF_UPDATE`는 여전히 Docker 전용입니다.
>
> 업데이트 프로그램은 로컬 socket을 사용하며 네트워크 포트를 열지 않습니다. 출시 정책과 검증 정보는 공식 웹사이트에서만 가져옵니다. 독립 검증에 프록시가 필요하면 `/etc/agent2api/updater.env`에 `HTTPS_PROXY`를 설정할 수 있습니다. 교체 실패 시 이전 파일을 복구합니다. 새 서비스 시작을 확인하지 못하면 `/opt/agent2api/.before-update-*`에 복구 파일을 남기고 실패를 알리며 데이터베이스를 자동으로 되돌리지 않습니다.

### 설치 후

두 플랫폼 모두 같습니다 —— 브라우저를 엽니다:

```
http://<서버IP>:3065/
```

1. 첫 방문에서 **관리자 계정 등록**을 안내합니다(환경 변수로 미리 설정할 수도 있습니다. 아래 참고)
2. 로그인 후 "게이트웨이 키" 페이지에서 API 키를 만듭니다
3. 클라이언트 `base_url` 을 `http://<서버IP>:3065/v1` 로, `api_key` 를 방금 만든 키로 설정합니다

> ⚠️ **키를 만들기 전에는 `/v1/*` 가 서비스를 거부합니다**(fail-closed). 의도된 동작입니다. 서버 형태는 `0.0.0.0` 에 바인딩하므로, 키 없이 업스트림 쿼터를 네트워크 전체에 여는 건 받아들일 수 없습니다.

### 무인 배포

관리자와 게이트웨이 키 모두 환경 변수로 미리 설정해 브라우저 수작업을 건너뛸 수 있습니다:

| 변수 | 설명 |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | 관리자 미리 설정(비밀번호는 평문으로 입력, 시작 시 bcrypt 로 변환). `AGENT2API_ADMIN_PASSWORD_HASH` 로 완성된 해시를 줄 수도 있습니다 |
| `AGENT2API_PROXY_API_KEY` | 게이트웨이 키를 하나 미리 설정해 "패널에서 첫 키 만들기"를 건너뜀 |
| `AGENT2API_PROXY_HOME` | 데이터 디렉터리 |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | 수신 주소(기본 `0.0.0.0`) / 포트(기본 `3065`) |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | PEM 인증서 체인과 암호화되지 않은 개인 키 경로입니다. 둘 다 설정하면 기존 포트에서 게이트웨이와 패널이 HTTPS를 사용합니다. 둘 다 비어 있으면 HTTP를 유지합니다. 하나만 설정하거나 파일 로드에 실패하면 시작하지 않습니다. |
| `AGENT2API_TRUSTED_PROXIES` | 신뢰할 리버스 프록시 IP/CIDR 허용 목록(쉼표 구분, 예: `127.0.0.1/32,10.0.0.0/8`). 비워 두면 전달 헤더를 신뢰하지 않으며, 직접 연결 주소가 일치할 때만 `X-Forwarded-For`를 오른쪽부터 해석해 실제 클라이언트 IP를 기록 |
| `AGENT2API_IP_WHITELIST` | 전역 IP 화이트리스트 읽기 전용 보충 규칙(쉼표 구분 IP/CIDR, 예: `10.0.0.0/8,203.0.113.5`). 데이터베이스 규칙과 병합 적용되며 화면에 읽기 전용으로 표시 |
| `AGENT2API_IP_WHITELIST_DISABLE` | `1` / `true` / `on`으로 설정하면 전역 IP 화이트리스트를 임시 우회(오잠금 긴급 해제용, 복구 후 제거하고 재시작) |
| `AGENT2API_PANEL_ENTRY` | 관리 패널 로그인 안전 입구 경로 지정(6~64자 영문/숫자/`-`/`_`, 예: `my-panel-8a3f`). 설정 시 `/<입구>`를 거치지 않은 패널·로그인 요청에 404 반환, 화면에는 읽기 전용으로 표시 |
| `AGENT2API_PANEL_ENTRY_DISABLE` | `1` / `true` / `on`으로 설정하면 로그인 안전 입구 검사를 임시 우회(입구 분실 시 긴급 해제용, 복구 후 제거하고 재시작) |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | 관리자 로그인 활성 시 무제한 API 키의 일반 관리 API 접근 허용 여부를 재정의(`1`/`true`/`0`/`false`). 미설정 시 패널 설정을 따름(기본 꺼짐). 고위험 보안 설정은 항상 관리자 세션이 필수 |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | 추론 요청 본문의 최대 크기(바이트 단위 양의 정수, 기본값은 무제한). 초과하면 HTTP 413을 반환합니다. |
| `AGENT2API_PANEL_PORT` | 패널을 별도 포트로 분리: 관리 플레인이 그 포트에서 수신하고 주 포트는 `/v1/*` 만 제공 |
| `AGENT2API_ALLOW_NO_KEY` | `1`이면 fail-closed 해제(순수 내부망 한정) |
| `AGENT2API_LOG_FILE` | 로그 파일 경로, 기본 `{데이터 디렉터리}/logs/server.log` |
| `AGENT2API_VERBOSE` | `1`이면 debug 로그 활성화 |
| `AGENT2API_BUN_PATH` | 서드파티 호환 스크립트 플러그인용 로컬 Bun 실행 파일 절대 경로(1.2.0 이상). UI 설정보다 우선 |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Antigravity `agy acp` 유휴 프로세스 풀 상한(기본 `4`, 범위 0~64; `0`이면 사용 후 즉시 종료) |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Antigravity `agy acp` 유휴 프로세스 타임아웃 회수 시간(초, 기본 `180`, 범위 10~3600) |
| `AGENT2API_SAFEGUARDS_ENABLED` | Claude Code Auto 모드 서버 측 안전 검사 사용: 기본 `0`(꺼짐), `1`로 켜기(패널 「설정 → 게이트웨이 → Claude Code Auto 모드 안전 검사」에 저장된 설정이 환경 변수보다 우선) |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Claude Code Auto 모드 안전 검토 모델(게이트웨이에서 활성화된 임의의 모델, 별칭 또는 라우트 그룹 지정, 경량 모델 권장; 패널 설정 우선) |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Claude Code Auto 모드 단일 안전 검토 시간 초과(초, 기본 `20`, 범위 5~120; 패널 설정 우선) |

**HTTPS**

- 활성화하면 기존 포트는 HTTPS만 허용합니다. HTTP 연결은 리디렉션 없이 끊어집니다. 브라우저 북마크, AI 클라이언트와 모바일 앱의 주소를 `http://`에서 `https://`로 변경하세요. 로컬 Agent가 `https://127.0.0.1`을 사용하려면 클라이언트가 인증서를 신뢰해야 하며 인증서에 해당 IP가 포함되어야 합니다.
- 서버가 30초마다 파일을 확인합니다. Unix에서는 `SIGHUP`으로 즉시 확인할 수 있습니다. 인증서와 개인 키가 일치할 때만 새 연결에 적용합니다. 갱신에 실패하면 이전 인증서를 유지하고 재시도하며 기존 연결은 끊기지 않습니다. Docker에서는 갱신 중 교체된 파일을 인식하도록 인증서 디렉터리 전체를 읽기 전용으로 마운트하세요(예: `./certs:/tls:ro`).
- Linux에서 `install.sh`는 기본적으로 현재 로그인한 계정으로 systemd 서비스를 실행합니다. 해당 계정이 Certbot의 `/etc/letsencrypt/live` 또는 `archive` 디렉터리를 읽을 수 없다면 갱신할 때마다 인증서 체인과 개인 키를 서비스가 읽을 수 있는 전용 디렉터리(예: `/etc/agent2api/tls`)에 배포하고 개인 키 읽기 권한을 제한하세요. HTTPS가 활성화된 경우에만 `SIGHUP`을 처리합니다. HTTP 모드에서 이 신호를 보내면 기본적으로 프로세스가 종료됩니다.

Linux 에서는 `/etc/agent2api/agent2api.env` 에, Windows 에서는 서비스 레지스트리 키 `HKLM\SYSTEM\CurrentControlSet\Services\Agent2API\Environment` 에 적습니다(`install-service.ps1` 이 기본 항목을 기록하며, 다시 실행할 때는 기존 설정을 유지하고 매개변수로 명시한 항목만 변경합니다).

> **계정은 미리 설정할 수 없습니다**: 계정에는 QR 스캔 / SMS 코드 / 자격 증명 붙여넣기가 필요하고 이는 업스트림 프로토콜이 정하는 부분이라 우회할 수 없습니다. 대량 배포에서는 이미 설정한 **데이터 디렉터리를 통째로 복사**하세요(SQLite 데이터베이스와 `account.key` 가 같은 디렉터리에 있어 계정도 함께 옮겨집니다).

**Trae 응답 완전성 검사(데스크톱 / 서버 / Docker)**: 기본적으로 켜져 있습니다. 호환성으로 인한 오탐을 조사할 때만 게이트웨이 프로세스 환경에 `AGENT2API_TRAE_NO_REQUIRE_TERMINAL=1`을 설정하고(`true` / `yes` / `on`도 허용), 게이트웨이를 재시작해 플러그인이 새 환경을 상속하게 하세요. 끄면 업스트림의 완료 신호가 없는 불완전한 응답을 다시 성공으로 처리할 수 있습니다. 변수를 제거하고 재시작하면 검사가 복원됩니다. 이 설정은 해당 수정이 포함된 제공자 플러그인이 필요합니다.

## Docker

이미지 태그: `latest`는 최신 정식 버전을, `beta`는 최신 beta 사전 출시 버전을 따릅니다. `3.3.0-beta.3` 같은 전체 버전 번호로 버전을 고정할 수도 있습니다. beta를 사용하려면 아래 명령이나 Compose 설정의 `aimodcc/agent2api:latest`를 `aimodcc/agent2api:beta`로 바꾸고, 업데이트할 때 `docker compose pull && docker compose up -d`를 실행하세요. beta 출시 시 `latest`는 변경되지 않으며, 수동 개발 빌드는 `dev`만 업데이트합니다. 동일한 이미지가 GitHub Container Registry에도 게시됩니다. 이미지 이름을 `ghcr.io/aimod-cc/agent2api`로 바꾸면 됩니다(태그 규칙은 동일합니다).

```bash
docker run -d --name agent2api --restart unless-stopped \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

브라우저에서 `http://<호스트>:3065`를 열면 첫 방문 시 **관리자 계정 등록**으로 안내합니다. 로그인 후 "게이트웨이 키" 페이지에서 클라이언트용 API 키를 만들면 됩니다 — `http://<호스트>:3065/v1`이 OpenAI 호환 엔드포인트이며, 키를 만들기 전에는 전달을 거부합니다. 모든 상태(SQLite 데이터베이스 / 설정 / 로그)는 `./data` 볼륨 하나에 저장됩니다.

compose 사용자용(amd64 / arm64 이미지 모두 제공):

```yaml
services:
  agent2api:
    image: aimodcc/agent2api:latest
    container_name: agent2api
    restart: unless-stopped
    ports:
      - "3065:3065"
    volumes:
      - ./data:/data
```

환경 변수(모두 선택 사항):

| 변수 | 설명 |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | 관리자 계정과 비밀번호 사전 설정(비밀번호는 평문으로 입력, 시작 시 자동 해시). 미설정 시 패널에서 등록 |
| `AGENT2API_PANEL_PORT` | 패널을 별도 포트로 분리: 설정하면 패널(UI + `/api/*`)이 해당 포트만 수신하고, 공개 측에는 메인 포트만 매핑해 관리 표면을 내부에 둘 수 있습니다(패널 포트는 루프백에 바인딩. `127.0.0.1:3066:3066`처럼 기재) |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | 수신 주소(기본 `0.0.0.0`) / 포트(기본 `3065`) |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | PEM 인증서 체인과 암호화되지 않은 개인 키 경로입니다. 둘 다 설정하면 기존 포트에서 게이트웨이와 패널이 HTTPS를 사용합니다. 둘 다 비어 있으면 HTTP를 유지합니다. 하나만 설정하거나 파일 로드에 실패하면 시작하지 않습니다. |
| `AGENT2API_TRUSTED_PROXIES` | 신뢰할 리버스 프록시 IP/CIDR 허용 목록(쉼표 구분, 예: Docker 기본 브리지 `172.17.0.1/32` 또는 내부 대역 `172.16.0.0/12`). 비워 두면 전달 헤더를 신뢰하지 않으며, 직접 연결 주소가 일치할 때만 `X-Forwarded-For`를 오른쪽부터 해석해 실제 클라이언트 IP를 기록. Nginx 등 프록시 뒤에서는 로그인 무차별 대입 차단으로 브리지 IP가 일괄 차단되는 것을 막기 위해 반드시 설정 권장 |
| `AGENT2API_IP_WHITELIST` | 전역 IP 화이트리스트 읽기 전용 보충 규칙(쉼표 구분 IP/CIDR, 예: `10.0.0.0/8,203.0.113.5`). 데이터베이스 규칙과 병합 적용되며 화면에 읽기 전용으로 표시 |
| `AGENT2API_IP_WHITELIST_DISABLE` | `1` / `true` / `on`으로 설정하면 전역 IP 화이트리스트를 임시 우회(오잠금 긴급 해제용, 복구 후 제거하고 재시작) |
| `AGENT2API_PANEL_ENTRY` | 관리 패널 로그인 안전 입구 경로 지정(6~64자 영문/숫자/`-`/`_`, 예: `my-panel-8a3f`). 설정 시 `/<입구>`를 거치지 않은 패널·로그인 요청에 404 반환, 화면에는 읽기 전용으로 표시 |
| `AGENT2API_PANEL_ENTRY_DISABLE` | `1` / `true` / `on`으로 설정하면 로그인 안전 입구 검사를 임시 우회(입구 분실 시 긴급 해제용, 복구 후 제거하고 재시작) |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | 관리자 로그인 활성 시 무제한 API 키의 일반 관리 API 접근 허용 여부를 재정의(`1`/`true`/`0`/`false`). 미설정 시 패널 설정을 따름(기본 꺼짐). 고위험 보안 설정은 항상 관리자 세션이 필수 |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | 추론 요청 본문의 최대 크기(바이트 단위 양의 정수, 기본값은 무제한). 초과하면 HTTP 413을 반환합니다. |
| `AGENT2API_ALLOW_NO_KEY` | `1`이면 fail-closed 해제(키 미설정이어도 `/v1` 허용, 순수 내부망 한정) |
| `AGENT2API_CAPTCHA_ENABLED` | 로그인 페이지 사람 확인 위젯: 기본 `1`(켜짐), `0`은 끔 |
| `TZ` | 컨테이너 프로세스 시간대(기본 `Asia/Shanghai`). 보고서/요청 로그의 일자 구분, 계정 예열, 크레딧 일일 보고, Key 사용량·속도 제한 기간, 로그 보존 일자 처리가 모두 이를 따릅니다. 중국 외 지역은 `UTC` 등을 명시하세요. 변경 시 이들 일자 경계가 이동합니다(업그레이드 시 동작 변경) |
| `AGENT2API_SELF_UPDATE` | 컨테이너 안의 업데이트 창구: 기본 `1`(켜짐. 패널에서 "다운로드 후 업데이트" 가능). `0`이면 꺼지고 수동 업그레이드만 가능 |
| `AGENT2API_IMAGE_CACHE_MB` | 생성 이미지의 다운로드 메모리 캐시 상한(MiB, 기본 `128`, 범위 8~4096). 잘못된 값 / 범위 밖은 기본값으로 폴백 |
| `AGENT2API_IMAGE_COMPRESS_CACHE_MB` | 세션 이미지 압축 결과의 메모리 캐시 상한(MiB, 기본 `128`, 범위 8~4096, 기준 동일) |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Antigravity `agy acp` 유휴 프로세스 풀 상한(기본 `4`, 범위 0~64; `0`이면 사용 후 즉시 종료) |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Antigravity `agy acp` 유휴 프로세스 타임아웃 회수 시간(초, 기본 `180`, 범위 10~3600) |
| `AGENT2API_SAFEGUARDS_ENABLED` | Claude Code Auto 모드 서버 측 안전 검사 사용: 기본 `0`(꺼짐), `1`로 켜기(패널 「설정 → 게이트웨이 → Claude Code Auto 모드 안전 검사」에 저장된 설정이 환경 변수보다 우선) |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Claude Code Auto 모드 안전 검토 모델(게이트웨이에서 활성화된 임의의 모델, 별칭 또는 라우트 그룹 지정, 경량 모델 권장; 패널 설정 우선) |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Claude Code Auto 모드 단일 안전 검토 시간 초과(초, 기본 `20`, 범위 5~120; 패널 설정 우선) |

소프트웨어와 플러그인의 버전 확인 및 설치 파일 다운로드는 [Agent2API 공식 웹사이트](https://agent2api.dev/downloads)만 사용합니다. 사용자 지정 업데이트 소스와 GitHub 가속 소스는 더 이상 지원하지 않으며 GitHub 토큰도 필요하지 않습니다. 공식 웹사이트 연결에 사용할 프록시는 업데이트 설정에서 선택할 수 있습니다.

소스에서 빌드하려면: 이 저장소를 클론한 뒤 `docker compose up -d --build`(이미지에는 게이트웨이와 패널만 들어가며 Rust 도구 체인은 포함되지 않습니다).

### 메모리 사용량

이미지 안의 게이트웨이(Linux 대상)에는 jemalloc 할당자가 내장되어 있습니다. 장시간 실행과 다계정 동시 포워딩에서 시스템 기본 할당자보다 메모리 단편화가 덜 생기고 RSS도 천천히 늘어나는 일이 줄어듭니다 —— 소형 메모리 머신이 가장 자주 눌리거나 OOM 으로 죽는 지점이 바로 여기입니다.

소형 머신에서는 컨테이너에 메모리 상한을 두는 것을 권합니다. 초과하면 커널이 프로세스를 종료하고 `restart: unless-stopped` 가 다시 띄웁니다. 호스트(또는 같은 머신의 다른 서비스)를 끌어내리는 대신 "한 번 재시작"으로 끝납니다.

```bash
# docker run
docker run -d --name agent2api --restart unless-stopped --memory=1g \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

compose 사용자는 서비스에 `mem_limit: 1g` 한 줄을 추가하세요(`docker-compose.yml` 에 주석 예시가 있습니다). swarm 또는 `docker compose --compatibility` 에서는 `deploy.resources.limits.memory` 를 씁니다. 1g 는 출발점일 뿐이며 실제 동시 처리량에 맞춰 조정하세요.

메모리에 상주하는 두 이미지 캐시 상한은 모두 환경 변수로 줄일 수 있습니다(기본 각 `128` MiB): `AGENT2API_IMAGE_CACHE_MB`(생성 이미지 다운로드 캐시), `AGENT2API_IMAGE_COMPRESS_CACHE_MB`(세션 이미지 압축 결과 캐시). 잘못된 값이나 범위 밖 값은 기본값으로 폴백하며 서비스 시작을 막지 않습니다.

`MALLOC_ARENA_MAX=2` 같은 glibc 할당자 튜닝은 **jemalloc 을 내장하지 않은 형태**(구버전 이미지, 직접 빌드한 서버, 데스크톱)에만 의미가 있습니다. 이 이미지에는 설정할 필요가 없습니다.

**웹 패널 기능 차이**( 이 PC에 데스크톱 클라이언트가 없음에서 비롯됩니다): 웹 로그인(WorkBuddy / Qoder / Cline), SMS 인증 코드, 자격 증명 붙여넣기는 완전히 사용 가능합니다. 이 PC 콜백이 필요한 웹 로그인(AutoClaw / CatPaw / Accio / CodeArts / Trae)과 "이 PC 로그인 상태 가져오기"는 사용할 수 없으니 자격 증명 붙여넣기를 쓰세요. 데스크톱에서 "웹 관리 패널도 공개"를 켠 뒤 브라우저로 열어도 같은 차이가 적용됩니다 —— 동일한 화면, 동일한 판정입니다.

### 컨테이너 내 업데이트(선택)

패널의 소프트웨어 업데이트 페이지에서 컨테이너 내부 업데이트를 적용할 수 있습니다. 공식 웹사이트에서 `agent2api-server-linux-<arch>.tar.gz`를 받아 웹사이트에 게시된 SHA-256을 확인한 뒤 실행 파일과 `ui/`를 교체합니다. 이후 프로세스가 정상 종료되면 `restart` 정책이 같은 컨테이너를 다시 실행합니다. `AGENT2API_SELF_UPDATE`로 제어하며(Dockerfile 기본값 `1`), `0`이면 수동 업그레이드만 사용합니다.

같은 `agent2api-server-linux-<arch>.tar.gz` 는 [Linux 서버](#linux-systemd) 의 설치 패키지이기도 합니다: 안의 `agent2api-server` 와 `ui/` 가 이 업데이트 경로가 이름으로 가져가는 항목이고, `install.sh` / `agent2api.service` / `agent2api.env.example` 도 함께 들어 있습니다. 업데이트 경로는 앞의 두 항목만 읽고 나머지는 버리므로(`selfupdate::extract_bundle` 참고), 하나의 산출물이 두 용도를 겸합니다 —— 컨테이너에서는 풀어서 교체, 베어메탈에서는 풀어서 `install.sh` 실행.

주의할 점: 컨테이너 내 업데이트 후에는 이미지 태그와 **실제 실행 중인 버전이 어긋납니다**(`docker inspect`에는 여전히 이전 태그가 표시됩니다). `docker compose pull && up -d`로 컨테이너를 재생성하면 이미지에 포함된 버전으로 되돌아갑니다. 버전을 고정하려면 이 진입점을 켜지 마세요.

## 확인과 클라이언트 연결

게이트웨이가 뜨면 curl로 연결을 확인합니다(`model`에는 `GET /v1/models`에 실제로 있는 이름을 넣으세요):

```bash
curl http://127.0.0.1:3065/health
curl http://127.0.0.1:3065/v1/models

curl http://127.0.0.1:3065/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"你好"}],"stream":true}'
```

클라이언트 연동 예시(Python SDK):

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:3065/v1", api_key="sk-local")
resp = client.chat.completions.create(
    model="deepseek-v4.1-flash",     # 목록에 있는 아무 프로바이더의 모델 — GET /v1/models 참고
    messages=[{"role": "user", "content": "你好"}],
)
print(resp.choices[0].message.content)
```

**브라우저에서 도는 페이지**(자체 제작 Web UI 등)가 `fetch`로 바로 붙으면 교차 출처 프리플라이트에 거부됩니다 — 게이트웨이는 기본적으로 CORS에 응답하지 않아 프리플라이트가 API 키 검사에 걸려 401이 됩니다. 해법: ① 설정의 "보안 → 게이트웨이 교차 출처 접근"을 켜기(출처 `*`. 어떤 웹 페이지든 이 PC 게이트웨이를 두드릴 수 있으므로 "게이트웨이 키"도 함께 설정하세요); ② 페이지를 게이트웨이와 동일 출처로 — 로컬 정적 서버가 페이지를 제공하고 `/v1`을 `127.0.0.1:3065`로 리버스 프록시.

<a id="lan-접근"></a>

## 네트워크 접근

데스크톱 앱은 기본적으로 `127.0.0.1`에서만 수신합니다. "설정 → 게이트웨이 → 네트워크 접근"에서 "다른 기기의 게이트웨이 접근 허용"을 켜면 모든 IPv4 인터페이스(`0.0.0.0`)에서 수신합니다. **LAN으로 접근을 제한하는 기능도, 인터넷에 자동 공개하는 기능도 아닙니다**. 실제 접근 범위는 라우팅, 포트 전달, 방화벽 설정에 따라 달라집니다. 화면에는 이 기기의 API 주소와 웹 관리 주소를 따로 표시합니다. 접속하는 기기에서 연결할 수 있는 주소를 사용하세요. 표시된 주소가 인터넷 접근을 보장하지는 않습니다. 먼저 패널 관리자를 등록해야 합니다. 관리 API에는 관리자 세션 또는 게이트웨이 키가, API 호출에는 활성화된 게이트웨이 키가 필요합니다. 키가 없으면 기본 키를 자동으로 생성합니다. 웹 관리 패널은 기본적으로 꺼져 있습니다. 어느 스위치든 변경 후 앱을 다시 시작해야 합니다.

데스크톱 설치 패키지에는 웹 패널의 `ui/` 리소스가 포함되어 있습니다. "웹 관리 패널도 공개"를 켜면 게이트웨이에 연결할 수 있는 기기의 브라우저에서 로그인하여 관리할 수 있습니다. 접근 범위는 게이트웨이와 같습니다. 끄면 웹 화면 제공만 중단되며 API 전달과 로컬 데스크톱 관리에는 영향이 없습니다. **데스크톱 창은 독립된 로컬 세션을 사용하므로 별도의 웹 로그인이 필요 없습니다**. 브라우저에서 패널에 접근할 때는 관리자 로그인이 필요합니다.

### 리버스 프록시(Nginx)

Nginx 뒤에서 패널이나 게이트웨이를 공개할 때는 `proxy_read_timeout`을 늘리는 것 외에 아래 사항도 함께 확인하세요:

- **패널 실시간 푸시(`/api/panel/events`)에서 버퍼링과 gzip 압축 끄기**: 서버는 15초마다 하트비트를 보내고 `X-Accel-Buffering: no` 및 `Cache-Control: no-cache, no-store, no-transform` 헤더를 반환하지만, Nginx에 `gzip on`이 켜져 있거나 앞단 CDN/프록시가 응답을 버퍼링·압축하면 작은 SSE 청크가 버퍼에 쌓여 프런트엔드가 타임아웃으로 재연결을 반복할 수 있습니다.
- **`/health`를 그대로 전달하기**: 웹 패널은 `/health`의 JSON 상태를 주기적으로 확인합니다. 프록시가 `/health`를 차단·변조하거나 전달하지 않으면 상단에 서버 연결 끊김 배너가 반복해서 표시됩니다. 포트 분리 배포(`AGENT2API_PANEL_PORT` 설정)에서도 패널 포트가 `/health`를 제공합니다(`3.6.3` 이하 버전은 패널 포트에 `/health`가 마운트되지 않았으므로 구버전에서는 패널 리버스 프록시에서 `location = /health`만 게이트웨이 포트로 전달해야 합니다).
- **실제 클라이언트 IP 전달(리버스 프록시 환경에서 필수)**: 헤더 스푸핑을 막기 위해 기본값은 직접 TCP 연결 주소만 사용합니다. 한편 패널의 로그인 연속 실패 자동 차단은 기본 활성화되어 있으며 루프백(`127.0.0.1` / `::1`)만 예외 처리됩니다. **Docker 브리지 네트워크 + Nginx** 구성에서 허용 목록을 비워 두면 모든 방문자 트래픽이 브리지 주소(예: `172.17.0.1`)로 집계되어, 연속 실패 차단이 발동할 때 관리자를 포함한 모든 프록시 경유 접속이 함께 막힙니다. 게이트웨이 프로세스에 `AGENT2API_TRUSTED_PROXIES`를 지정하고(동일 호스트는 `127.0.0.1/32`, Docker 기본 브리지는 `172.17.0.1/32`, 사용자 지정 컨테이너 네트워크는 실제 프록시 IP/CIDR. 다중 프록시는 허용 목록 기준으로 오른쪽부터 벗겨 내며 `X-Real-IP`만 단독 사용하지 않습니다), Nginx에서 `X-Forwarded-For`를 전달하도록 설정하세요. 직접 통제하는 프록시 주소만 추가하고 `0.0.0.0/0`은 입력하지 마세요.

참고 설정:

```nginx
location / {
    proxy_pass http://127.0.0.1:3065;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $http_connection;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
}

# 패널 SSE 실시간 스트림: 하트비트 지연을 막기 위해 버퍼링과 gzip 비활성화
location = /api/panel/events {
    proxy_pass http://127.0.0.1:3065;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off;
    proxy_cache off;
    gzip off;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
}
```

> Nginx 앞단에 CDN, WAF 또는 다른 리버스 프록시가 있다면 그 계층에서도 `/api/panel/events`(및 `/v1/` 스트리밍 경로)의 버퍼링과 압축을 꺼야 합니다.
>
> **Docker 브리지 IP가 이미 차단된 경우 복구 방법**
>
> 1. **권장(DB 수정 불필요)**: 위 안내대로 컨테이너에 `AGENT2API_TRUSTED_PROXIES`(예: `172.17.0.1/32`)를 추가하고 Nginx의 `X-Forwarded-For` 전달을 확인한 뒤 재시작하세요. 게이트웨이가 실제 방문자 IP를 인식하므로 즉시 로그인할 수 있으며, 「설정 → 보안 → IP 블랙리스트 및 무차별 대입 차단」에서 기존 브리지 IP를 수동 해제하면 됩니다.
> 2. **긴급 블랙리스트 초기화**: IP 블랙리스트는 `agent2api.db`의 `kv` 테이블(`panelIpBlacklist` 키)에 영구 저장되므로 단순 재시작으로는 풀리지 않습니다. 프록시 설정을 바로 바꾸기 어렵다면 컨테이너/서비스를 중지하고 해당 항목을 삭제한 뒤 다시 시작하세요(계정, 게이트웨이 키, 로그에는 영향이 없습니다):
>
>    ```bash
>    docker compose stop
>    sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpBlacklist';"
>    docker compose start
>    ```
>
>    긴급 해제 후에도 재차단 방지를 위해 가급적 빨리 `AGENT2API_TRUSTED_PROXIES`를 설정하세요.
>
> **전역 IP 화이트리스트에 의해 잘못 잠긴 경우 복구 방법**
>
> 1. **권장(임시 우회)**: 서비스 또는 컨테이너에 `AGENT2API_IP_WHITELIST_DISABLE=1`을 추가하고 재시작하면 화이트리스트 검사를 임시로 건너뜁니다. 로그인하여 「설정 → 보안 → 전역 IP 화이트리스트」에서 규칙을 수정하거나 비활성화한 뒤, 해당 변수를 제거하고 다시 재시작하세요.
> 2. **데이터베이스 초기화**: 화이트리스트는 `agent2api.db`의 `kv` 테이블(`panelIpWhitelist` 키)에 저장됩니다. 서비스/컨테이너를 중지하고 `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpWhitelist';"` 실행 후 다시 시작하세요(계정, 게이트웨이 키, 로그에는 영향이 없습니다).
>
> **로그인 안전 입구를 잊어버린 경우 복구 방법**
>
> 1. **권장(임시 우회)**: 서비스 또는 컨테이너에 `AGENT2API_PANEL_ENTRY_DISABLE=1`을 추가하고 재시작하면 안전 입구 검사를 임시로 건너뜁니다. 로그인 후 「설정 → 보안 → 관리 패널 안전 입구」에서 확인·수정하거나 비활성화한 뒤, 해당 변수를 제거하고 다시 재시작하세요.
> 2. **데이터베이스 초기화**: 안전 입구는 `agent2api.db`의 `kv` 테이블(`panelSafeEntry` 키)에 저장됩니다. 서비스/컨테이너를 중지하고 `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelSafeEntry';"` 실행 후 다시 시작하세요(계정, 게이트웨이 키, 로그에는 영향이 없습니다).

## 모바일

모바일은 세 가지 형태가 있습니다. 필요에 따라 고르세요:

| 형태 | 설치 방법 | 적합한 용도 |
| --- | --- | --- |
| **브라우저 / PWA** | 휴대폰 브라우저에서 `/m` 열기, "홈 화면에 추가" 가능 | 잠깐 보기, 아무것도 설치하지 않기, iPhone이라면 이게 가장 간편 |
| **Android APK** | [공식 다운로드](https://agent2api.dev/downloads) 또는 Release에서 `Agent2API-<버전>.apk` 설치 | 아이콘, 전체 화면, 여러 서버 관리 |
| **iOS IPA** | [공식 다운로드](https://agent2api.dev/downloads) 또는 Release에서 `Agent2API-<버전>.ipa` 설치(미서명, 직접 재서명 필요) | 아이콘, 전체 화면 |

셋 다 같은 UI 코드입니다. 차이는 "누가 페이지를 제공하는가"입니다: PWA는 게이트웨이가 제공하므로("웹 관리 패널도 공개"가 필수) `/m`이 게이트웨이에서 나오고, APK / IPA는 UI를 패키지에 넣으므로(오프라인에서도 UI가 뜨고 그 스위치가 필요 없음) 동작이 다릅니다.

### 사전 조건 (형태별)

**데스크톱(Windows / macOS / Linux)**: 먼저 네트워크 접근을 켜세요. 브라우저 / PWA는 웹 관리 패널도 켜야 합니다.

1. "설정 → 게이트웨이 → 네트워크 접근 → 다른 기기의 게이트웨이 접근 허용" — 다른 기기의 연결을 허용하며 실제 범위는 네트워크와 방화벽에 따라 달라집니다. 먼저 패널 관리자를 등록해야 하고, 활성화된 게이트웨이 키가 없으면 기본 키를 자동으로 생성합니다.
2. "설정 → 게이트웨이 → 네트워크 접근 → 웹 관리 패널도 공개" — `ui/` 정적 폴더를 제공합니다. **브라우저 / PWA 형태에는 필수** (`/m`은 게이트웨이가 제공하므로 이 스위치가 꺼져 있으면 404). **APK / IPA에는 필요 없음** (UI는 패키지 안에 있음). 다만 1번 스위치는 필요합니다 — 그렇지 않으면 게이트웨이가 `127.0.0.1`만 수신해 휴대폰에서 접근할 수 없습니다.

둘 다 재시작 후 적용됩니다.

**서버 / Docker**: 추가 스위치가 필요 없습니다 — 두 형태 모두 기본적으로 모든 어댑터에서 수신하고 `ui/`를 제공합니다 (Dockerfile에 `AGENT2API_UI_DIR=/app/ui`가 고정되어 있습니다). 컨테이너 또는 서비스 포트가 LAN에서 접근 가능하면 됩니다. `AGENT2API_HOST=127.0.0.1`을 직접 설정했다면 `0.0.0.0`으로 바꾸세요. `AGENT2API_UI_DIR`이 존재하지 않는 디렉터리를 가리키면 패널은 404가 되지만 API는 계속 동작합니다.

### 휴대폰에서 열기 (브라우저 / PWA)

`http://<게이트웨이가 실행되는 기기의 LAN IP>:3065/m`

데스크톱에서는 위 설정 화면에 표시되는 주소(예: `192.168.1.23`)의 끝 `/v1`을 `/m`으로 바꿉니다. Docker / 서버는 호스트의 LAN IP와 매핑된 포트를 사용합니다.

처음 방문하면 로그인 페이지로 이동하며, 패널 관리자로 로그인하면 자동으로 모바일 UI로 돌아옵니다. 관리자가 아직 없으면 로그인 페이지에서 생성을 요청합니다.

### APK 설치 (Android)

처음 실행하면 "서버" 화면이 나옵니다. 단계는 세 가지입니다:

1. "추가"를 눌러 게이트웨이의 `IP 또는 도메인:포트`를 입력합니다 (예: `192.168.1.23:3065`). 프로토콜은 `http://` 또는 `https://`를 쓸 수 있으며(생략 시 http), 포트를 생략하면 http는 3065, https는 표준 443이 됩니다;
2. "연결 후 저장"을 누릅니다 — 먼저 연결을 확인하므로 주소 오류나 네트워크 접근 미설정을 그 자리에서 알 수 있습니다;
3. 로그인 페이지가 뜹니다. 이 게이트웨이의 관리자 계정과 비밀번호를 입력합니다 (관리자가 없으면 "관리자 계정 만들기"가 됩니다).

**여러 서버**: "추가"를 한 번 더 누르면 됩니다. 로그인 상태는 서버마다 따로 저장되므로 전환해도 재로그인이 필요 없고, 돌아와도 마찬가지입니다. 진입점은 "설정 → 서버"이며 목록의 행을 누르면 전환됩니다. **로그인 페이지 하단에도 "다른 서버로 전환"** 이 있어, 로그아웃(또는 세션 만료) 후 목록에 가기 위해 다시 로그인할 필요가 없습니다.

**APK의 알려진 제한**:

- 프로토콜을 쓰지 않으면 `http://` LAN 주소에 평문으로 접속합니다. 위험은 "같은 LAN에서 도청 가능"이며, 게이트웨이 자체는 관리자 로그인을 요구합니다. 없애려면 게이트웨이에 TLS를 설정하고(기본 제공 HTTPS, 리버스 프록시 또는 터널 사용 가능) App에 `https://` 주소를 입력하세요 — 프로토콜은 입력한 그대로 유지되며, 인증서가 유효하지 않으면 연결 확인이 바로 실패합니다.
- UI는 APK 버전을 따르며 게이트웨이 업그레이드를 따라가지 않습니다. 게이트웨이 업그레이드로 새 화면이 생겼다면 그걸 보려면 새 APK가 필요합니다 (데이터 변화는 영향 없음).

### IPA 설치 (iOS)

Release의 `Agent2API-<버전>.ipa`는 **기본이 미서명 패키지**입니다 — Apple은 개발자가 설치 가능한 앱을 자유롭게 배포하는 것을 허용하지 않으므로, 미서명 패키지는 자신의 Apple ID로 한 번 재서명해야 합니다. 세 가지 경로가 있습니다:

| 방법 | 필요한 것 | 유효 기간 |
| --- | --- | --- |
| **AltStore / SideStore / Sideloadly** | PC(최초 1회) + 무료 Apple ID | 7일, 이후 재서명 |
| **Apple Developer Program** | 연 $99, 자체 인증서와 프로비저닝 프로파일 | 1년 |
| **App Store / TestFlight** | 연 $99 + 심사 | 장기 |

사이드로드 방법: `.ipa`를 AltStore(또는 SideStore)에 끌어다 놓고 Apple ID로 재서명한 뒤 설치합니다. 무료 계정 제한은 "동시에 3개 앱", "7일마다 재서명"입니다.

**iPhone에서 게이트웨이를 잠깐 보는 것뿐이라면 Safari로 `/m`을 열고 "홈 화면에 추가"만 하면 충분**합니다 — IPA를 설치할 필요도, 재서명할 필요도 없습니다.

**IPA의 알려진 제한**:

- **앱 내 업데이트는 다운로드 안내로 연결**: iOS는 앱이 실행 코드를 직접 내려받아 설치하는 것을 허용하지 않으므로, 설정의 "업데이트 확인"에서는 "IPA 다운로드"(공식 CDN에서 `.ipa`를 받아 AltStore / SideStore 또는 자체 인증서로 재서명) 및 공식 다운로드 페이지 링크를 제공합니다(Android처럼 앱 내부에서 바로 설치하지 않음). PWA 형태는 Service Worker로 갱신되므로 새로고침하면 됩니다.
- 평문 `http://` 게이트웨이: `Info.plist`에서 ATS 평문 제한을 풀고 로컬 네트워크 용도도 선언해 두었습니다. 첫 연결 시 "로컬 네트워크 접근 허용" 대화상자가 뜨면 반드시 허용해야 합니다 — 거부하면 모든 요청이 아무 설명 없이 실패합니다.
- 나머지는 APK와 같습니다: UI는 패키지 버전을 따르고 기본 프로토콜은 http입니다.

### 홈 화면에 추가 (브라우저 / PWA)

선택 — 주소 표시줄 없는 전체 화면이 됩니다. 모바일 UI의 "설정 → 앱으로 설치"에 바로 진입점이 있습니다:

- **Android / Chrome**: 설정 페이지에서 "홈 화면에 추가"를 탭하면 시스템 설치 대화상자가 열립니다. 메뉴 → "홈 화면에 추가" / "앱 설치"로도 가능합니다
- **iOS / Safari**: Safari에는 설치 API가 없어 설정 페이지에 절차를 적어 두었습니다 — 공유 → "홈 화면에 추가"

홈 화면 아이콘으로 열면 모바일 홈 페이지로 바로 이동합니다. 이미 독립 창에서 실행 중이면 설정 페이지에 "설치됨"이 표시됩니다.

새 버전이 있으면 화면 하단에 "재시작 후 업데이트" 바가 뜹니다. 게이트웨이 업그레이드 후 새 UI는 이미 내려받아져 있고, 한 번 누르면 전환됩니다(무시해도 현재 사용에는 영향이 없고 다음 실행 시 적용됩니다).

> **네이티브 앱 / 스토어 패키지가 없는 이유**: 모바일 UI는 항상 **다른 기기에서 실행되는 게이트웨이**에 연결합니다 (게이트웨이는 그 기기의 클라이언트 로그인을 읽고 설정 파일을 써야 하므로 휴대폰에서는 실행할 수 없습니다). 본질은 "HTTP 서비스에 대한 원격 접근"이며 브라우저가 가장 적합한 매체입니다 — 동일 출처 인증, 설치 불필요, 게이트웨이와 함께 업그레이드됩니다. PWA 형태는 전체 화면과 홈 화면 아이콘을 추가로 제공해 네이티브 앱과 같은 사용감을 줍니다.
>
> **Service Worker(오프라인 셸)는 `https` 또는 `localhost`에서만 동작합니다**: LAN 접근은 `http://<IP>`이므로 브라우저가 SW를 제공하지 않아 오프라인일 때 모바일 UI를 열 수 없습니다. 이는 브라우저의 보안 제한이며 기능 부재가 아닙니다 — 정상 사용 시 게이트웨이가 온라인이므로 영향이 없습니다.

### 할 수 있는 일 / 없는 일

| 가능 | 불가 (데스크톱 앱 사용) |
| --- | --- |
| 리포트, 계정 상태, 잔액, 요청 로그, 실행 로그 조회 | 계정 추가 (QR / 토큰 붙여넣기 / 로그인 상태 가져오기) |
| 계정 활성화/비활성화, 자격 증명 갱신, 삭제 | 계정의 자격 증명, 프록시, 속도 제한 규칙 편집 |
| 원탭 체크인, 체크인 기록 조회 | 신규 혜택과 플랜 개별 수령 |
| 모델 활성화/비활성화, 제공자별 필터 | 모델 매핑, 추론 수준, 기능 플래그 편집 |
| 게이트웨이 키 복사, 키 활성화/비활성화 | 키 생성, 제공자/모델 허용 목록 설정 |
| 수동 HTTP / SOCKS5 프록시 추가·편집·삭제, EasyClash 엔드포인트 동기화, 활성화/비활성화 및 연결 테스트 | — (프록시 구독과 내장 커널은 제공 종료) |
| 예약 작업 활성화/비활성화, 간격 변경 | 포트, 라우팅, 재시도, 타임아웃, 데이터 보존 변경 |
| 어시스턴트 빠른 조회 (잔액 / 중복 모델 / 오늘 사용량 / 속도 제한 계정) | 어시스턴트 자유 대화와 도구 호출 |
| Agent 테이크오버 상태 확인, 복원 | 클라이언트 설정 변경 (휴대폰은 로컬 파일을 읽을 수 없음) |

데스크톱 사이드바 하단에 "휴대폰에서 열기" 항목이 있으며 같은 페이지로 이동합니다.
