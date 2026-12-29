<div align="center">

<a href="https://github.com/aimod-cc/Agent2API">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/hero-ja-dark.svg" />
    <img src="../assets/readme/hero-ja-light.svg" width="100%" alt="Agent2API — AI ルーティングゲートウェイと Agent クライアント設定管理" />
  </picture>
</a>

<br />

<a href="#-クイックスタート">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-desktop-ja-dark.svg" />
    <img src="../assets/readme/entry-desktop-ja-light.svg" width="32.5%" alt="デスクトップ版" />
  </picture>
</a>
<a href="#-クイックスタート">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-server-ja-dark.svg" />
    <img src="../assets/readme/entry-server-ja-light.svg" width="32.5%" alt="サーバー & Docker" />
  </picture>
</a>
<a href="https://agent2api.dev/docs">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-plugins-ja-dark.svg" />
    <img src="../assets/readme/entry-plugins-ja-light.svg" width="32.5%" alt="プラグイン & 公式サイト" />
  </picture>
</a>

<br /><br />

[![license](https://img.shields.io/badge/license-AGPL--3.0-007AFF?style=flat-square)](../LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases&style=flat-square&color=10B981)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api?style=flat-square&color=0891B2)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat-square&color=F59E0B)](https://github.com/aimod-cc/Agent2API/stargazers)
[![website](https://img.shields.io/badge/website-agent2api.dev-8B5CF6?style=flat-square)](https://agent2api.dev)

[English](../README.md) · [简体中文](./README.zh-CN.md) · [繁體中文](./README.zh-Hant.md) · **日本語** · [한국어](./README.ko.md) · [Português (BR)](./README.pt-BR.md)

[主な機能](#-主な機能) · [クイックスタート](#-クイックスタート) · [画面プレビュー](#-操作ガイド画面プレビュー) · [スポンサー](#-スポンサー) · [コミュニティと貢献者](#-コミュニティと貢献者) · [導入ガイド](./install.ja.md) · [プラグイン開発](./plugin-development.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ✨ 主な機能

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/pillars-ja-dark.svg" />
  <img src="../assets/readme/pillars-ja-light.svg" width="100%" alt="Agent2API の 6 つの主な機能" />
</picture>

<details>
<summary><strong>すべての機能と対応プロトコルの詳細を見る</strong></summary>

<br />

- 🔌 **統一モデル API** — OpenAI Chat / Responses / Images、Anthropic Messages と統一モデル一覧。Raccoon、Loomy、ModelScope、WorkBuddy、豆包工作 が画像生成を提供し、Raccoon、Loomy、ModelScope、WorkBuddy は参照画像の編集にも対応。生成と編集は AI アシスタントのツールからも利用可能
- 🧭 **AI ルーティング** — モデルマッピング、アカウント優先度、負荷分散、セッション固定、フェイルオーバー
- 🤖 **Agent クライアント設定管理** — 複数の接続設定、既存設定のインポート、書き込みプレビュー、サービス切り替え
- 🧩 **プラグイン拡張** — 追加プロバイダー、定期タスク、利用量収集は独立したプラグインとして必要に応じてインストール・更新でき、地域と利用枠を分離します。ローカル認証情報の読み取りや自動化タスクなどの機密操作には明示的な許可が必要です
- 🧰 **Web ツール模擬機能** — ゲートウェイ内蔵の共通アダプター層により、対応する Web モデルで標準プロトコル互換のツール呼び出しと結果返却を提供します。既定で有効で、必要に応じてオフにできます
- 🛡️ **外向きプロキシ** — アカウントと更新タスクの出口をプロキシプールから選択
- 🔑 **ゲートウェイのセキュリティ** — 権限別キー、パネルログインの人間確認、キー未設定時のモデルリクエスト拒否
- 📊 **リクエストレポート** — リクエスト数、成功率、トークン使用量、キャッシュヒット率、365 日ヒートマップ
- ⏰ **バックグラウンド管理** — モデル一覧、認証情報、ソフトウェア更新を管理。毎日のチェックインは各プロバイダー自身の受付開始時刻に実行（Qoder 10:01、ZCode 19:01、その他はスケジュール時刻に従う）し、未チェックインのアカウントだけを対象にした追いかけ実行も行います。追加プロバイダーの固有タスクはプラグインが提供
- 🖥️ **3 つの実行形態** — Windows / macOS / Linux デスクトップ、Windows / Linux ヘッドレスサーバー、Docker（amd64 / arm64）。Node ランタイム不要、6 言語 UI

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🚀 クイックスタート

3 つの形態からお使いの環境に合うものを選んでください。**インストール・アップグレード・アンインストール・トラブルシューティングの詳細は [インストールとデプロイ](./install.ja.md) にあります**。

| 形態 | 成果物 | インターフェース | 用途 |
| :--- | :--- | :--- | :--- |
| **デスクトップ**（Windows / macOS / Linux） | `Agent2API_<バージョン>_x64-setup.exe`、`_universal.dmg`、`_amd64.deb`、`_amd64.AppImage` | アプリウィンドウ | 個人 PC での常駐利用 |
| **サーバー**（Windows Server / Linux、GUI なし） | `agent2api-server-windows-amd64.zip`、`agent2api-server-linux-<arch>.tar.gz` | ブラウザーパネル | VPS・ルーター・自動起動 |
| **Docker** | `aimodcc/agent2api:latest`（amd64 / arm64） | ブラウザーパネル | NAS・コンテナ環境 |

**デスクトップ**: カスタムプロバイダーとアカウントを追加し、ゲートウェイキーを作成。「Agent」ページで接続設定を適用するか、クライアントに `http://127.0.0.1:3065/v1` とそのキーを設定してください。追加の機能は対応プラグインのインストールが必要です。

```bash
# Docker クイック起動
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

```bash
# Linux サーバー（システムサービスとして登録し自動起動）
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server（管理者 PowerShell）
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

> どの形態でも、導入後にパネル（`http://127.0.0.1:3065/`。サーバーと Docker はホストの IP に読み替え）を開いて管理者アカウントを登録し、「ゲートウェイキー」ページでキーを作成してください。疎通確認: `curl http://127.0.0.1:3065/health`。モバイルは `http://<ゲートウェイIP>:3065/m` または Release の APK / IPA を利用できます。詳細: [インストールとデプロイ → モバイル](install.ja.md#モバイル)。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 📸 操作ガイド＆画面プレビュー

> スクリーンショットは GitHub のライト / ダークテーマに自動追従します。完全なガイドはアプリ内「ドキュメント」および [agent2api.dev/docs](https://agent2api.dev/docs) でも閲覧できます。

### 1. プラグインをインストール

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/plugins-catalog-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/plugins-catalog-light.webp" width="100%" alt="プラグイン一覧：カテゴリ切替・検索・ワンクリックインストール" />
</picture>

### 2. Agent クライアントをワンクリック接続

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/clients-agent-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/clients-agent-light.webp" width="100%" alt="Agent 設定：自動検出されたローカルクライアントへのキー紐付けと差分適用" />
</picture>

<details>
<summary><strong>他の 6 枚のスクリーンショットを見る（アカウント / モデル / ルーティングとリプレイ / キー / レポート）</strong></summary>

<br />

#### アカウントを追加・管理

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/accounts-add-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/accounts-add-light.webp" width="100%" alt="アカウント追加：プラグイン・API テンプレート・カスタムプロバイダー切替" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/accounts-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/accounts-list-light.webp" width="100%" alt="アカウント管理：プロキシ設定・クールダウン・有効期限・残高確認" />
</picture>

#### モデルを取得・設定

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/models-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/models-list-light.webp" width="100%" alt="モデル管理：プロバイダー絞り込み・モデル取得・公開切替・エイリアス設定" />
</picture>

#### ルーティングとモデルグループ

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/routing-config-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/routing-config-light.webp" width="100%" alt="ルーティング設定：仮想モデルグループ・優先順位ドラッグ・スティッキーセッション" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/routing-replay-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/routing-replay-light.webp" width="100%" alt="リクエストリプレイ：一致ルール・429 切替履歴・最終担当アカウントの確認" />
</picture>

#### ゲートウェイ API キーを作成

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/keys-create-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/keys-create-light.webp" width="100%" alt="ゲートウェイ API キー設定：利用範囲・同時実行数・使用量上限" />
</picture>

#### レポート

概要: リクエスト数 / 成功率 / トークン量 / トップモデルとアカウント・プロバイダー別ランキング、用量ドーナツと 365 日のアクティビティヒートマップ:

![レポート概要: 統計カード、トップアカウント / プロバイダー、モデル別・プロバイダー別ドーナツ](../assets/screenshots/report-overview.png)

トレンド: 24 時間の**キャッシュヒット率**（折れ線）と**トークン消費**（面）を二軸で重ね、下部に日別トークン棒グラフ:

![レポートトレンド: キャッシュヒット率とトークン消費の二軸トレンド、日別トークン棒グラフ](../assets/screenshots/report-trends.png)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ❤️ スポンサー

本プロジェクトを支援するスポンサーの **北辰 API** と **IPWO** に感謝します。

<table>
<tr>
<td width="190" align="center" valign="middle"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="../desktop-tauri/ui/assets/providers/beichen.png" alt="Beichen API" width="60" /><br /><br /><strong>北辰 API</strong></a></td>
<td valign="middle"><strong>1 つの API で複数の主要モデルを利用。</strong><br />北辰は OpenAI 互換の AI API 中継サービスを提供し、ストリーミング応答と長時間推論モデルの接続に対応しています。Agent2API の「アカウント追加 → API テンプレート」の先頭カードを選ぶと接続先が入力されるので、自分の API Key を設定してください。<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>登録 / API Key を取得 ↗</strong></a></td>
</tr>
<tr>
<td width="190" align="center" valign="middle"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="../desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="136" /><br /><br /><strong>IPWO 住宅用 IP</strong></a></td>
<td valign="middle"><strong>動的・静的・無制限の住宅用プロキシを用途に合わせて選択。</strong><br />IPWO は複数地域の住宅用 IP を提供し、国・都市単位の指定と HTTP(S) / SOCKS5 に対応しています。取得したプロキシアドレスを Agent2API の「ネットワークプロキシ」に追加すると、アカウントやサービスの通信経路に利用できます。<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>プランを見る / 住宅用 IP を取得 ↗</strong></a></td>
</tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 💬 コミュニティと貢献者

| チャネル | リンク |
| :--- | :--- |
| **QQ グループ** | 1：`1127656296` · 2：`1130894674` · 3：`1108276647` |
| **Telegram** | <https://t.me/+9gM8YPvgRL02NGRl> |
| **報告・コントリビュート** | [Issues](https://github.com/aimod-cc/Agent2API/issues) · [PR ガイド](../.agents/skills/pr-guide/SKILL.md)（ベースブランチは `main`） |
| **支援・ビジネス** | [作者にコーヒーをおごる](./SPONSOR.md)（任意）· [541675139@qq.com](mailto:541675139@qq.com) |

<div align="center">

<br />

**貢献してくださった皆さまに感謝します（全 28 名）**

<br />

<a href="https://github.com/aimod-cc" title="aimod-cc · 695 commits"><img src="https://avatars.githubusercontent.com/u/57995614?v=4" width="44" height="44" alt="aimod-cc" /></a>&nbsp;<a href="https://github.com/shadyrispy" title="shadyrispy · 53 commits"><img src="https://avatars.githubusercontent.com/u/144605632?v=4" width="44" height="44" alt="shadyrispy" /></a>&nbsp;<a href="https://github.com/noobxiaomeng" title="noobxiaomeng · 46 commits"><img src="https://avatars.githubusercontent.com/u/162561395?v=4" width="44" height="44" alt="noobxiaomeng" /></a>&nbsp;<a href="https://github.com/coulsontl" title="coulsontl · 19 commits"><img src="https://avatars.githubusercontent.com/u/149155411?v=4" width="44" height="44" alt="coulsontl" /></a>&nbsp;<a href="https://github.com/Agent2Bot" title="Agent2Bot · 19 commits"><img src="https://avatars.githubusercontent.com/u/256854488?v=4" width="44" height="44" alt="Agent2Bot" /></a>&nbsp;<a href="https://github.com/xb0or" title="xb0or · 9 commits"><img src="https://avatars.githubusercontent.com/u/57210034?v=4" width="44" height="44" alt="xb0or" /></a>&nbsp;<a href="https://github.com/Alexander4731" title="Alexander4731 · 7 commits"><img src="https://avatars.githubusercontent.com/u/50546208?v=4" width="44" height="44" alt="Alexander4731" /></a>&nbsp;<a href="https://github.com/Rat0323" title="Rat0323 · 6 commits"><img src="https://avatars.githubusercontent.com/u/261020116?v=4" width="44" height="44" alt="Rat0323" /></a>&nbsp;<a href="https://github.com/mvanhorn" title="mvanhorn · 5 commits"><img src="https://avatars.githubusercontent.com/u/455140?v=4" width="44" height="44" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/mojie126" title="mojie126 · 4 commits"><img src="https://avatars.githubusercontent.com/u/7426101?v=4" width="44" height="44" alt="mojie126" /></a><br /><a href="https://github.com/Tyron-G" title="Tyron-G · 3 commits"><img src="https://avatars.githubusercontent.com/u/215849201?v=4" width="44" height="44" alt="Tyron-G" /></a>&nbsp;<a href="https://github.com/rulanup" title="rulanup · 3 commits"><img src="https://avatars.githubusercontent.com/u/260456835?v=4" width="44" height="44" alt="rulanup" /></a>&nbsp;<a href="https://github.com/wangzheuser" title="wangzheuser · 3 commits"><img src="https://avatars.githubusercontent.com/u/272714168?v=4" width="44" height="44" alt="wangzheuser" /></a>&nbsp;<a href="https://github.com/windfsy" title="windfsy · 3 commits"><img src="https://avatars.githubusercontent.com/u/86504603?v=4" width="44" height="44" alt="windfsy" /></a>&nbsp;<a href="https://github.com/Tan-yi-xiong" title="Tan-yi-xiong · 2 commits"><img src="https://avatars.githubusercontent.com/u/44261104?v=4" width="44" height="44" alt="Tan-yi-xiong" /></a>&nbsp;<a href="https://github.com/larkspur8506" title="larkspur8506 · 2 commits"><img src="https://avatars.githubusercontent.com/u/229295585?v=4" width="44" height="44" alt="larkspur8506" /></a>&nbsp;<a href="https://github.com/isee22" title="isee22 · 2 commits"><img src="https://avatars.githubusercontent.com/u/248199397?v=4" width="44" height="44" alt="isee22" /></a>&nbsp;<a href="https://github.com/BandieraRosa" title="BandieraRosa · 1 commits"><img src="https://avatars.githubusercontent.com/u/189198914?v=4" width="44" height="44" alt="BandieraRosa" /></a>&nbsp;<a href="https://github.com/Flyneen" title="Flyneen · 1 commits"><img src="https://avatars.githubusercontent.com/u/48707833?v=4" width="44" height="44" alt="Flyneen" /></a>&nbsp;<a href="https://github.com/Lux12138" title="Lux12138 · 1 commits"><img src="https://avatars.githubusercontent.com/u/65526870?v=4" width="44" height="44" alt="Lux12138" /></a><br /><a href="https://github.com/glieen" title="glieen · 1 commits"><img src="https://avatars.githubusercontent.com/u/40432187?v=4" width="44" height="44" alt="glieen" /></a>&nbsp;<a href="https://github.com/karleytplaurion569" title="karleytplaurion569 · 1 commits"><img src="https://avatars.githubusercontent.com/u/270261503?v=4" width="44" height="44" alt="karleytplaurion569" /></a>&nbsp;<a href="https://github.com/msyouq" title="msyouq · 1 commits"><img src="https://avatars.githubusercontent.com/u/163698566?v=4" width="44" height="44" alt="msyouq" /></a>&nbsp;<a href="https://github.com/olaycc37-cyber" title="olaycc37-cyber · 1 commits"><img src="https://avatars.githubusercontent.com/u/305779683?v=4" width="44" height="44" alt="olaycc37-cyber" /></a>&nbsp;<a href="https://github.com/pigagony" title="pigagony · 1 commits"><img src="https://avatars.githubusercontent.com/u/92883215?v=4" width="44" height="44" alt="pigagony" /></a>&nbsp;<a href="https://github.com/youki258" title="youki258 · 1 commits"><img src="https://avatars.githubusercontent.com/u/177468176?v=4" width="44" height="44" alt="youki258" /></a>&nbsp;<a href="https://github.com/zhangsheng377" title="zhangsheng377 · 1 commits"><img src="https://avatars.githubusercontent.com/u/3692247?v=4" width="44" height="44" alt="zhangsheng377" /></a>&nbsp;<a href="https://github.com/niuda-kok" title="niuda-kok · 1 commits"><img src="https://avatars.githubusercontent.com/u/260590112?v=4" width="44" height="44" alt="niuda-kok" /></a>

<sub>[貢献者一覧をすべて見る →](https://github.com/aimod-cc/Agent2API/graphs/contributors)</sub>

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🔧 開発とビルド

<details>
<summary><strong>動作環境とよく使うスクリプトを表示</strong></summary>

<br />

- Rust >= 1.77 と Tauri 2 ツールチェーン（デスクトップアプリ本体のコンパイル用。Windows では WebView2 ランタイムも必要）
- Node.js >= 18.17（`npm run tauri:*` とフロントエンドのビルドスクリプトの実行のみ。デスクトップアプリは実行時に Node へ依存しません）
- 対象プラットフォーム: Windows / macOS / Linux のデスクトップ（各プラットフォームの bundle: Windows NSIS、macOS app+dmg、Linux deb+AppImage）と Docker のサーバー

```bash
npm run tauri:install      # デスクトップの依存関係をインストール（npm --prefix desktop-tauri install と同等）
npm run tauri:dev          # 開発モードでデスクトップアプリを起動（ホットリロード付き）
npm run tauri:build        # デスクトップのインストーラーをビルド

npm run build:icon         # アイコンのソース画像を生成（アイコン設計を変えた後に実行し、続けて tauri icon を実行）
```

パッケージ成果物は `target/release/bundle/nsis/Agent2API_<バージョン>_x64-setup.exe`（3.0 時点でおよそ 8.6 MB。`src-tauri/.cargo/config.toml` が cargo の `target-dir` をプロジェクトルートの `target/` に指定しています）。

macOS の `.dmg` は **macOS 上でしかビルドできません**（`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`）。Windows からのクロスコンパイルは不可のため、公式成果物は CI の `build` ワークフロー（`macos-latest` で 2 ターゲットを統合）が生成します。Linux デスクトップのパッケージは同じワークフローの `linux-desktop` job が生成し（deb + AppImage）、Docker イメージとコンテナ内更新に使うサーバーパッケージは `linux-server` job が生成します。

</details>

## 📜 使用に関する告知・ライセンス

- **認証情報とデータの安全性**: 認証情報はローカルデータベースで暗号化されますが、エクスポート、バックアップ、鍵ファイルには機密データが含まれる可能性があります。公開リポジトリやクラウドにアップロードしたり、他者と共有したりしないでください。
- **無保証**: 本プロジェクトは「現状のまま」提供され、可用性、安定性、安全性、特定目的への適合性を保証しません。商標とサービスの権利は各所有者に帰属します。
- **ライセンス**: プラグインと同じ [GNU Affero General Public License v3.0（AGPL-3.0）](../LICENSE) を採用しています。商用利用を含む使用・改変・配布が可能ですが、著作権表示とソース提供義務を遵守してください。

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
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/footer-ja-dark.svg" />
    <img src="../assets/readme/footer-ja-light.svg" width="100%" alt="Agent2API — 1 つのゲートウェイで全 AI クライアントとモデルを統合" />
  </picture>
</a>
