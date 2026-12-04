# Notificações próprias (silenciar o Windows + pop-up do RenanDock)

- Nível: 2 (mexe no registro do Windows e cria uma janela nova de pop-up; não cabe numa sessão)
- Etapa: 7 de 7 Entregar e retro (rodada 2: menu ⋯, aba Notificações, correções)
- Próximo passo: QA e merge do PR da rodada 2 · com você
- Branch e PR: PR #6 (v1.0.11), correções da prova e PRs #12–#18 mesclados até v1.0.22 (04/12/2026) · rodada 2 em `claude/14f2d954-ky6m42`
- Protótipo: A (cartões no centro, acima do dock, barrinha de 5 s) + botões "Só sino"/"Ignorar app" do C no hover
- Go: 03/12/2026 16:17 por Renan (clique no card)
- PROD: não se aplica (app desktop; release automático no merge da `main`)
- Atualizado: 04/12/2026

## Decisões
| Data | Decisão | Por quê | Quem decidiu |
|---|---|---|---|
| 03/12/2026 | Silenciar pop-ups do Windows por app (`ShowBanner=0` em `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AUMID>`), com lista de exceções e restauração do valor original | Reversível e documentado; a notificação continua na lista, então o RenanDock ainda a lê. O Não Perturbe global usa API não documentada | Renan |
| 03/12/2026 | Primeiro PR = silenciar + pop-up próprio, com regra por app: mostrar / só sino / ignorar | Entrega o valor inteiro sem histórico em disco | Renan |
| 03/12/2026 | Devolver os pop-ups do Windows ao sair; calar de novo ao abrir; se travar, devolver na próxima abertura | Com o RenanDock fechado, nenhuma notificação pode ficar invisível | Renan |
| 03/12/2026 | Exceções padrão: chamadas (Teams, WhatsApp) e Relógio/alarmes continuam no pop-up do Windows | Precisam dos botões Atender/Adiar, que o nosso pop-up não aciona | Renan |
| 03/12/2026 | Pop-up acima do dock, empilha até 3, some em 5 s, pausa no hover; clique abre o app; X ou Esc fecha; depois vai para o sino | Comportamento conhecido, sem prender a tela | Renan |
| 03/12/2026 | App sem regra recebe "mostrar pop-up" | Igual ao Windows hoje; o usuário rebaixa depois | Renan |
| 03/12/2026 | Protótipo A + botões de regra do C no hover | Escolha no card | Renan |
| 04/12/2026 | Botões "Só sino"/"Ignorar app" atrás de um ⋯ ao lado do X; o texto do cartão fica no hover | Eram clicados sem querer: tomavam o lugar do texto no hover, onde se clica para abrir o app | Renan (card) |
| 04/12/2026 | Aba própria Configurações > Notificações com tempo na tela, tamanho, tema e máximo empilhado; sino, pop-ups, posição e lista de apps saem da aba Dock | Pedido do Renan | Renan (card) |
| 04/12/2026 | Tema claro/escuro = cartão sólido sem vidro; vidro continua o padrão | O vidro segue o fundo; forçar a cor do texto sobre ele daria contraste ruim | Claude (assumido) |
| 03/12/2026 | Assumi: switch `dock_own_popups` desligado por padrão; "ignorar" = sem pop-up e fora do sino do RenanDock | Não calar o Windows de quem só atualizou; ignorar precisa diferir de só sino | Claude (assumido) |

## Base existente (lida)
- `crates/rf-win/src/toasts/` lê a lista (`UserNotificationListener`, sem identidade de pacote, sem evento push), remove e limpa; `hint.rs` vigia a pasta de notificações (settle 800 ms, intervalo mínimo 3 s).
- `crates/rf-app/src/dock/notif_*.rs`: painel do sino; setting `dock_own_notifications`.
- `crates/rf-win/src/toast_post.rs`: toasts do próprio RenanDock (o Ferry) — também passariam a ser silenciados se não forem exceção.

## Riscos conhecidos
- Botões e resposta rápida de outro app não podem ser acionados; o clique só abre o app pelo AUMID.
- Atraso: com os tempos atuais do hint, 0,8 a 3 s depois do original (estimativa; reduzir para o caminho do pop-up).
- RenanDock fechado ou travado com banners silenciados = notificações invisíveis até restaurar.
- Prova só em Windows (notebook `Betinhos-Renan`); esta máquina é Linux. Build e testes no CI.

## Tarefas e provas
| # | Tarefa | Depende de | Cenário (ação → resultado) | Prova | Nível | Resultado |
|---|---|---|---|---|---|---|
| 1 | `rf_win::toasts::banners`: ler/gravar `ShowBanner` por AUMID, diário, restaurar; plano puro (o que calar/restaurar) com registro atrás de trait | — | 1, 7, 8, 9 | testes unitários com registro falso (CI Windows) | 4 | provado no runner Windows (ui-proof): 3 de 3 calados; corrigido AUMID em forma de caminho (calava a chave errada) |
| 2 | Regras e settings: `dock_own_popups`, `notif_rules`, exceções padrão por AUMID, ciclo de vida no dock (calar ao abrir, restaurar ao sair/stop/fim de sessão, recuperar diário) | 1 | 1, 7, 8, 9, 10, 12 | testes da regra + notebook: `reg query` antes/depois de abrir e de sair | 5 | provado no runner: sair, processo morto e reabrir devolvem o registro igual ao de antes |
| 3 | Leitor de notificações novas: diferença de ids com os já vistos, 1ª leitura não dispara, caminho rápido sem o intervalo de 3 s; cala AUMID novo | 1, 2 | 2, 3 (tempo), 6 | testes puros + log de latência no notebook | 4/5 | provado no runner após correção: a pasta não avisava (Server 2025); leitura de segurança a cada 2 s; pop-up 0,8 a 2,8 s depois |
| 4 | Janela de pop-up (A + hover C): pilha de 3, 5 s, pausa no hover, clique abre app, X/Esc, botões de regra | 2, 3 | 3, 4, 5 | print e gravação no notebook com notificação de teste (`toast_post`/PowerShell) | 5 | provado no runner (prints em `prints/`): simples, 3 empilhados, pausa no hover; corrigido cartão antigo apagado no hover |
| 5 | Sino respeita "ignorar"; tela de configurações com a lista de apps e regras; textos tr/en | 2 | 6, 11 | testes de `dock_page` + print no notebook | 5 | tela de Configurações > Dock provada no runner; textos pt-BR faltavam (corrigido) |

## Pendências e fora de escopo
- Esc não fecha o pop-up: a janela nunca recebe teclado (não rouba foco). Saídas reais: X, clique e o tempo. Spec corrigida (cenário 4).
- Resolvido na rodada 2: notificação que chegava logo após fechar o painel do sino não virava pop-up (`toasts::fresh_since`).
- Resolvido na rodada 2: com o painel aberto, app novo ficava com o pop-up do Windows (o painel agora chama `banner_life::silence_new`, uma vez por app).
- Resolvido na rodada 2: lista de apps sem `Windows.SystemToast.*` (salvo se tiver regra).
- Sem blur de vidro por cartão (fundo sólido 94 %); escala 0,96 virou largura 4 % menor (GPUI sem transform).
- Revisão Opus: 8 achados corrigidos em 15f3e7f5 (corrida no fim de sessão, acesso na página, diário corrompido, pânico, recuperação sem ilha direita, app já calado vira "só sino", acesso oscilante, exceções Vincular ao Celular/Zoom/Discord).
- Qualidade antes do PR: 2 passadas de simplificação (ee561dd3: código morto, `put_back`/`save_remaining`, `now_ticks`); sem skill de framework para Rust/GPUI; code-review high: 2 achados corrigidos (pop-up repetido após falha de acesso; "Limpar tudo" apagava apps ignorados do Windows).
- Code-review (nit): após uma leitura sem acesso, só a próxima leitura restaura os banners. Já coberto: com os pop-ups ligados há leitura de segurança a cada 2 s (`FAST_BACKSTOP`), e o painel lê a cada 2 s; a 2ª leitura sem acesso restaura. Sem mudança.
- Ponto fraco aberto: dock travado (sem morrer) mantém os banners calados; o diário só restaura na próxima abertura. Alternativa: watchdog. Fora desta rodada.
- Histórico guardado e agrupamento avançado (fora do 1º PR).

- Teste no notebook Betinhos-Renan (1.0.13, sem as correções) em andamento por agente.

## Retro
-
