# Notificações próprias (silenciar o Windows + pop-up do RenanDock)

- Nível: 2 (mexe no registro do Windows e cria uma janela nova de pop-up; não cabe numa sessão)
- Etapa: 2 de 7 Protótipo
- Próximo passo: escolher a variação do pop-up · com você
- Branch e PR: t3/controle-notificacoes-windows (base `main` 467fb2f2) · ainda não
- Protótipo: pendente
- Go: pendente
- PROD: não se aplica (app desktop; release automático no merge da `main`)
- Atualizado: 03/12/2026 16:12

## Decisões
| Data | Decisão | Por quê | Quem decidiu |
|---|---|---|---|
| 03/12/2026 | Silenciar pop-ups do Windows por app (`ShowBanner=0` em `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AUMID>`), com lista de exceções e restauração do valor original | Reversível e documentado; a notificação continua na lista, então o RenanDock ainda a lê. O Não Perturbe global usa API não documentada | Renan |
| 03/12/2026 | Primeiro PR = silenciar + pop-up próprio, com regra por app: mostrar / só sino / ignorar | Entrega o valor inteiro sem histórico em disco | Renan |
| 03/12/2026 | Devolver os pop-ups do Windows ao sair; calar de novo ao abrir; se travar, devolver na próxima abertura | Com o RenanDock fechado, nenhuma notificação pode ficar invisível | Renan |
| 03/12/2026 | Exceções padrão: chamadas (Teams, WhatsApp) e Relógio/alarmes continuam no pop-up do Windows | Precisam dos botões Atender/Adiar, que o nosso pop-up não aciona | Renan |
| 03/12/2026 | Pop-up acima do dock, empilha até 3, some em 5 s, pausa no hover; clique abre o app; X ou Esc fecha; depois vai para o sino | Comportamento conhecido, sem prender a tela | Renan |
| 03/12/2026 | App sem regra recebe "mostrar pop-up" | Igual ao Windows hoje; o usuário rebaixa depois | Renan |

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

## Pendências e fora de escopo
- Histórico guardado e agrupamento avançado (fora do 1º PR).

## Retro
-
