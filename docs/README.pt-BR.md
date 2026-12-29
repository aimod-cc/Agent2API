<div align="center">

<a href="https://github.com/aimod-cc/Agent2API">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/hero-pt-BR-dark.svg" />
    <img src="../assets/readme/hero-pt-BR-light.svg" width="100%" alt="Agent2API — Gateway de roteamento de IA e gerenciamento de clientes Agent" />
  </picture>
</a>

<br />

<a href="#-início-rápido">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-desktop-pt-BR-dark.svg" />
    <img src="../assets/readme/entry-desktop-pt-BR-light.svg" width="32.5%" alt="App Desktop" />
  </picture>
</a>
<a href="#-início-rápido">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-server-pt-BR-dark.svg" />
    <img src="../assets/readme/entry-server-pt-BR-light.svg" width="32.5%" alt="Servidor & Docker" />
  </picture>
</a>
<a href="https://agent2api.dev/docs">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-plugins-pt-BR-dark.svg" />
    <img src="../assets/readme/entry-plugins-pt-BR-light.svg" width="32.5%" alt="Plugins & Docs" />
  </picture>
</a>

<br /><br />

[![license](https://img.shields.io/badge/license-AGPL--3.0-007AFF?style=flat-square)](../LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases&style=flat-square&color=10B981)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api?style=flat-square&color=0891B2)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat-square&color=F59E0B)](https://github.com/aimod-cc/Agent2API/stargazers)
[![website](https://img.shields.io/badge/website-agent2api.dev-8B5CF6?style=flat-square)](https://agent2api.dev)

[English](../README.md) · [简体中文](./README.zh-CN.md) · [繁體中文](./README.zh-Hant.md) · [日本語](./README.ja.md) · [한국어](./README.ko.md) · **Português (BR)**

[Principais recursos](#-principais-recursos) · [Início rápido](#-início-rápido) · [Capturas de tela](#-guia-visual-e-capturas-de-tela) · [Patrocinadores](#-patrocinadores) · [Comunidade e contribuidores](#-comunidade-e-contribuidores) · [Guia de instalação](./install.pt-BR.md) · [Docs de plugins](./plugin-development.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ✨ Principais recursos

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/pillars-pt-BR-dark.svg" />
  <img src="../assets/readme/pillars-pt-BR-light.svg" width="100%" alt="Seis recursos principais do Agent2API" />
</picture>

<details>
<summary><strong>Ver todos os recursos e protocolos suportados</strong></summary>

<br />

- 🔌 **APIs de modelos unificadas** — OpenAI Chat / Responses / Images, Anthropic Messages e catálogo unificado; Raccoon, Loomy, ModelScope, WorkBuddy e Doubao Work geram imagens, e Raccoon, Loomy, ModelScope e WorkBuddy também editam imagens de referência. Ambos os recursos estão disponíveis como ferramentas do assistente de IA
- 🧭 **Roteamento de IA** — modelos, prioridade de contas, balanceamento, afinidade de sessão e failover
- 🤖 **Gerenciamento de clientes Agent** — vários perfis, importação de configurações, prévia de gravação e alternância de serviços
- 🧩 **Extensões por plugins** — provedores adicionais, tarefas agendadas e coletores de uso são instalados e atualizados sob demanda como plugins independentes, mantendo regiões e cotas isoladas; ações sensíveis como leitura de credenciais locais ou tarefas automatizadas exigem autorização explícita
- 🧰 **Emulação de ferramentas web** — uma camada adaptadora integrada ao gateway oferece chamadas de ferramentas e retorno de resultados compatíveis com protocolos padrão para modelos web suportados; ativada por padrão e configurável sob demanda
- 🛡️ **Proxies de saída** — saídas do pool de proxies para contas e tarefas de atualização
- 🔑 **Segurança do gateway** — chaves com escopo, verificação humana no painel e recusa de modelos sem chave configurada
- 📊 **Relatórios** — volume, sucesso, tokens, acerto de cache e mapa de calor de 365 dias
- ⏰ **Manutenção em segundo plano** — modelos, credenciais e atualizações; o check-in diário roda no horário de janela de cada provedor (Qoder 10:01, ZCode 19:01, os demais seguem o horário da agenda), com uma rodada de recuperação que só trata contas ainda não confirmadas no dia; tarefas de provedores adicionais vêm de plugins
- 🖥️ **Três formas de execução** — desktop Windows / macOS / Linux, servidor Windows / Linux e Docker (amd64 / arm64); sem runtime Node, interface em seis idiomas

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🚀 Início rápido

Três formas — escolha a que combina com o seu ambiente; **o guia completo de instalação, atualização, desinstalação e solução de problemas está em [Instalação e implantação](./install.pt-BR.md)**.

| Forma | Artefato | Interface | Ideal para |
| :--- | :--- | :--- | :--- |
| **Desktop** (Windows / macOS / Linux) | `Agent2API_<versão>_x64-setup.exe`, `_universal.dmg`, `_amd64.deb`, `_amd64.AppImage` | Janela do app | Uso diário com ícone na bandeja |
| **Servidor** (Windows Server / Linux, sem GUI) | `agent2api-server-windows-amd64.zip`, `agent2api-server-linux-<arch>.tar.gz` | Painel no navegador | VMs, roteadores e início automático |
| **Docker** | `aimodcc/agent2api:latest` (amd64 / arm64) | Painel no navegador | NAS e contêineres |

**Desktop**: adicione um provedor e uma conta, crie uma chave do gateway e aplique o perfil na página "Agent", ou configure o cliente com `http://127.0.0.1:3065/v1` e essa chave. Recursos adicionais exigem o plugin correspondente.

```bash
# Execução rápida com Docker
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

```bash
# Servidor Linux (serviço do sistema, iniciado no boot)
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server (PowerShell como administrador)
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

> Em qualquer forma, abra o painel depois (`http://127.0.0.1:3065/`; use o IP do host nas formas servidor e Docker), registre o administrador e crie uma chave na página "Gateway Keys". Teste: `curl http://127.0.0.1:3065/health`. Acesso mobile em `http://<IP do gateway>:3065/m` ou via APK / IPA nos Releases. Detalhes: [Instalação e implantação → Celular](install.pt-BR.md#celular).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 📸 Guia visual e capturas de tela

> Todas as capturas se adaptam automaticamente ao tema claro/escuro do GitHub; o manual completo também está embutido na página **Docs** do app e em [agent2api.dev/docs](https://agent2api.dev/docs).

### 1. Instalar plugins

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/plugins-catalog-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/plugins-catalog-light.webp" width="100%" alt="Catálogo de plugins: filtrar por categoria, pesquisar e instalar com um clique" />
</picture>

### 2. Conexão em um clique para clientes Agent

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/clients-agent-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/clients-agent-light.webp" width="100%" alt="Configuração de Agent: detecção automática, vínculo de Gateway Key e aplicação com backup" />
</picture>

<details>
<summary><strong>Mostrar mais 6 capturas (Contas / Modelos / Roteamento e Replay / Chaves / Relatórios)</strong></summary>

<br />

#### Adicionar e gerenciar contas

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/accounts-add-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/accounts-add-light.webp" width="100%" alt="Adicionar conta: alternar entre plugins, modelos de API e provedores personalizados" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/accounts-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/accounts-list-light.webp" width="100%" alt="Gerenciamento de contas: proxy por conta, cooldown 429, validade e saldo" />
</picture>

#### Buscar e configurar modelos

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/models-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/models-list-light.webp" width="100%" alt="Gerenciamento de modelos: filtrar por provedor, atualizar catálogo, ativar e mapear aliases" />
</picture>

#### Roteamento e grupos de modelos

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/routing-config-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/routing-config-light.webp" width="100%" alt="Configuração de roteamento: grupos virtuais, prioridade por arraste e sessão fixa" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/routing-replay-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/routing-replay-light.webp" width="100%" alt="Request Replay: verificar regras aplicadas, failover 429 e conta final" />
</picture>

#### Criar chaves de API do gateway

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/en/keys-create-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/en/keys-create-light.webp" width="100%" alt="Configuração de Gateway API Key: escopo de provedores/modelos e limites de uso" />
</picture>

#### Relatório

Visão geral: requisições / taxa de sucesso / tokens / modelo mais usado, com rankings por conta e provedor, roscas de uso e mapa de calor de 365 dias:

![Visão geral do relatório: cartões de estatística, top contas / provedores, roscas de uso por modelo e por provedor](../assets/screenshots/report-overview.png)

Tendências: **taxa de acerto de cache** (linha) e **consumo de tokens** (área) em dois eixos, com barras de tokens por dia abaixo:

![Tendências do relatório: taxa de acerto de cache e consumo de tokens em dois eixos, barras de tokens por dia](../assets/screenshots/report-trends.png)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ❤️ Patrocinadores

Agradecemos à **Beichen API** e à **IPWO** por patrocinarem este projeto.

<table>
<tr>
<td width="190" align="center" valign="middle"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="../desktop-tauri/ui/assets/providers/beichen.png" alt="Beichen API" width="60" /><br /><br /><strong>Beichen API</strong></a></td>
<td valign="middle"><strong>Uma API para vários modelos de referência.</strong><br />A Beichen oferece uma API de IA intermediária compatível com OpenAI, com respostas em streaming e suporte à conexão de modelos de raciocínio prolongado. Selecione o primeiro cartão em Adicionar conta → Modelos de API no Agent2API e informe sua API Key junto ao endereço preenchido automaticamente.<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>Cadastrar / Obter API Key ↗</strong></a></td>
</tr>
<tr>
<td width="190" align="center" valign="middle"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="../desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="136" /><br /><br /><strong>IPWO IPs residenciais</strong></a></td>
<td valign="middle"><strong>Planos de proxies residenciais dinâmicos, estáticos e ilimitados.</strong><br />A IPWO oferece IPs residenciais em várias regiões, com seleção por país e cidade e suporte a HTTP(S) / SOCKS5. Adicione o endereço recebido na página "Proxy de rede" do Agent2API para usar com contas e rotas de serviço.<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>Ver planos / Obter IPs residenciais ↗</strong></a></td>
</tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 💬 Comunidade e contribuidores

| Canal | Link |
| :--- | :--- |
| **Grupos do QQ** | Grupo 1: `1127656296` · Grupo 2: `1130894674` · Grupo 3: `1108276647` |
| **Telegram** | <https://t.me/+9gM8YPvgRL02NGRl> |
| **Feedback e PRs** | [Issues](https://github.com/aimod-cc/Agent2API/issues) · [Guia de PR](../.agents/skills/pr-guide/SKILL.md) (branch `main`) |
| **Doação e negócios** | [Pagar um café ao autor](./SPONSOR.md) (voluntário) · [541675139@qq.com](mailto:541675139@qq.com) |

<div align="center">

<br />

**Obrigado a todos que contribuem (28 contribuidores)**

<br />

<a href="https://github.com/aimod-cc" title="aimod-cc · 695 commits"><img src="https://avatars.githubusercontent.com/u/57995614?v=4" width="44" height="44" alt="aimod-cc" /></a>&nbsp;<a href="https://github.com/shadyrispy" title="shadyrispy · 53 commits"><img src="https://avatars.githubusercontent.com/u/144605632?v=4" width="44" height="44" alt="shadyrispy" /></a>&nbsp;<a href="https://github.com/noobxiaomeng" title="noobxiaomeng · 46 commits"><img src="https://avatars.githubusercontent.com/u/162561395?v=4" width="44" height="44" alt="noobxiaomeng" /></a>&nbsp;<a href="https://github.com/coulsontl" title="coulsontl · 19 commits"><img src="https://avatars.githubusercontent.com/u/149155411?v=4" width="44" height="44" alt="coulsontl" /></a>&nbsp;<a href="https://github.com/Agent2Bot" title="Agent2Bot · 19 commits"><img src="https://avatars.githubusercontent.com/u/256854488?v=4" width="44" height="44" alt="Agent2Bot" /></a>&nbsp;<a href="https://github.com/xb0or" title="xb0or · 9 commits"><img src="https://avatars.githubusercontent.com/u/57210034?v=4" width="44" height="44" alt="xb0or" /></a>&nbsp;<a href="https://github.com/Alexander4731" title="Alexander4731 · 7 commits"><img src="https://avatars.githubusercontent.com/u/50546208?v=4" width="44" height="44" alt="Alexander4731" /></a>&nbsp;<a href="https://github.com/Rat0323" title="Rat0323 · 6 commits"><img src="https://avatars.githubusercontent.com/u/261020116?v=4" width="44" height="44" alt="Rat0323" /></a>&nbsp;<a href="https://github.com/mvanhorn" title="mvanhorn · 5 commits"><img src="https://avatars.githubusercontent.com/u/455140?v=4" width="44" height="44" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/mojie126" title="mojie126 · 4 commits"><img src="https://avatars.githubusercontent.com/u/7426101?v=4" width="44" height="44" alt="mojie126" /></a><br /><a href="https://github.com/Tyron-G" title="Tyron-G · 3 commits"><img src="https://avatars.githubusercontent.com/u/215849201?v=4" width="44" height="44" alt="Tyron-G" /></a>&nbsp;<a href="https://github.com/rulanup" title="rulanup · 3 commits"><img src="https://avatars.githubusercontent.com/u/260456835?v=4" width="44" height="44" alt="rulanup" /></a>&nbsp;<a href="https://github.com/wangzheuser" title="wangzheuser · 3 commits"><img src="https://avatars.githubusercontent.com/u/272714168?v=4" width="44" height="44" alt="wangzheuser" /></a>&nbsp;<a href="https://github.com/windfsy" title="windfsy · 3 commits"><img src="https://avatars.githubusercontent.com/u/86504603?v=4" width="44" height="44" alt="windfsy" /></a>&nbsp;<a href="https://github.com/Tan-yi-xiong" title="Tan-yi-xiong · 2 commits"><img src="https://avatars.githubusercontent.com/u/44261104?v=4" width="44" height="44" alt="Tan-yi-xiong" /></a>&nbsp;<a href="https://github.com/larkspur8506" title="larkspur8506 · 2 commits"><img src="https://avatars.githubusercontent.com/u/229295585?v=4" width="44" height="44" alt="larkspur8506" /></a>&nbsp;<a href="https://github.com/isee22" title="isee22 · 2 commits"><img src="https://avatars.githubusercontent.com/u/248199397?v=4" width="44" height="44" alt="isee22" /></a>&nbsp;<a href="https://github.com/BandieraRosa" title="BandieraRosa · 1 commits"><img src="https://avatars.githubusercontent.com/u/189198914?v=4" width="44" height="44" alt="BandieraRosa" /></a>&nbsp;<a href="https://github.com/Flyneen" title="Flyneen · 1 commits"><img src="https://avatars.githubusercontent.com/u/48707833?v=4" width="44" height="44" alt="Flyneen" /></a>&nbsp;<a href="https://github.com/Lux12138" title="Lux12138 · 1 commits"><img src="https://avatars.githubusercontent.com/u/65526870?v=4" width="44" height="44" alt="Lux12138" /></a><br /><a href="https://github.com/glieen" title="glieen · 1 commits"><img src="https://avatars.githubusercontent.com/u/40432187?v=4" width="44" height="44" alt="glieen" /></a>&nbsp;<a href="https://github.com/karleytplaurion569" title="karleytplaurion569 · 1 commits"><img src="https://avatars.githubusercontent.com/u/270261503?v=4" width="44" height="44" alt="karleytplaurion569" /></a>&nbsp;<a href="https://github.com/msyouq" title="msyouq · 1 commits"><img src="https://avatars.githubusercontent.com/u/163698566?v=4" width="44" height="44" alt="msyouq" /></a>&nbsp;<a href="https://github.com/olaycc37-cyber" title="olaycc37-cyber · 1 commits"><img src="https://avatars.githubusercontent.com/u/305779683?v=4" width="44" height="44" alt="olaycc37-cyber" /></a>&nbsp;<a href="https://github.com/pigagony" title="pigagony · 1 commits"><img src="https://avatars.githubusercontent.com/u/92883215?v=4" width="44" height="44" alt="pigagony" /></a>&nbsp;<a href="https://github.com/youki258" title="youki258 · 1 commits"><img src="https://avatars.githubusercontent.com/u/177468176?v=4" width="44" height="44" alt="youki258" /></a>&nbsp;<a href="https://github.com/zhangsheng377" title="zhangsheng377 · 1 commits"><img src="https://avatars.githubusercontent.com/u/3692247?v=4" width="44" height="44" alt="zhangsheng377" /></a>&nbsp;<a href="https://github.com/niuda-kok" title="niuda-kok · 1 commits"><img src="https://avatars.githubusercontent.com/u/260590112?v=4" width="44" height="44" alt="niuda-kok" /></a>

<sub>[Ver lista completa de contribuidores →](https://github.com/aimod-cc/Agent2API/graphs/contributors)</sub>

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🔧 Desenvolvimento e build

<details>
<summary><strong>Ver requisitos e scripts comuns</strong></summary>

<br />

- Rust >= 1.77 e o toolchain do Tauri 2 (para compilar o app desktop; no Windows também é preciso o runtime WebView2)
- Node.js >= 18.17 (apenas para rodar `npm run tauri:*` e scripts de build do frontend; o app desktop não depende de Node em tempo de execução)
- Plataformas alvo: desktops Windows / macOS / Linux (bundles por plataforma: NSIS no Windows, app+dmg no macOS, deb+AppImage no Linux) e servidor Docker

```bash
npm run tauri:install      # Instala as dependências do desktop (equivalente a npm --prefix desktop-tauri install)
npm run tauri:dev          # Abre o app desktop em modo de desenvolvimento (com hot reload)
npm run tauri:build        # Compila o instalador do desktop

npm run build:icon         # Gera a imagem-fonte do ícone (rode após mudar o design do ícone e depois rode tauri icon)
```

O artefato de build é `target/release/bundle/nsis/Agent2API_<versão>_x64-setup.exe` (cerca de 8,6 MB na 3.0; o `src-tauri/.cargo/config.toml` aponta o `target-dir` do cargo para o `target/` na raiz do projeto).

O `.dmg` do macOS **só pode ser compilado no macOS** (`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`) — o artefato oficial sai do workflow `build` da CI; pacotes Linux desktop e servidor Docker saem do mesmo workflow.

</details>

## 📜 Aviso de uso e licença

- **Segurança de credenciais e dados**: As credenciais são criptografadas no banco local, mas exportações, backups e arquivos de chave podem conter dados sensíveis. Não os envie para repositórios públicos, nuvem ou terceiros.
- **Sem garantias**: O projeto é fornecido "como está", sem garantia de disponibilidade, estabilidade, segurança ou adequação. Marcas e serviços pertencem aos respectivos titulares.
- **Licença**: [GNU Affero General Public License v3.0 (AGPL-3.0)](../LICENSE). Uso, modificação e distribuição são permitidos conforme a licença; preserve avisos e forneça o código-fonte correspondente ao oferecer versão modificada em rede.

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
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/footer-pt-BR-dark.svg" />
    <img src="../assets/readme/footer-pt-BR-light.svg" width="100%" alt="Agent2API — Um gateway local para todos os seus clientes de IA" />
  </picture>
</a>
