# Spec: notificações próprias

## Objetivo
O RenanDock cala os pop-ups do Windows (por app, com exceções) e mostra os seus próprios, acima do dock, com regras por app.

## Fora de escopo
- Acionar botões ou resposta rápida da notificação de outro app (o Windows não permite).
- Histórico guardado em disco, agrupamento novo, som próprio.
- Não Perturbe global do Windows.
- macOS (`crates/rf-mac`).

## Cenários de aceite (ação → resultado)
1. Ligar "Usar os pop-ups do RenanDock" → para cada app em `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AUMID>` que não é exceção, `ShowBanner` vira `0`; o valor anterior (ou "não existia") fica no diário.
2. App não calado manda notificação (1ª vez, AUMID novo) → o RenanDock cala esse AUMID na hora; da 2ª em diante só aparece o nosso pop-up.
3. Notificação nova de app com regra "mostrar" → cartão acima do dock em até ~1 s (estimativa), empilha até 3 (os mais velhos esmaecidos), some em 5 s com a barrinha; o mouse em cima pausa.
4. Clique no cartão → abre o app (`shell:AppsFolder\<AUMID>`) e o cartão fecha. X → fecha (Esc não: a janela nunca recebe o teclado, para não roubar o foco). Em todos os casos a notificação continua no sino.
5. Mouse no cartão → aparece o botão ⋯ ao lado do X (o texto continua). Clicar no ⋯ → "Só sino" e "Ignorar app" tomam o lugar do texto; clicar num deles grava a regra do app e fecha o cartão. O mouse sair do cartão fecha o menu. (Antes os dois botões apareciam só com o hover, onde se clica para abrir o app, e eram clicados sem querer.)
6. Regra "só sino" → sem pop-up; conta no ponto do sino. Regra "ignorar" → sem pop-up e fora do sino do RenanDock (continua na central do Windows).
7. Exceções (Teams, WhatsApp, Relógio, e o próprio RenanDock) → `ShowBanner` não é tocado; o pop-up do Windows continua e o RenanDock não mostra o seu.
8. Sair do RenanDock (Sair, `stop`, fim de sessão) → cada `ShowBanner` volta ao valor do diário; o diário é apagado.
9. RenanDock morto à força ou travado → na próxima abertura, o diário existe: primeiro restaura tudo, depois cala de novo.
10. Desligar o switch → restaura na hora; nada de pop-up próprio.
11. Configurações > Notificações (aba própria, depois de Área de trabalho) → usar o sino, usar os pop-ups, posição, tempo na tela (3/5/8/10 s ou até eu fechar), tamanho (pequeno/médio/grande), tema (vidro/claro/escuro), máximo empilhado (1–5) e a lista dos apps vistos (sem `Windows.SystemToast.*`, salvo com regra), cada um com: Mostrar pop-up / Só sino / Ignorar / Pop-up do Windows (exceção).
13. Notificação que chega logo depois de fechar o painel do sino → vira pop-up (a 1ª leitura depois do painel anuncia o que foi criado depois que ele fechou).
14. Painel do sino aberto e app nunca visto manda notificação → o app é calado a partir da leitura do painel (cada app uma vez).
12. Sem acesso às notificações (`Access` ≠ `Allowed`) → nada é calado (senão as notificações sumiriam); a tela diz isso e leva à página de privacidade.

## Dados
- `settings.toml` (`%APPDATA%\renandock`): `dock_own_popups: bool` (padrão desligado; o usuário liga), `notif_rules: { AUMID → show | bell | ignore | windows }`. App sem regra = `show`. Exceções padrão gravadas como `windows` quando o app é visto pela 1ª vez, por padrão de AUMID (Teams, WhatsApp, `Microsoft.WindowsAlarms`, `velopack.renandock`).
- Diário: `%APPDATA%\renandock\banners.json` = lista de `{ aumid, antes: 0 | 1 | ausente }`. Sem texto de notificação, nunca.
- O texto das notificações só vive na memória (mesma regra de privacidade de `toasts/mod.rs`).

## Quem depende do que muda
- `rf_win::toasts::hint` (ponto do sino): o leitor de notificações novas reaproveita o mesmo sinal; o ponto tem de continuar certo (cenário 6). O intervalo mínimo de 3 s não vale para o caminho do pop-up.
- `toast_post.rs` (Ferry): AUMID do RenanDock é exceção, senão as perguntas do Ferry sumiriam (cenário 7).
- `notif_view.rs` (painel do sino): passa a esconder os apps "ignorar".
- `dock_page.rs` / `settings.rs` / `locales/*.json`: textos novos com chave `tr` e `en` (padrão do projeto).

## Irreversível
Nada. O registro é do usuário (HKCU) e volta pelo diário; o pior caso (diário perdido) é o usuário religar os banners em Configurações > Notificações.
