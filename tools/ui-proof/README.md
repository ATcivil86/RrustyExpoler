# Prova de UI (Windows, na nuvem)

`.github/workflows/ui-proof.yml` roda sozinho a cada push em `claude/**`, `feat/**`, `fix/**` ou `t3/**` que mexe em `crates/rf-app/src`, `crates/rf-win/src` ou nos textos. Começa junto com os testes, num Windows do GitHub, e leva uns 9 min (estimativa: ~4 de compilação e o resto do roteiro). Um push novo no mesmo branch cancela a prova anterior.

- **Cenários:** um `.ps1` por área nesta pasta (`notificacoes.ps1`, `directlook.ps1`). O passo "Cenários" do workflow escolhe pelo diff contra a `main`. Uma área nova ganha um `.ps1` e uma linha `grep` no workflow.
- **Prints:** cada cenário salva PNGs em `$env:OUT`. O workflow publica em `ui-proof-prints/<branch>/<sha>/<cenário>/` e comenta no PR aberto do branch, ou só no resumo da execução, se não houver PR. O comentário acorda a sessão do Claude que acompanha o PR, e ela manda os prints no chat.
- **Arquivos `.ps1`:** UTF-8 **com BOM**. O PowerShell 5.1, necessário para os toasts do WinRT, lê sem BOM como ANSI e estraga os acentos.
- **Na mão:** Actions > UI proof > Run workflow, com `cenarios` = `notificacoes directlook`.
