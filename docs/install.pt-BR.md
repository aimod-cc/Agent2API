# Instalação e implantação

Esta página é o **guia completo de instalação e operação** das três formas de entrega: **desktop** (Windows / macOS / Linux), **servidor** (Windows / Linux, sem interface gráfica) e **Docker**. Se não souber qual escolher, comece pela tabela abaixo.

Depois de instalar, qualquer forma é gerenciada pelo **painel no navegador** (contas, chaves de gateway, relatórios) — o painel usa a mesma porta do gateway; a forma desktop tem também a janela do aplicativo.

[简体中文](./install.md) | [English](./install.en.md) | [繁體中文](./install.zh-Hant.md) | [日本語](./install.ja.md) | [한국어](./install.ko.md) | **Português (BR)**

## Sumário

- [Qual forma escolher](#qual-forma-escolher)
- [Desktop (Windows / macOS / Linux)](#desktop-windows--macos--linux)
- [Servidor (Windows / Linux, sem interface)](#servidor-windows--linux-sem-interface)
- [Docker](#docker)
- [Verificação e conexão do cliente](#verificação-e-conexão-do-cliente)
- [Acesso pela rede](#acesso-pela-rede)
- [Celular](#celular)

## Qual forma escolher

Escolha a linha que corresponde à sua máquina:

| Forma | Artefato | Interface | Observações |
| --- | --- | --- | --- |
| **Desktop Windows** (recomendado) | `Agent2API_<versão>_x64-setup.exe` | Janela do app | Instalador NSIS, instala em `C:\Program Files\Agent2API` por padrão e exige aprovação de administrador |
| **Desktop macOS** | `Agent2API_<versão>_universal.dmg` | Janela do app | Binário universal (Apple Silicon e Intel compilados separadamente e mesclados); macOS 10.15+ |
| **Desktop Linux** | `Agent2API_<versão>_amd64.deb` ou `Agent2API_<versão>_amd64.AppImage` | Janela do app | O deb instala no sistema (requer webkit2gtk-4.1 / gtk3); o AppImage é um único arquivo autossuficiente que roda em qualquer distribuição |
| **Servidor Windows** (sem GUI) | `agent2api-server-windows-amd64.zip` | **Painel no navegador** | Instalação por linha de comando, registrado como serviço do Windows — veja [Servidor](#servidor-windows--linux-sem-interface) |
| **Servidor Linux** (sem GUI) | `agent2api-server-linux-<arch>.tar.gz` | **Painel no navegador** | Instalação por linha de comando, sob systemd; o mesmo pacote também é o payload da atualização dentro do contêiner |
| **Docker** | `aimodcc/agent2api:latest` | **Painel no navegador** | Imagens amd64 / arm64, veja [Implantação com Docker](#docker) |

> Qual escolher: **você tem um desktop** (quer bandeja, iniciar com o sistema, importar o estado de login local) → app de desktop;
> **o servidor não tem interface gráfica** (Windows Server / servidor Linux) → o pacote de servidor;
> **já usa Docker** → a imagem.
>
> A forma desktop exige uma sessão gráfica e **não pode ser instalada em servidor sem interface**.
> O pacote de servidor não linka WebView / GTK: um executável e um diretório `ui/` bastam.

## Desktop (Windows / macOS / Linux)

Os **apps de desktop** (Windows / macOS / Linux) bastam ser iniciados após a instalação — **não é necessário instalar Node nem qualquer outro runtime**; o gateway roda dentro do processo do aplicativo e permanece na bandeja.

1. Na primeira execução, o gateway local (porta 3065) sobe dentro do processo do aplicativo e a janela principal abre. Se um diretório ou arquivo de dados de uma versão antiga for encontrado, um diálogo orienta a migração — basta seguir as instruções.
2. Clique em "Adicionar conta" na página de Contas, escolha um provedor e siga o diálogo: entre ou preencha as credenciais (login pela web / código por SMS / colar credenciais / importar o estado de login desta máquina).
3. Aponte o `base_url` do seu cliente OpenAI para `http://127.0.0.1:3065/v1` e preencha o `api_key` com qualquer coisa (por exemplo `sk-local`; o servidor não valida enquanto a autenticação estiver desativada).

Fechar a janela apenas minimiza para a bandeja, e o gateway continua encaminhando em segundo plano; para sair de verdade, clique com o botão direito no ícone da bandeja e escolha "Sair".

> **Primeira abertura e permissão de rede local no macOS**: o app dentro do dmg usa assinatura ad-hoc sem certificado pago de Apple Developer ID nem notarização, então o Gatekeeper continua bloqueando a primeira execução — libere uma vez em "Ajustes do Sistema → Privacidade e Segurança". No macOS 15+, permita o aviso de Rede Local ao conectar a serviços na LAN; como a assinatura ad-hoc muda a cada versão, se a conexão LAN for bloqueada após atualizar, desative e ative novamente o Agent2API em "Ajustes do Sistema → Privacidade e Segurança → Rede Local".
>
> **Notas do desktop Linux**: a bandeja depende de `libayatana-appindicator3` (a maioria dos ambientes traz; instale `libayatana-appindicator3-1` e reabra se o ícone não aparecer). Um AppImage precisa do bit de execução antes da primeira execução (`chmod +x`; o app o define automaticamente ao escolher "Abrir instalador"). Atualizações: o deb passa pelo instalador do sistema (ele pede sua senha uma vez), enquanto o AppImage é atualizado substituindo o arquivo.
>
> **Diferenças do desktop**: o "importar o estado de login desta máquina" do AutoClaw e do ChatGLM (智谱清言) só existe no Windows (ele lê texto cifrado do DPAPI, então essa seção fica oculta no macOS / Linux); os demais (Raccoon / CatPaw / Cline) leem arquivos em texto puro sob `HOME` e funcionam nas três plataformas. Bandeja, início automático, acesso pela rede e hospedagem do painel web também funcionam no macOS / Linux.

## Servidor (Windows / Linux, sem interface)

Para **servidores sem interface gráfica** (Windows Server, servidores Linux, instâncias na nuvem). Os artefatos são o mesmo binário `agent2api-server`: sem janela, sem bandeja, sem link com WebView / GTK e sem Node ou qualquer outro runtime em execução. O comando apenas **instala**; a partir daí tudo (contas, chaves, relatórios) acontece no painel no navegador.

O serviço roda como serviço do sistema: inicia no boot, reinicia sozinho após um travamento e não deixa console em segundo plano.

### Windows Server

Baixe `agent2api-server-windows-amd64.zip`, extraia e abra o PowerShell **como administrador**:

```powershell
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg
.\install-service.ps1
```

O script instala o programa em `C:\Agent2API`, coloca os dados em `C:\ProgramData\Agent2API`, registra o serviço do Windows chamado `Agent2API` (`LocalSystem`, inicia no boot), adiciona uma regra de entrada no firewall e o inicia.

```powershell
# Local e porta personalizados
.\install-service.ps1 -InstallDir D:\apps\agent2api -DataDir D:\data\agent2api -Port 8080

# Administração do dia a dia
Get-Service Agent2API
Restart-Service Agent2API
Stop-Service Agent2API

# Desinstalar (mantém os dados); com -Purge apaga programa e dados juntos
.\install-service.ps1 -Uninstall
```

**Atualização com um clique**: instalações padrão como serviço Windows oferecem essa opção em Configurações → Atualizações. Após confirmar, o pacote Windows x64 é baixado e validado independentemente pelo hash oficial. Um processo temporário para o serviço, aguarda a liberação dos arquivos, faz backup, substitui e reinicia. A página é recarregada após confirmar a nova versão; contas, configurações e dados são preservados.

**Instalações antigas / atualização manual**: extraia o pacote novo em outra pasta e execute `install-service.ps1` uma vez como administrador. Caminhos de instalação e dados, portas, variáveis e conta de serviço são preservados por padrão. Somente opções explícitas, como a porta, substituem os valores existentes; migração de diretórios é separada. Depois disso, use o painel para atualizar.

Somente SYSTEM e administradores podem gravar os arquivos do programa. A pasta de trabalho é `<pasta de instalação>\.service-update`; nenhum serviço permanente é adicionado. Use `AGENT2API_WINDOWS_UPDATE=0` no ambiente do serviço para desativar a opção. Contas personalizadas, links de diretório, caminhos de rede e ambientes gerenciados por jobs externos continuam com atualização manual, sem elevação automática. Falhas na substituição restauram os arquivos antigos; falhas na inicialização preservam logs e backups sem reverter o banco de dados.

> **Duas armadilhas específicas do Windows que o script já resolve**:
> o diretório de trabalho de um processo de serviço é `C:\Windows\system32`, não a pasta do exe — o diretório da UI é localizado a partir do caminho do exe, então nada muda; o diretório de dados é gravado explicitamente na entrada de registro do serviço como `AGENT2API_PROXY_HOME` (sem isso os dados cairiam em `C:\Windows\system32\config\systemprofile` do LocalSystem, onde ninguém acharia).
> Um serviço não tem console, então os logs também vão para o arquivo `C:\ProgramData\Agent2API\logs\server.log`.

### Linux (systemd)

```bash
tar -xzf agent2api-server-linux-amd64.tar.gz
cd agent2api-server-linux-amd64      # ou o nome do diretório extraído
sudo bash install.sh
```

Por padrão, o script executa o serviço com a sua **conta de login atual** (não cria uma conta sem login separada; usa automaticamente o usuário do `sudo`, ou `root` se executado diretamente como root; também é possível indicar outro usuário existente com `sudo bash install.sh --user <usuario>`). Ele instala o programa em `/opt/agent2api`, coloca os dados em `/var/lib/agent2api`, escreve a configuração em `/etc/agent2api/agent2api.env` e instala a unidade systemd com `enable + start`.

A permissão de escrita fica restrita ao diretório de dados e ao diretório home desse usuário (o diretório do programa, os caminhos do sistema e os diretórios de outros usuários permanecem somente leitura). Assim, **troca remota de conta de cliente, configuração remota de clientes, instalação de MCP/Skill e coleta direta de uso** funcionam imediatamente. Se precisar de isolamento total, use Docker.

```bash
# Atualizar (mantém dados e configuração; binário antigo vira .bak; instalações isoladas antigas migram automaticamente para sua conta de login)
sudo bash install.sh --upgrade

# Desinstalar (mantém os dados); com --purge apaga dados e configuração (nunca remove contas pessoais)
sudo bash install.sh --uninstall

# Administração do dia a dia
systemctl status agent2api
systemctl restart agent2api
journalctl -u agent2api -f
```

Início no boot, reinício automático após travamento (`Restart=always`) e desligamento gracioso no SIGTERM (espera as requisições em andamento, então conexões SSE longas não são cortadas) já vêm configurados. Depois de editar `/etc/agent2api/agent2api.env`, rode `systemctl restart agent2api`.

> **Atualização systemd com um clique**: instalações padrão incluem o programa de atualização restrito. Após confirmar no painel, ele baixa, valida independentemente o checksum oficial, faz backup e substitui os arquivos, reinicia e confirma o novo serviço. A conta do serviço, as contas e as configurações são preservadas, e os arquivos do programa permanecem protegidos pelo root.
>
> Instalações antigas com a conta isolada `agent2api` continuam podendo usar a atualização com um clique; para migrar automaticamente para sua conta de login atual e liberar os recursos remotos de cliente, baixe o novo pacote do servidor e execute `sudo bash install.sh --upgrade` uma vez na pasta extraída (todas as contas e configurações são preservadas). Contas de serviço ou caminhos personalizados fora dos modos gerenciados não são sobrescritos; mantenha seu procedimento de implantação. Use `AGENT2API_SYSTEMD_UPDATE=0` para desativar a opção no painel, ou desative `agent2api-updater.socket` para desativar o componente. `AGENT2API_SELF_UPDATE` continua exclusivo do Docker.
>
> O componente usa um socket local, sem abrir portas de rede. As políticas de publicação e os dados de verificação vêm somente do site oficial. Se a validação independente precisar de um proxy, configure `HTTPS_PROXY` em `/etc/agent2api/updater.env`. Falhas na substituição restauram os arquivos antigos. Se a nova inicialização não for confirmada, os arquivos de recuperação ficam em `/opt/agent2api/.before-update-*` e a falha é informada; o banco de dados nunca é revertido automaticamente.

### Depois de instalar

As duas plataformas são iguais — abra o navegador:

```
http://<IP do servidor>:3065/
```

1. A primeira visita guia o **cadastro do administrador** (também pode ser predefinido por variável de ambiente, veja abaixo)
2. Depois de entrar, crie uma API key na página "Gateway Keys"
3. Aponte o `base_url` do cliente para `http://<IP do servidor>:3065/v1` e use a chave criada como `api_key`

> ⚠️ **`/v1/*` recusa o serviço enquanto não existir uma chave** (fail-closed). Isso é proposital: a forma servidor escuta em `0.0.0.0`, e expor a cota do upstream para a rede inteira sem chave não é aceitável.

### Implantação sem interação

Tanto o administrador quanto a chave de gateway podem ser predefinidos por variáveis de ambiente, dispensando os passos manuais no navegador:

| Variável | Descrição |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | Predefine o administrador (senha em texto puro, convertida para bcrypt na inicialização); `AGENT2API_ADMIN_PASSWORD_HASH` aceita um hash pronto |
| `AGENT2API_PROXY_API_KEY` | Predefine uma chave de gateway e dispensa "criar a primeira no painel" |
| `AGENT2API_PROXY_HOME` | Diretório de dados |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | Endereço de escuta (padrão `0.0.0.0`) / porta (padrão `3065`) |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | Caminhos da cadeia de certificados PEM e da chave privada sem senha. Defina ambos para usar HTTPS no gateway e no painel sem mudar as portas. Deixe ambos vazios para usar HTTP. Se faltar um ou a leitura falhar, o servidor não inicia. |
| `AGENT2API_TRUSTED_PROXIES` | Lista branca de IPs/CIDRs de proxies reversos confiáveis separados por vírgula (ex.: `127.0.0.1/32,10.0.0.0/8`). Vazia por padrão (cabeçalhos de encaminhamento são ignorados); quando o par direto corresponde, o IP do cliente é resolvido da direita para a esquerda em `X-Forwarded-For` |
| `AGENT2API_IP_WHITELIST` | Regras somente leitura da lista branca global de IPs (IP/CIDR separados por vírgula, ex.: `10.0.0.0/8,203.0.113.5`). Mescladas às regras do banco e exibidas como somente leitura no painel |
| `AGENT2API_IP_WHITELIST_DISABLE` | Defina como `1` / `true` / `on` para ignorar temporariamente a lista branca global de IPs (apenas para desbloqueio emergencial; remova e reinicie após corrigir as regras) |
| `AGENT2API_PANEL_ENTRY` | Define um caminho de entrada segura para o login do painel (6–64 caracteres entre letras, dígitos, `-`, `_`, ex.: `my-panel-8a3f`). Acessos fora de `/<entrada>` recebem 404; exibido como somente leitura no painel |
| `AGENT2API_PANEL_ENTRY_DISABLE` | Defina como `1` / `true` / `on` para ignorar temporariamente a entrada segura de login (recuperação emergencial caso esqueça o caminho; remova e reinicie depois) |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | Sobrescreve se chaves de API irrestritas podem acessar endpoints de gerenciamento comuns com o login de administrador ativo (`1`/`true`/`0`/`false`). Segue o painel (desativado por padrão) quando ausente; configurações críticas de segurança sempre exigem sessão de administrador |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | Tamanho máximo do corpo de uma requisição de inferência em bytes (inteiro positivo, sem limite por padrão). Requisições maiores recebem HTTP 413. |
| `AGENT2API_PANEL_PORT` | Separa o painel em outra porta: o plano de gerenciamento escuta nela e a porta principal serve apenas `/v1/*` |
| `AGENT2API_ALLOW_NO_KEY` | `1` desativa o fail-closed (somente redes internas) |
| `AGENT2API_LOG_FILE` | Caminho do arquivo de log; padrão `{diretório de dados}/logs/server.log` |
| `AGENT2API_VERBOSE` | `1` ativa o log de debug |
| `AGENT2API_BUN_PATH` | Caminho absoluto de um executável Bun local (1.2.0+) para plugins de script de terceiros; tem prioridade sobre as configurações da interface |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Limite do pool de processos ociosos do Antigravity `agy acp` (padrão `4`, faixa 0–64; `0` encerra processos ociosos logo após o uso) |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Tempo limite de ociosidade para reciclagem de processos Antigravity `agy acp` (segundos, padrão `180`, faixa 10–3600) |
| `AGENT2API_SAFEGUARDS_ENABLED` | Ativa a verificação de segurança no servidor para o Auto mode do Claude Code: padrão `0` (desativado), defina `1` para ativar (as configurações salvas no painel têm prioridade sobre variáveis de ambiente) |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Modelo classificador para a verificação de segurança do Auto mode do Claude Code (qualquer modelo, alias ou grupo de rota ativo no gateway; recomenda-se modelo leve; configurações do painel têm prioridade) |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Tempo limite por revisão de segurança do Auto mode do Claude Code (segundos, padrão `20`, faixa 5–120; configurações do painel têm prioridade) |

**HTTPS**

- A porta passa a aceitar apenas HTTPS. Conexões HTTP são encerradas sem redirecionamento. Troque `http://` por `https://` nos favoritos do navegador, nos clientes de IA e no aplicativo móvel. Para agentes locais que usam `https://127.0.0.1`, o cliente precisa confiar no certificado e o certificado deve cobrir esse IP.
- O servidor verifica os arquivos a cada 30 segundos. No Unix, envie `SIGHUP` para verificar imediatamente. Só um par válido é aplicado às novas conexões. Em caso de falha, o servidor mantém o certificado anterior e tenta novamente sem interromper conexões abertas. No Docker, monte o diretório inteiro de certificados em modo somente leitura (por exemplo, `./certs:/tls:ro`) para que o contêiner veja os arquivos substituídos na renovação.
- No Linux, por padrão, o `install.sh` executa o serviço systemd com a conta do usuário conectado. Se essa conta não puder ler os diretórios `/etc/letsencrypt/live` ou `archive` do Certbot, copie a cadeia e a chave após cada renovação para um diretório dedicado que o serviço possa ler, como `/etc/agent2api/tls`. Restrinja a leitura da chave privada. Somente o modo HTTPS trata `SIGHUP`. No modo HTTP, o sinal encerra o processo por padrão.

No Linux coloque-as em `/etc/agent2api/agent2api.env`; no Windows edite a chave de registro do serviço `HKLM\SYSTEM\CurrentControlSet\Services\Agent2API\Environment` (o `install-service.ps1` grava as configurações básicas e, nas execuções seguintes, preserva as existentes, alterando apenas as opções informadas explicitamente como parâmetros).

> **Contas não podem ser predefinidas**: elas exigem leitura de QR code / código por SMS / credenciais coladas, o que é decidido pelos protocolos do upstream — não há como contornar. Para implantação em massa, copie um **diretório de dados** já configurado (o banco SQLite e o `account.key` ficam lado a lado) e as contas vão junto.

**Verificação de integridade da resposta do Trae (desktop / servidor / Docker)**: ativada por padrão. Somente ao investigar falsos positivos de compatibilidade, defina `AGENT2API_TRAE_NO_REQUIRE_TERMINAL=1` no ambiente do processo do gateway (`true`, `yes` e `on` também são aceitos) e reinicie o gateway para que o plugin herde o novo ambiente. Desativá-la pode voltar a aceitar respostas parciais sem o sinal de conclusão do upstream como bem-sucedidas; remova a variável e reinicie para restaurar a verificação. Essa opção exige o pacote de provedores que contém esta correção.

## Docker

Tags da imagem: `latest` acompanha a versão estável mais recente, enquanto `beta` acompanha a pré-versão beta mais recente. Use uma versão completa, como `3.3.0-beta.3`, para fixá-la. Para usar beta, troque `aimodcc/agent2api:latest` por `aimodcc/agent2api:beta` no comando ou na configuração do Compose abaixo; atualize com `docker compose pull && docker compose up -d`. Versões beta não alteram `latest`, e builds manuais de desenvolvimento atualizam apenas `dev`. A mesma imagem também é publicada no GitHub Container Registry: troque o nome da imagem por `ghcr.io/aimod-cc/agent2api` (as regras de tag são idênticas).

```bash
docker run -d --name agent2api --restart unless-stopped \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

Abra `http://<host>:3065` no navegador: a primeira visita guia o **cadastro do administrador**; depois de entrar, crie uma API key na página "Gateway Keys" para os clientes — `http://<host>:3065/v1` é o endpoint compatível com OpenAI (sem nenhuma chave ele recusa o encaminhamento). Todo o estado (banco SQLite / configuração / logs) fica em um único volume `./data`.

Para quem usa compose (há imagens amd64 e arm64):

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

Variáveis de ambiente (todas opcionais):

| Variável | Descrição |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | Predefine o administrador e a senha (a senha vai em texto puro e é transformada em hash na inicialização). Sem isso, use o cadastro no painel |
| `AGENT2API_PANEL_PORT` | Painel em porta separada: ao definir, o painel (interface + `/api/*`) escuta só nessa porta e basta mapear a porta principal publicamente para manter o plano de gerenciamento interno (vincule a porta do painel ao loopback, como `127.0.0.1:3066:3066`) |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | Endereço de escuta (padrão `0.0.0.0`) / porta (padrão `3065`) |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | Caminhos da cadeia de certificados PEM e da chave privada sem senha. Defina ambos para usar HTTPS no gateway e no painel sem mudar as portas. Deixe ambos vazios para usar HTTP. Se faltar um ou a leitura falhar, o servidor não inicia. |
| `AGENT2API_TRUSTED_PROXIES` | Lista branca de IPs/CIDRs de proxies reversos confiáveis separados por vírgula (ex.: bridge padrão do Docker `172.17.0.1/32` ou sub-rede interna `172.16.0.0/12`). Vazia por padrão (cabeçalhos de encaminhamento são ignorados); quando o par direto corresponde, o IP do cliente é resolvido da direita para a esquerda em `X-Forwarded-For`. Obrigatória atrás do Nginx ou outro proxy reverso para evitar que o bloqueio de força bruta bloqueie o IP da bridge |
| `AGENT2API_IP_WHITELIST` | Regras somente leitura da lista branca global de IPs (IP/CIDR separados por vírgula, ex.: `10.0.0.0/8,203.0.113.5`). Mescladas às regras do banco e exibidas como somente leitura no painel |
| `AGENT2API_IP_WHITELIST_DISABLE` | Defina como `1` / `true` / `on` para ignorar temporariamente a lista branca global de IPs (apenas para desbloqueio emergencial; remova e reinicie após corrigir as regras) |
| `AGENT2API_PANEL_ENTRY` | Define um caminho de entrada segura para o login do painel (6–64 caracteres entre letras, dígitos, `-`, `_`, ex.: `my-panel-8a3f`). Acessos fora de `/<entrada>` recebem 404; exibido como somente leitura no painel |
| `AGENT2API_PANEL_ENTRY_DISABLE` | Defina como `1` / `true` / `on` para ignorar temporariamente a entrada segura de login (recuperação emergencial caso esqueça o caminho; remova e reinicie depois) |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | Sobrescreve se chaves de API irrestritas podem acessar endpoints de gerenciamento comuns com o login de administrador ativo (`1`/`true`/`0`/`false`). Segue o painel (desativado por padrão) quando ausente; configurações críticas de segurança sempre exigem sessão de administrador |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | Tamanho máximo do corpo de uma requisição de inferência em bytes (inteiro positivo, sem limite por padrão). Requisições maiores recebem HTTP 413. |
| `AGENT2API_ALLOW_NO_KEY` | `1` desativa o fail-closed (serve `/v1` mesmo sem chave configurada — só para redes internas) |
| `AGENT2API_CAPTCHA_ENABLED` | Widget de verificação humana na tela de login: `1` ativado (padrão), `0` desativado |
| `TZ` | Fuso horário do processo do contêiner (padrão `Asia/Shanghai`). Cortes diários de relatório/registro de requisições, aquecimento de contas, relatório diário de créditos, janelas de uso/limite de chaves e retenção de logs seguem esse valor. Fora da China, defina explicitamente (ex.: `UTC`); alterá-lo desloca todos esses limites diários |
| `AGENT2API_SELF_UPDATE` | Ponto de atualização dentro do contêiner: `1` ativado por padrão (o painel oferece "Baixar e atualizar"); `0` desativa e deixa apenas a atualização manual |
| `AGENT2API_IMAGE_CACHE_MB` | Limite do cache em memória de download das imagens geradas (MiB, padrão `128`, faixa 8–4096). Valores inválidos ou fora da faixa voltam ao padrão |
| `AGENT2API_IMAGE_COMPRESS_CACHE_MB` | Limite do cache em memória do resultado da compactação de imagens de sessão (MiB, padrão `128`, faixa 8–4096, mesmas regras) |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Limite do pool de processos ociosos do Antigravity `agy acp` (padrão `4`, faixa 0–64; `0` encerra processos ociosos logo após o uso) |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Tempo limite de ociosidade para reciclagem de processos Antigravity `agy acp` (segundos, padrão `180`, faixa 10–3600) |
| `AGENT2API_SAFEGUARDS_ENABLED` | Ativa a verificação de segurança no servidor para o Auto mode do Claude Code: padrão `0` (desativado), defina `1` para ativar (as configurações salvas no painel têm prioridade sobre variáveis de ambiente) |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Modelo classificador para a verificação de segurança do Auto mode do Claude Code (qualquer modelo, alias ou grupo de rota ativo no gateway; recomenda-se modelo leve; configurações do painel têm prioridade) |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Tempo limite por revisão de segurança do Auto mode do Claude Code (segundos, padrão `20`, faixa 5–120; configurações do painel têm prioridade) |

As atualizações de software e plugins consultam versões e baixam pacotes somente pelo [site oficial do Agent2API](https://agent2api.dev/downloads). Fontes personalizadas e aceleradores do GitHub não são mais aceitos, e nenhum token do GitHub é necessário. O proxy de saída para acessar o site pode ser escolhido nas configurações de atualização.

Compilar a partir do código: clone o repositório e rode `docker compose up -d --build` (a imagem contém apenas o gateway e o painel, sem toolchain Rust).

### Uso de memória

O gateway da imagem (alvos Linux) já vem com o alocador jemalloc embutido. Em execuções longas e com vários encaminhamentos de contas em paralelo ele fragmenta bem menos que o alocador do sistema, e o RSS deixa de subir aos poucos — que é justamente onde máquinas com pouca memória costumam travar ou ser mortas por OOM.

Em máquinas com pouca memória, vale limitar a memória do contêiner: ao ultrapassar, o kernel mata o processo e o `restart: unless-stopped` o levanta de novo — o resultado é "um reinício" em vez de derrubar o host (ou outros serviços na mesma máquina).

```bash
# docker run
docker run -d --name agent2api --restart unless-stopped --memory=1g \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

No compose, adicione `mem_limit: 1g` ao serviço (há um exemplo comentado no `docker-compose.yml`); em swarm ou `docker compose --compatibility`, use `deploy.resources.limits.memory`. Encare o 1g como ponto de partida e ajuste à sua concorrência.

Os dois caches de imagem mantidos em memória podem ser reduzidos por variável de ambiente (128 MiB cada por padrão): `AGENT2API_IMAGE_CACHE_MB` (cache de download das imagens geradas) e `AGENT2API_IMAGE_COMPRESS_CACHE_MB` (cache do resultado da compactação de imagens de sessão). Valores inválidos ou fora da faixa voltam ao padrão e nunca impedem a inicialização.

Ajustes de alocador glibc como `MALLOC_ARENA_MAX=2` só fazem sentido em builds **sem** jemalloc (imagens antigas, servidor compilado por você, desktop); esta imagem não precisa disso.

**Diferenças de recursos no painel web** (decorrem de "não haver cliente de desktop local"): login pela web (WorkBuddy / Qoder / Cline), código por SMS e credenciais coladas funcionam plenamente; logins pela web que exigem callback nesta máquina (AutoClaw / CatPaw / Accio / CodeArts / Trae) e a "importação do estado de login local" não estão disponíveis — use credenciais coladas. Com o desktop e a opção de expor o painel ativadas, abrir no navegador mostra as mesmas diferenças: uma interface, um conjunto de regras.

### Atualização dentro do contêiner (opcional)

A página Atualização de software pode aplicar atualizações dentro do contêiner. Ela baixa `agent2api-server-linux-<arch>.tar.gz` do site oficial, verifica o SHA-256 publicado no site, substitui o executável e `ui/` e encerra o processo de forma segura. A política de restart inicia novamente o mesmo contêiner. O recurso é controlado por `AGENT2API_SELF_UPDATE` (`1` no Dockerfile); use `0` para atualizar apenas manualmente.

O mesmo `agent2api-server-linux-<arch>.tar.gz` também é o pacote de instalação do [servidor Linux](#linux-systemd): os itens `agent2api-server` e `ui/` são exatamente o que a cadeia de atualização lê pelo nome, e ele ainda traz `install.sh` / `agent2api.service` / `agent2api.env.example`. A cadeia de atualização lê apenas os dois primeiros (o resto é descartado — veja `selfupdate::extract_bundle`), então um artefato serve aos dois propósitos: extrair e substituir dentro do contêiner, extrair e rodar `install.sh` em máquina física.

Atenção ao custo: depois de uma atualização interna, a tag da imagem e a versão realmente em execução **divergem** (`docker inspect` continua mostrando a tag antiga), e `docker compose pull && up -d` recria o contêiner na versão embutida na imagem. Se você quer versões fixas, deixe esse caminho desativado.

## Verificação e conexão do cliente

Com o gateway no ar, use curl para confirmar a conectividade (coloque em `model` qualquer nome que exista de fato em `GET /v1/models`):

```bash
curl http://127.0.0.1:3065/health
curl http://127.0.0.1:3065/v1/models

curl http://127.0.0.1:3065/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"你好"}],"stream":true}'
```

Exemplo de integração de cliente (SDK de Python):

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:3065/v1", api_key="sk-local")
resp = client.chat.completions.create(
    model="deepseek-v4.1-flash",     # o provedor que tiver o modelo — veja GET /v1/models
    messages=[{"role": "user", "content": "你好"}],
)
print(resp.choices[0].message.content)
```

**Páginas no navegador** (uma interface web própria, …) que chamam este endpoint com `fetch` esbarram no preflight cross-origin — o gateway **não** responde CORS por padrão, então o preflight cai na verificação de API key e recebe 401. Duas saídas: ① ative "Segurança → Acesso cross-origin do gateway" nas Configurações (origem `*`; com `*` qualquer página pode acionar o seu gateway, então configure também uma "Gateway Key"); ② coloque a página na mesma origem — sirva-a de um pequeno servidor estático local que faz proxy reverso de `/v1` para `127.0.0.1:3065`.

<a id="acesso-pela-rede-local"></a>

## Acesso pela rede

O aplicativo desktop escuta apenas em `127.0.0.1` por padrão. Em "Configurações → Gateway → Acesso pela rede", ative "Permitir que outros dispositivos acessem o gateway" para escutar em todas as interfaces IPv4 (`0.0.0.0`). **Isso não restringe o acesso à rede local nem expõe o gateway automaticamente à internet**. O alcance real depende de rotas, encaminhamento de portas e firewall. A interface exibe separadamente os endereços da API e do painel web desta máquina. Use um endereço alcançável pelo dispositivo que vai se conectar; o endereço exibido não garante acesso pela internet. É necessário registrar um administrador do painel antes. A API de gerenciamento exige uma sessão de administrador ou chave do gateway; chamadas à API exigem uma chave ativa, criada automaticamente como padrão se necessário. O painel web fica desativado por padrão. Alterar qualquer uma das opções exige reiniciar o aplicativo.

Os pacotes desktop incluem os recursos `ui/` do painel web. Ao ativar "Também expor o painel de gerenciamento web", dispositivos que alcançam o gateway podem abrir o painel no navegador e entrar. O alcance de acesso é o mesmo do gateway. Desativar essa opção apenas interrompe o fornecimento da interface web; o encaminhamento da API e o gerenciamento desktop local continuam disponíveis. **A janela desktop usa uma sessão local independente e não exige um login web adicional**. O acesso pelo navegador exige uma conta de administrador.

### Proxy reverso (Nginx)

Ao expor o painel ou o gateway atrás do Nginx, aumentar apenas `proxy_read_timeout` não basta:

- **Desative buffering e gzip em `/api/panel/events`**: o servidor envia um heartbeat a cada 15 segundos e já define `X-Accel-Buffering: no` e `Cache-Control: no-cache, no-store, no-transform`, mas se o Nginx estiver com `gzip on` (ou houver uma CDN/proxy à frente comprimindo ou fazendo buffer), os pequenos blocos SSE podem ficar retidos até o frontend expirar e reconectar em loop.
- **Encaminhe `/health` sem alterações**: o painel verifica periodicamente o JSON retornado por `/health`. Se o proxy bloquear, reescrever ou deixar de encaminhar `/health`, o aviso de desconexão aparecerá repetidamente no topo. Em implantações com portas separadas (`AGENT2API_PANEL_PORT`), a porta do painel também serve `/health` (versões `3.6.3` e anteriores não montavam `/health` na porta do painel, exigindo encaminhar `location = /health` para a porta do gateway no proxy reverso do painel).
- **Preservar o IP real do cliente (obrigatório atrás de proxy reverso)**: por padrão, o gateway usa apenas o endereço TCP direto e ignora `X-Forwarded-For` / `X-Real-IP` para evitar falsificação. Além disso, o bloqueio automático por falhas consecutivas de login fica ativado por padrão e isenta apenas endereços loopback (`127.0.0.1` / `::1`). Em **rede bridge do Docker + Nginx** sem lista branca configurada, todo o tráfego aparece vindo do IP da bridge (como `172.17.0.1`), e ao atingir o limite de falhas todos os usuários atrás do proxy — inclusive o administrador — ficam bloqueados. Defina `AGENT2API_TRUSTED_PROXIES` no processo do gateway (ex.: `127.0.0.1/32` na mesma máquina, `172.17.0.1/32` para a bridge padrão do Docker, ou o IP/CIDR real do proxy em redes personalizadas; cadeias com múltiplos saltos são removidas da direita para a esquerda e `X-Real-IP` não é usado isoladamente) e garanta que o Nginx encaminhe `X-Forwarded-For`. Inclua apenas proxies sob seu controle e nunca use `0.0.0.0/0`.

Configuração de referência:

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

# Fluxo SSE do painel: desative buffer e gzip para enviar heartbeats imediatamente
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

> Se houver outra CDN, WAF ou proxy reverso à frente do Nginx, desative também o buffering e a compressão para `/api/panel/events` (e para os endpoints de streaming em `/v1/`).
>
> **Como recuperar se o IP da bridge do Docker já foi bloqueado?**
>
> 1. **Recomendado (sem mexer no banco)**: adicione `AGENT2API_TRUSTED_PROXIES` ao contêiner (por exemplo `172.17.0.1/32`), confirme que o Nginx encaminha `X-Forwarded-For` e reinicie o contêiner. O gateway passará a identificar o seu IP real, permitindo entrar imediatamente e desbloquear o IP antigo da bridge em Configurações → Segurança → Lista negra de IPs e proteção contra força bruta.
> 2. **Limpeza emergencial da lista negra**: os bloqueios ficam salvos na tabela `kv` do banco `agent2api.db` (chave `panelIpBlacklist`), portanto apenas reiniciar não remove o bloqueio. Se não puder ajustar o proxy agora, pare o contêiner/serviço, apague esse registro e inicie novamente (contas, chaves do gateway e logs não são afetados):
>
>    ```bash
>    docker compose stop
>    sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpBlacklist';"
>    docker compose start
>    ```
>
>    Configure `AGENT2API_TRUSTED_PROXIES` assim que possível para evitar novos bloqueios.
>
> **Como recuperar se ficar bloqueado pela lista branca global de IPs?**
>
> 1. **Recomendado (desvio temporário)**: defina `AGENT2API_IP_WHITELIST_DISABLE=1` no serviço ou contêiner e reinicie para ignorar temporariamente a lista branca. Entre no painel, ajuste ou desative as regras em Configurações → Segurança → Lista branca global de IPs, e depois remova a variável e reinicie novamente.
> 2. **Limpeza pelo banco**: a lista branca fica salva na tabela `kv` de `agent2api.db` (chave `panelIpWhitelist`). Pare o serviço/contêiner, execute `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpWhitelist';"` e inicie novamente (contas, chaves do gateway e logs não são afetados).
>
> **Como recuperar se esquecer a entrada segura de login?**
>
> 1. **Recomendado (desvio temporário)**: defina `AGENT2API_PANEL_ENTRY_DISABLE=1` no serviço ou contêiner e reinicie para ignorar temporariamente a entrada segura. Entre no painel, consulte, altere ou desative em Configurações → Segurança → Entrada segura do painel, e depois remova a variável e reinicie novamente.
> 2. **Limpeza pelo banco**: a entrada segura fica salva na tabela `kv` de `agent2api.db` (chave `panelSafeEntry`). Pare o serviço/contêiner, execute `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelSafeEntry';"` e inicie novamente (contas, chaves do gateway e logs não são afetados).

## Celular

Há três formas — escolha a que precisar:

| Forma | Como instalar | Indicada para |
| --- | --- | --- |
| **Navegador / PWA** | Abra `/m` no navegador do celular; opcionalmente "Adicionar à tela inicial" | Consulta rápida, sem instalar nada, opção mais simples no iPhone |
| **APK Android** | Instale `Agent2API-<versão>.apk` pela [página de downloads](https://agent2api.dev/downloads) ou pelo Release | Ícone na tela inicial, tela cheia, vários servidores |
| **IPA iOS** | Instale `Agent2API-<versão>.ipa` pela [página de downloads](https://agent2api.dev/downloads) ou pelo Release (não assinado — você reassina) | Ícone na tela inicial, tela cheia |

As três rodam o mesmo código de interface. A diferença é quem serve a página: o PWA é servido pelo gateway (então "também expor o painel de gerenciamento web" precisa estar ligado), enquanto o APK / IPA levam a interface dentro do pacote (então conseguem abrir a interface offline e não precisam dessa opção).

### Pré-requisitos (por forma)

**Desktop (Windows / macOS / Linux)**: ative primeiro o acesso pela rede. Navegador / PWA também exige o painel web.

1. "Configurações → Gateway → Acesso pela rede → Permitir que outros dispositivos acessem o gateway" — permite conexões de outros dispositivos, conforme as configurações de rede e firewall. Registre um administrador do painel antes; uma chave padrão será criada automaticamente se não houver nenhuma chave do gateway ativa.
2. "Configurações → Gateway → Acesso pela rede → também expor o painel de gerenciamento web" — serve a pasta estática `ui/`. **Necessária para a forma navegador / PWA** (`/m` é servido pelo gateway, então retorna 404 enquanto esta opção estiver desligada). **O APK / IPA não precisam dela** (a interface está no pacote), mas ainda precisam da opção 1 — sem ela o gateway escuta apenas em `127.0.0.1` e o celular não alcança.

Ambas exigem reinício para valer.

**Servidor / Docker**: nenhuma opção extra — as duas formas já escutam em todos os adaptadores e servem `ui/` por padrão (`AGENT2API_UI_DIR=/app/ui` está fixo no Dockerfile). Basta que a porta do contêiner ou do serviço seja alcançável pela rede local. Se você definiu `AGENT2API_HOST=127.0.0.1` manualmente, mude para `0.0.0.0`; se `AGENT2API_UI_DIR` apontar para um diretório inexistente, o painel retorna 404 mas a API continua funcionando.

### Abrir no celular (navegador / PWA)

`http://<IP da rede local da máquina que roda o gateway>:3065/m`

No desktop, é o endereço mostrado no painel de configurações acima (por exemplo `192.168.1.23`) — troque o `/v1` final por `/m`. Para Docker / servidor use o IP da rede local do host e a porta mapeada.

A primeira visita redireciona para a página de login; entre com o administrador do painel e ela volta automaticamente para a interface móvel. Se ainda não houver administrador, a página de login pede para criar um.

### Instalar o APK (Android)

Na primeira execução aparece uma tela "Servidores". São três passos:

1. Toque em "Adicionar" e informe o `IP ou domínio:porta` do gateway (por exemplo `192.168.1.23:3065`). O protocolo pode ser `http://` ou `https://` (http é assumido se omitido); sem porta, http usa 3065 e https usa a 443 padrão;
2. Toque em "Conectar e salvar" — ele testa o gateway antes, então endereço errado ou gateway sem acesso pela rede são reportados ali mesmo;
3. Aparece a página de login. Informe a conta de administrador e a senha deste gateway (se ainda não houver administrador, vira "Criar conta de administrador").

**Vários servidores**: toque em "Adicionar" de novo. Cada servidor guarda o próprio login — trocar não exige entrar de novo, e voltar também não. O ponto de entrada é "Configurações → Servidores"; toque em uma linha para trocar. **A página de login também tem "Trocar de servidor"**, então depois de sair da conta (ou ser desconectado) você não precisa entrar de novo só para chegar a essa lista.

**Limitações conhecidas do APK**:

- Sem esquema, usa um endereço `http://` de rede local em texto claro. O risco é "interceptável na mesma rede local"; o gateway em si continua exigindo login de administrador. Para eliminar isso, configure TLS no gateway (HTTPS nativo, proxy reverso ou túnel) e informe um endereço `https://` — o esquema é preservado como digitado, e um certificado inválido faz o teste de conexão falhar na hora.
- A interface segue a versão do APK, não a do gateway. Se uma atualização do gateway adicionar telas novas, é preciso um APK mais novo para vê-las; mudanças apenas de dados não são afetadas.

### Instalar o IPA (iOS)

O `Agent2API-<versão>.ipa` do Release é **não assinado por padrão** — a Apple não permite que desenvolvedores distribuam apps instaláveis livremente, então um pacote não assinado precisa ser reassinado uma vez com o seu Apple ID. Três caminhos:

| Caminho | Requer | Validade |
| --- | --- | --- |
| **AltStore / SideStore / Sideloadly** | Um computador (na primeira vez) + Apple ID gratuito | 7 dias, depois reassinar |
| **Apple Developer Program** | US$ 99/ano, certificado e perfil de provisionamento próprios | 1 ano |
| **App Store / TestFlight** | US$ 99/ano + revisão | Longo prazo |

Para fazer sideload: arraste o `.ipa` para o AltStore (ou SideStore), reassine com seu Apple ID e instale. Contas gratuitas têm limite de 3 apps simultâneos e exigem reassinatura a cada 7 dias.

**Se você só quer consultar o gateway pelo iPhone, basta abrir `/m` no Safari e "Adicionar à tela inicial"** — não precisa do IPA e evita a reassinatura.

**Limitações conhecidas do IPA**:

- **Atualização dentro do app abre o download**: o iOS não permite que um app baixe e instale código executável diretamente, então "Verificar atualizações" nas configurações exibe o botão "Baixar IPA" (baixando o `.ipa` direto da CDN oficial para reassinar via AltStore / SideStore ou certificado próprio) e o link para a página oficial de downloads, em vez de instalar internamente como no Android. A forma PWA atualiza pelo Service Worker — basta recarregar.
- Gateways `http://` em texto claro: o `Info.plist` já relaxa o ATS e declara o uso de rede local. Na primeira conexão o sistema pede "permitir acesso à rede local" — é obrigatório aceitar, senão toda requisição falha sem explicação visível.
- O resto é igual ao APK: a interface segue a versão do pacote e o esquema padrão é http.

### Adicionar à tela inicial (navegador / PWA)

Opcional — dá tela cheia sem barra de endereço. A interface móvel oferece o ponto de entrada em "Configurações → Instalar como app":

- **Android / Chrome**: toque em "Adicionar à tela inicial" nas configurações (abre o diálogo de instalação do sistema); ou use o menu → "Adicionar à tela inicial" / "Instalar app"
- **iOS / Safari**: o Safari não tem API de instalação, então a página de configurações mostra o passo a passo — Compartilhar → "Adicionar à Tela de Início"

Abrir pelo ícone da tela inicial leva direto à página inicial móvel. Quando já está rodando numa janela independente, a página de configurações mostra "Instalado".

Quando há uma nova versão, uma barra "Reiniciar e atualizar" surge na parte de baixo: após a atualização do gateway a nova interface já foi baixada e um toque alterna para ela (ignorar não atrapalha o uso atual — passa a valer na próxima abertura).

> **Por que não há app nativo nem pacote na loja**: a interface móvel sempre fala com um gateway rodando em **outra máquina** (o gateway precisa ler os logins dos clientes daquela máquina e gravar seus arquivos de configuração — não pode rodar num celular). É fundamentalmente "acesso remoto a um serviço HTTP", e o navegador é o veículo certo: autenticação de mesma origem, sem instalação, e atualiza junto com o gateway. A forma PWA acrescenta tela cheia e ícone na tela inicial, então parece um app nativo.
>
> **Service Worker (shell offline) só funciona em `https` ou `localhost`**: o acesso pela rede local usa `http://<IP>`, onde os navegadores não oferecem SW, então a interface móvel não abre offline. É uma restrição de segurança do navegador, não um recurso ausente — no uso normal o gateway está online, então não faz diferença.

### O que pode e não pode fazer

| Pode | Não pode (use o app de desktop) |
| --- | --- |
| Relatórios, status das contas, saldos, logs de requisições, logs de execução | Adicionar contas (QR / colar token / importar login do cliente) |
| Ativar/desativar contas, atualizar credenciais, excluir contas | Editar credenciais, proxy ou regras de limite de uma conta |
| Check-in com um toque, ver histórico de check-in | Resgatar recompensas de integração e planos individualmente |
| Ativar/desativar modelos, filtrar por provedor | Editar mapeamentos de modelo, níveis de raciocínio, flags de capacidade |
| Copiar gateway keys, ativar/desativar keys | Criar keys, definir listas de provedores/modelos permitidos |
| Adicionar, editar e excluir proxies HTTP / SOCKS5 manuais; sincronizar endpoints do EasyClash; ativar/desativar e testar conectividade | — (assinaturas de proxy e o kernel integrado foram descontinuados) |
| Ativar/desativar tarefas agendadas, alterar intervalos | Alterar porta, roteamento, retry, timeouts, retenção de dados |
| Consultas rápidas do assistente (saldos / modelos duplicados / uso de hoje / contas limitadas) | Conversa livre e chamada de ferramentas do assistente |
| Ver status do takeover de Agent, restaurar | Reescrever configurações de clientes (um celular não lê arquivos locais) |

A barra lateral do desktop tem uma entrada "Abrir no celular" no rodapé que leva à mesma página.
