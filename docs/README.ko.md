<div align="center">

<a href="https://github.com/aimod-cc/Agent2API">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/hero-ko-dark.svg" />
    <img src="../assets/readme/hero-ko-light.svg" width="100%" alt="Agent2API — AI 라우팅 게이트웨이 및 Agent 클라이언트 설정 관리" />
  </picture>
</a>

<br />

<a href="#-빠른-시작">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-desktop-ko-dark.svg" />
    <img src="../assets/readme/entry-desktop-ko-light.svg" width="32.5%" alt="데스크톱 앱" />
  </picture>
</a>
<a href="#-빠른-시작">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-server-ko-dark.svg" />
    <img src="../assets/readme/entry-server-ko-light.svg" width="32.5%" alt="서버 & Docker" />
  </picture>
</a>
<a href="https://agent2api.dev/docs">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-plugins-ko-dark.svg" />
    <img src="../assets/readme/entry-plugins-ko-light.svg" width="32.5%" alt="플러그인 & 공식 사이트" />
  </picture>
</a>

<br /><br />

[![license](https://img.shields.io/badge/license-AGPL--3.0-007AFF?style=flat-square)](../LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases&style=flat-square&color=10B981)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api?style=flat-square&color=0891B2)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat-square&color=F59E0B)](https://github.com/aimod-cc/Agent2API/stargazers)
[![website](https://img.shields.io/badge/website-agent2api.dev-8B5CF6?style=flat-square)](https://agent2api.dev)

[English](../README.md) · [简体中文](./README.zh-CN.md) · [繁體中文](./README.zh-Hant.md) · [日本語](./README.ja.md) · **한국어** · [Português (BR)](./README.pt-BR.md)

[핵심 기능](#-핵심-기능) · [빠른 시작](#-빠른-시작) · [화면 미리보기](#-사용-매뉴얼--화면-미리보기) · [스폰서](#-스폰서) · [커뮤니티 및 기여자](#-커뮤니티-및-기여자) · [설치 가이드](./install.ko.md) · [플러그인 개발](./plugin-development.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ✨ 핵심 기능

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/pillars-ko-dark.svg" />
  <img src="../assets/readme/pillars-ko-light.svg" width="100%" alt="Agent2API 6가지 핵심 기능" />
</picture>

<details>
<summary><strong>전체 기능 및 지원 프로토콜 상세 보기</strong></summary>

<br />

- 🔌 **통합 모델 API** — OpenAI Chat / Responses / Images, Anthropic Messages 및 통합 모델 목록. Raccoon, Loomy, ModelScope, WorkBuddy, Doubao Work가 이미지 생성을 제공하며 Raccoon, Loomy, ModelScope, WorkBuddy는 참조 이미지 편집도 지원. 생성과 편집은 AI 어시스턴트 도구로도 사용 가능
- 🧭 **AI 라우팅** — 모델 매핑, 계정 우선순위, 부하 분산, 세션 고정 및 장애 전환
- 🤖 **Agent 클라이언트 설정 관리** — 여러 연결 프로필, 기존 설정 가져오기, 쓰기 미리보기 및 서비스 전환
- 🧩 **플러그인 확장** — 추가 공급자, 예약 작업, 사용량 수집 기능을 독립 플러그인으로 필요에 따라 설치·업데이트하며 지역과 사용량 풀을 분리합니다. 로컬 자격 증명 읽기나 자동화 작업 등 민감한 동작은 명시적 권한이 필요합니다
- 🧰 **웹 도구 모의 호출** — 게이트웨이 내장 통합 어댑터 계층을 통해 지원되는 웹 모델에 표준 프로토콜 호환 도구 호출과 결과 반환을 제공합니다. 기본으로 활성화되어 있으며 필요에 따라 끌 수 있습니다
- 🛡️ **아웃바운드 프록시** — 계정과 업데이트 작업에 프록시 풀의 출구 선택
- 🔑 **게이트웨이 보안** — 권한별 키, 패널 로그인 사람 확인, 키 미설정 시 모델 요청 기본 거부
- 📊 **요청 리포트** — 요청 수, 성공률, 토큰 사용량, 캐시 적중률, 365일 히트맵
- ⏰ **백그라운드 관리** — 모델 목록, 자격 증명 및 소프트웨어 업데이트 확인. 매일 체크인은 각 공급자의 자체 접수 시작 시각에 실행되고(Qoder 10:01, ZCode 19:01, 나머지는 일정 시각), 아직 체크인하지 않은 계정만 대상으로 하는 보충 실행도 있습니다. 추가 공급자별 작업은 플러그인이 제공
- 🖥️ **세 가지 실행 방식** — Windows / macOS / Linux 데스크톱, Windows / Linux 헤드리스 서버, Docker(amd64 / arm64). Node 런타임 불필요, UI 6개 언어

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🚀 빠른 시작

세 가지 형태 중 환경에 맞는 것을 고르세요. **설치, 업그레이드, 제거, 문제 해결의 전체 안내는 [설치와 배포](./install.ko.md) 에 있습니다**.

| 형태 | 산출물 | 인터페이스 | 권장 환경 |
| :--- | :--- | :--- | :--- |
| **데스크톱**(Windows / macOS / Linux) | `Agent2API_<버전>_x64-setup.exe`, `_universal.dmg`, `_amd64.deb`, `_amd64.AppImage` | 앱 창 | 개인 PC 상주 사용 |
| **서버**(Windows Server / Linux, GUI 없음) | `agent2api-server-windows-amd64.zip`, `agent2api-server-linux-<arch>.tar.gz` | 브라우저 패널 | 클라우드 서버·라우터·자동 시작 |
| **Docker** | `aimodcc/agent2api:latest`(amd64 / arm64) | 브라우저 패널 | NAS·컨테이너 환경 |

**데스크톱**: 사용자 지정 공급자와 계정을 추가하고 게이트웨이 키를 만드세요. "Agent" 페이지에서 연결 설정을 적용하거나 클라이언트에 `http://127.0.0.1:3065/v1`과 해당 키를 입력하세요. 추가 기능은 해당 플러그인을 먼저 설치해야 합니다.

```bash
# Docker 빠른 실행
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

```bash
# Linux 서버 (시스템 서비스 등록 및 부팅 시 자동 시작)
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server (관리자 PowerShell)
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

> 어느 형태든 설치 후 패널(`http://127.0.0.1:3065/`. 서버와 Docker 는 호스트 IP 로 바꿔서)을 열어 관리자 계정을 등록하고, "게이트웨이 키" 페이지에서 키를 만드세요. 연결 확인: `curl http://127.0.0.1:3065/health`. 모바일은 `http://<게이트웨이 IP>:3065/m` 또는 Release의 APK / IPA를 사용할 수 있습니다. 자세한 내용: [설치 및 배포 → 모바일](install.ko.md#모바일).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 📸 사용 매뉴얼 & 화면 미리보기

> 모든 스크린샷은 GitHub 라이트/다크 테마에 자동 대응하며, 전체 문서는 앱 내 **문서** 페이지와 [agent2api.dev/docs](https://agent2api.dev/docs)에서도 확인할 수 있습니다.

### 1. 플러그인 설치

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/plugins-catalog-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/plugins-catalog-light.webp" width="100%" alt="플러그인 카탈로그: 유형별 탐색, 검색 및 원클릭 설치" />
</picture>

### 2. 원클릭 Agent 클라이언트 연결

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/clients-agent-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/clients-agent-light.webp" width="100%" alt="Agent 설정: 감지된 로컬 클라이언트 선택, 키 연결 및 백업 기반 적용" />
</picture>

<details>
<summary><strong>추가 스크린샷 6장 보기 (계정 / 모델 / 라우팅 및 리플레이 / 키 / 리포트)</strong></summary>

<br />

#### 계정 추가 및 관리

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/accounts-add-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/accounts-add-light.webp" width="100%" alt="계정 추가: 플러그인 제공자, API 템플릿, 커스텀 엔드포인트 전환" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/accounts-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/accounts-list-light.webp" width="100%" alt="계정 관리: 개별 프록시, 쿨다운, 만료일 및 잔액 확인" />
</picture>

#### 모델 가져오기 및 설정

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/models-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/models-list-light.webp" width="100%" alt="모델 관리: 공급자별 필터, 모델 새로고침, 활성 전환 및 별칭 매핑" />
</picture>

#### 라우팅 및 가상 모델 그룹

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/routing-config-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/routing-config-light.webp" width="100%" alt="라우팅 구성: 가상 모델 그룹, 드래그 우선순위 정렬 및 세션 고정" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/routing-replay-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/routing-replay-light.webp" width="100%" alt="요청 리플레이: 일치 규칙, 429 장애 조치 추적 및 최종 처리 계정 확인" />
</picture>

#### 게이트웨이 API 키 생성

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/keys-create-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/keys-create-light.webp" width="100%" alt="게이트웨이 API 키 구성: 허용 공급자/모델 범위 및 사용량 한도 설정" />
</picture>

#### 리포트

개요: 요청 수 / 성공률 / 토큰 / 상위 모델과 계정·프로바이더 순위, 사용량 도넛과 365일 활동 히트맵:

![리포트 개요: 통계 카드, 상위 계정 / 프로바이더, 모델별·프로바이더별 도넛](../assets/screenshots/report-overview.png)

추세: 24시간 **캐시 적중률**(선)과 **토큰 소비**(면)를 이중 축으로 겹쳐 표시, 아래에 일별 토큰 막대 차트:

![리포트 추세: 캐시 적중률과 토큰 소비 이중 축 추세, 일별 토큰 막대 차트](../assets/screenshots/report-trends.png)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ❤️ 스폰서

본 프로젝트를 후원하는 **Beichen API**와 **IPWO** 두 스폰서에 감사드립니다.

<table>
<tr>
<td width="190" align="center" valign="middle"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="../desktop-tauri/ui/assets/providers/beichen.png" alt="Beichen API" width="60" /><br /><br /><strong>Beichen API</strong></a></td>
<td valign="middle"><strong>하나의 API로 여러 주요 모델을 연결합니다.</strong><br />Beichen은 OpenAI 호환 AI API 중계 서비스를 제공하며 스트리밍 응답과 장시간 추론 모델의 연결을 지원합니다. Agent2API의 "계정 추가 → API 템플릿"에서 첫 번째 카드를 선택하면 접속 주소가 자동 입력되므로, 본인의 API Key를 입력하면 됩니다.<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>가입 / API Key 받기 ↗</strong></a></td>
</tr>
<tr>
<td width="190" align="center" valign="middle"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="../desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="136" /><br /><br /><strong>IPWO 주거용 IP</strong></a></td>
<td valign="middle"><strong>동적·고정·무제한 주거용 프록시를 용도에 맞게 선택하세요.</strong><br />IPWO는 여러 지역의 주거용 IP를 제공하며 국가·도시 단위 지정과 HTTP(S) / SOCKS5를 지원합니다. 받은 프록시 주소를 Agent2API의 "네트워크 프록시"에 추가하면 계정과 서비스 연결 경로에 사용할 수 있습니다.<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>요금제 보기 / 주거용 IP 받기 ↗</strong></a></td>
</tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 💬 커뮤니티 및 기여자

| 채널 | 링크 |
| :--- | :--- |
| **QQ 그룹** | 1: `1127656296` · 2: `1130894674` · 3: `1108276647` |
| **Telegram** | <https://t.me/+9gM8YPvgRL02NGRl> |
| **피드백 및 기여** | [Issues](https://github.com/aimod-cc/Agent2API/issues) · [PR 가이드](../.agents/skills/pr-guide/SKILL.md) (대상 브랜치: `main`) |
| **후원 및 제휴** | [작성자에게 커피 한 잔](./SPONSOR.md) (자발적) · [541675139@qq.com](mailto:541675139@qq.com) |

<div align="center">

<br />

**함께 만들어 주신 모든 분들께 감사합니다 (총 28명)**

<br />

<a href="https://github.com/aimod-cc" title="aimod-cc · 695 commits"><img src="https://avatars.githubusercontent.com/u/57995614?v=4" width="44" height="44" alt="aimod-cc" /></a>&nbsp;<a href="https://github.com/shadyrispy" title="shadyrispy · 53 commits"><img src="https://avatars.githubusercontent.com/u/144605632?v=4" width="44" height="44" alt="shadyrispy" /></a>&nbsp;<a href="https://github.com/noobxiaomeng" title="noobxiaomeng · 46 commits"><img src="https://avatars.githubusercontent.com/u/162561395?v=4" width="44" height="44" alt="noobxiaomeng" /></a>&nbsp;<a href="https://github.com/coulsontl" title="coulsontl · 19 commits"><img src="https://avatars.githubusercontent.com/u/149155411?v=4" width="44" height="44" alt="coulsontl" /></a>&nbsp;<a href="https://github.com/Agent2Bot" title="Agent2Bot · 19 commits"><img src="https://avatars.githubusercontent.com/u/256854488?v=4" width="44" height="44" alt="Agent2Bot" /></a>&nbsp;<a href="https://github.com/xb0or" title="xb0or · 9 commits"><img src="https://avatars.githubusercontent.com/u/57210034?v=4" width="44" height="44" alt="xb0or" /></a>&nbsp;<a href="https://github.com/Alexander4731" title="Alexander4731 · 7 commits"><img src="https://avatars.githubusercontent.com/u/50546208?v=4" width="44" height="44" alt="Alexander4731" /></a>&nbsp;<a href="https://github.com/Rat0323" title="Rat0323 · 6 commits"><img src="https://avatars.githubusercontent.com/u/261020116?v=4" width="44" height="44" alt="Rat0323" /></a>&nbsp;<a href="https://github.com/mvanhorn" title="mvanhorn · 5 commits"><img src="https://avatars.githubusercontent.com/u/455140?v=4" width="44" height="44" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/mojie126" title="mojie126 · 4 commits"><img src="https://avatars.githubusercontent.com/u/7426101?v=4" width="44" height="44" alt="mojie126" /></a><br /><a href="https://github.com/Tyron-G" title="Tyron-G · 3 commits"><img src="https://avatars.githubusercontent.com/u/215849201?v=4" width="44" height="44" alt="Tyron-G" /></a>&nbsp;<a href="https://github.com/rulanup" title="rulanup · 3 commits"><img src="https://avatars.githubusercontent.com/u/260456835?v=4" width="44" height="44" alt="rulanup" /></a>&nbsp;<a href="https://github.com/wangzheuser" title="wangzheuser · 3 commits"><img src="https://avatars.githubusercontent.com/u/272714168?v=4" width="44" height="44" alt="wangzheuser" /></a>&nbsp;<a href="https://github.com/windfsy" title="windfsy · 3 commits"><img src="https://avatars.githubusercontent.com/u/86504603?v=4" width="44" height="44" alt="windfsy" /></a>&nbsp;<a href="https://github.com/Tan-yi-xiong" title="Tan-yi-xiong · 2 commits"><img src="https://avatars.githubusercontent.com/u/44261104?v=4" width="44" height="44" alt="Tan-yi-xiong" /></a>&nbsp;<a href="https://github.com/larkspur8506" title="larkspur8506 · 2 commits"><img src="https://avatars.githubusercontent.com/u/229295585?v=4" width="44" height="44" alt="larkspur8506" /></a>&nbsp;<a href="https://github.com/isee22" title="isee22 · 2 commits"><img src="https://avatars.githubusercontent.com/u/248199397?v=4" width="44" height="44" alt="isee22" /></a>&nbsp;<a href="https://github.com/BandieraRosa" title="BandieraRosa · 1 commits"><img src="https://avatars.githubusercontent.com/u/189198914?v=4" width="44" height="44" alt="BandieraRosa" /></a>&nbsp;<a href="https://github.com/Flyneen" title="Flyneen · 1 commits"><img src="https://avatars.githubusercontent.com/u/48707833?v=4" width="44" height="44" alt="Flyneen" /></a>&nbsp;<a href="https://github.com/Lux12138" title="Lux12138 · 1 commits"><img src="https://avatars.githubusercontent.com/u/65526870?v=4" width="44" height="44" alt="Lux12138" /></a><br /><a href="https://github.com/glieen" title="glieen · 1 commits"><img src="https://avatars.githubusercontent.com/u/40432187?v=4" width="44" height="44" alt="glieen" /></a>&nbsp;<a href="https://github.com/karleytplaurion569" title="karleytplaurion569 · 1 commits"><img src="https://avatars.githubusercontent.com/u/270261503?v=4" width="44" height="44" alt="karleytplaurion569" /></a>&nbsp;<a href="https://github.com/msyouq" title="msyouq · 1 commits"><img src="https://avatars.githubusercontent.com/u/163698566?v=4" width="44" height="44" alt="msyouq" /></a>&nbsp;<a href="https://github.com/olaycc37-cyber" title="olaycc37-cyber · 1 commits"><img src="https://avatars.githubusercontent.com/u/305779683?v=4" width="44" height="44" alt="olaycc37-cyber" /></a>&nbsp;<a href="https://github.com/pigagony" title="pigagony · 1 commits"><img src="https://avatars.githubusercontent.com/u/92883215?v=4" width="44" height="44" alt="pigagony" /></a>&nbsp;<a href="https://github.com/youki258" title="youki258 · 1 commits"><img src="https://avatars.githubusercontent.com/u/177468176?v=4" width="44" height="44" alt="youki258" /></a>&nbsp;<a href="https://github.com/zhangsheng377" title="zhangsheng377 · 1 commits"><img src="https://avatars.githubusercontent.com/u/3692247?v=4" width="44" height="44" alt="zhangsheng377" /></a>&nbsp;<a href="https://github.com/niuda-kok" title="niuda-kok · 1 commits"><img src="https://avatars.githubusercontent.com/u/260590112?v=4" width="44" height="44" alt="niuda-kok" /></a>

<sub>[전체 기여자 목록 보기 →](https://github.com/aimod-cc/Agent2API/graphs/contributors)</sub>

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🔧 개발 및 빌드

<details>
<summary><strong>요구 사항 및 자주 쓰는 스크립트 보기</strong></summary>

<br />

- Rust >= 1.77 와 Tauri 2 도구 체인(데스크톱 앱 본체 컴파일용. Windows 에서는 WebView2 런타임도 필요)
- Node.js >= 18.17(`npm run tauri:*` 과 프런트엔드 빌드 스크립트 실행용. 데스크톱 앱은 실행 시 Node 에 의존하지 않습니다)
- 대상 플랫폼: Windows / macOS / Linux 데스크톱(플랫폼별 bundle: Windows NSIS、macOS app+dmg、Linux deb+AppImage)과 Docker 서버

```bash
npm run tauri:install      # 데스크톱 의존성 설치(npm --prefix desktop-tauri install 과 동일)
npm run tauri:dev          # 개발 모드로 데스크톱 앱 실행(핫 리로드 포함)
npm run tauri:build        # 데스크톱 설치 프로그램 빌드

npm run build:icon         # 아이콘 소스 이미지 생성(아이콘 디자인을 바꾼 뒤 실행하고, 이어서 tauri icon 실행)
```

패키징 산출물은 `target/release/bundle/nsis/Agent2API_<버전>_x64-setup.exe`(3.0 기준 약 8.6 MB. `src-tauri/.cargo/config.toml` 이 cargo 의 `target-dir` 을 프로젝트 루트의 `target/` 으로 지정합니다).

macOS 의 `.dmg` 는 **macOS 에서만 빌드할 수 있습니다**(`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`). 공식 산출물은 CI 의 `build` 워크플로가 생성하며, Linux 데스크톱 및 Docker 서버 패키지도 동일 워크플로에서 빌드됩니다.

</details>

## 📜 사용 고지 및 라이선스

- **자격 증명과 데이터 보안**: 자격 증명은 로컬 데이터베이스에 암호화하여 저장하지만 내보내기, 백업 및 키 파일에는 민감한 데이터가 포함될 수 있습니다. 공개 저장소나 클라우드에 업로드하거나 타인과 공유하지 마세요.
- **무보증**: 프로젝트는 "있는 그대로" 제공하며 가용성, 안정성, 보안성이나 특정 목적 적합성을 보증하지 않습니다. 상표와 서비스의 권리는 각 소유자에게 있습니다.
- **라이선스**: 플러그인 저장소와 동일한 [GNU Affero General Public License v3.0(AGPL-3.0)](../LICENSE)을 사용합니다.

## ⭐ Star History

<a href="https://star-history.com/#aimod-cc/Agent2API&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date" />
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date" />
  </picture>
</a>

<br />

<a href="https://github.com/aimod-cc/Agent2API/releases/latest">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/footer-ko-dark.svg" />
    <img src="../assets/readme/footer-ko-light.svg" width="100%" alt="Agent2API — 하나의 로컬 게이트웨이로 모든 AI 클라이언트를 연결하세요" />
  </picture>
</a>
