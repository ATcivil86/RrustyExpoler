# Prova de UI: notificações próprias do dock (pop-ups, menu ⋯, aparência, posição, Configurações > Notificações, registro dos banners).
# Chamado por .github/workflows/ui-proof.yml com $env:OUT (prints e logs) e $env:RENANDOCK_CONFIG_DIR. Salvo em UTF-8 com BOM.
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force $env:OUT, $env:RENANDOCK_CONFIG_DIR | Out-Null
$exe = Resolve-Path target\debug\renandock.exe
$say = Resolve-Path target\debug\examples\dock_say.exe
$probe = Resolve-Path target\debug\examples\toasts_probe.exe
$key = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings'
$ps = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public static class W {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, UIntPtr e);
  public static void Click(int x, int y) { SetCursorPos(x, y); System.Threading.Thread.Sleep(120); mouse_event(2, 0, 0, 0, UIntPtr.Zero); mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<int[]> Rects(uint want) {
    var o = new List<int[]>();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      if (p == want && IsWindowVisible(h)) { RECT r; GetWindowRect(h, out r); o.Add(new[] { r.L, r.T, r.R, r.B }); }
      return true; }, IntPtr.Zero);
    return o;
  }
}
'@
[W]::SetProcessDPIAware() | Out-Null

function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$env:OUT\$name.png", [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
  "shot $name ($($b.Width)x$($b.Height))"
}
# (não "Reg": a função esconderia o reg.exe e chamaria a si mesma)
function Snap($name) { reg.exe query $key /s > "$env:OUT\reg-$name.txt" 2>&1; "reg $name" }
# (este arquivo é UTF-8 com BOM: o PowerShell 5.1 já lê os acentos certos)
function Fix($s) { $s }
function Toast($title, $body) {
  $title = Fix $title; $body = Fix $body
  [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
  $x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
  $t = $x.GetElementsByTagName('text')
  $t.Item(0).AppendChild($x.CreateTextNode($title)) > $null
  $t.Item(1).AppendChild($x.CreateTextNode($body)) > $null
  [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($ps).Show([Windows.UI.Notifications.ToastNotification]::new($x))
  "toast $title"
}
function Dock { Start-Process $exe -ArgumentList '--dock' -NoNewWindow -PassThru -RedirectStandardError "$env:OUT\dock-$((Get-Date).ToString('HHmmss')).log" }
function Stop-Dock { & $say stop; Start-Sleep 4 }
function Windows($p) { [W]::Rects($p.Id) | ForEach-Object { $_ -join ',' } }
# o push roda o essencial; o completo (posições, processo morto, registro de volta) fica para o botão com "completo"
$full = $env:UI_PROOF_FULL -eq '1'
# espera a 1ª janela visível do processo (o dock de pé) em vez de uma pausa fixa; mais 3 s para ele calar os banners
function Wait-Up($p, $secs) {
  $end = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $end -and -not [W]::Rects($p.Id)) { Start-Sleep -Milliseconds 250 }
  Start-Sleep 3
}

# acesso às notificações (o que a pessoa liga em Privacidade > Notificações)
$cs = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\userNotificationListener'
New-Item -Force $cs, "$cs\NonPackaged" | Out-Null
Set-ItemProperty $cs Value Allow; Set-ItemProperty "$cs\NonPackaged" Value Allow
& $probe > "$env:OUT\toasts-probe.txt" 2>&1

# o PowerShell já notificou uma vez (a chave dele existe antes de o dock abrir)
Toast 'Aquecimento' 'primeira notificação do PowerShell'; Start-Sleep 3
Shot '00-pop-up-do-windows'
Snap '1-antes'

@"
language = "pt-BR"
dock_own_notifications = true
dock_own_popups = true
"@ | Set-Content -Encoding UTF8 "$env:RENANDOCK_CONFIG_DIR\settings.toml"

$d = Dock; Wait-Up $d 15
Shot '01-dock-ligado'
Snap '2-ligado'
Copy-Item "$env:RENANDOCK_CONFIG_DIR\banners.json" "$env:OUT\banners-ligado.json" -ErrorAction SilentlyContinue

# espera uma janela nova do dock (o cartão) por até $secs s; devolve o retângulo
function Wait-Card($p, $base, $secs) {
  $end = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $end) {
    $new = [W]::Rects($p.Id) | Where-Object { $base -notcontains ($_ -join ',') }
    if ($new) { "cartão em $((Get-Date).ToString('HH:mm:ss.fff')): $(($new | % { $_ -join ',' }) -join ' ')" | Write-Host; return ,($new | Select-Object -First 1) }
    Start-Sleep -Milliseconds 200
  }
  Write-Host "nenhum cartão em $secs s"; $null
}
$base = Windows $d
Toast 'Reunião às 14h' 'Pauta em anexo. Confirme presença.'
$c = Wait-Card $d $base 10
Start-Sleep -Milliseconds 600
Shot '02-cartao-simples'
Start-Sleep 6
Shot '03-cartao-sumiu'
"janelas: $(Windows $d)"

$base = Windows $d
Toast 'Mensagem 1' 'Primeira de três'
$c = Wait-Card $d $base 10
Toast 'Mensagem 2' 'Segunda de três'; Start-Sleep -Milliseconds 700
Toast 'Mensagem 3' 'Terceira de três'; Start-Sleep -Milliseconds 1500
Shot '04-cartoes-empilhados'
"janelas: $(Windows $d)"
$r = [W]::Rects($d.Id) | Where-Object { $base -notcontains ($_ -join ',') } | Select-Object -First 1
if ($r) {
  [W]::SetCursorPos([int](($r[0] + $r[2]) / 2), [int](($r[1] + $r[3]) / 2)) | Out-Null
  Start-Sleep 2
  Shot '05-mouse-em-cima-depois-de-8s'
  # o "⋯" (à esquerda do x, na linha do título): só ele abre "Só sino" / "Ignorar app"; o mouse em cima sozinho não abre
  $mx = $r[2] - 14 - 9 - 18 - 6; $my = $r[1] + 12 + 9
  [W]::Click($mx, $my); Start-Sleep 1
  Shot '05b-menu-aberto'
  [W]::Click($mx, $my); Start-Sleep 1
  Shot '05c-menu-fechado-de-novo'
  [W]::SetCursorPos(5, 5) | Out-Null
  if ($full) { Start-Sleep 8; Shot '06-mouse-fora-depois-de-8s' }
}
& $probe > "$env:OUT\toasts-probe-depois.txt" 2>&1

# estilo de pop-up aplicado fora do update: sem RefCell already borrowed ao criar o cartão
# cada notificação sai num cartão de vidro separado, com o vidro das ilhas do dock
foreach ($pl in $(if ($full) { 1, 2 } else { @() })) {
  Stop-Dock
  @"
language = "pt-BR"
dock_own_notifications = true
dock_own_popups = true
dock_popup_place = $pl
"@ | Set-Content -Encoding UTF8 "$env:RENANDOCK_CONFIG_DIR\settings.toml"
  $d = Dock; Wait-Up $d 12
  $base = Windows $d
  Toast "Canto $pl - 1" 'Primeira'
  $c = Wait-Card $d $base 10
  Toast "Canto $pl - 2" 'Segunda'; Start-Sleep -Milliseconds 700
  Toast "Canto $pl - 3" 'Terceira (a mais nova)'; Start-Sleep -Milliseconds 1500
  Shot "08-posicao-$pl"
  "posição $pl, janelas: $(Windows $d)"
  Start-Sleep 6
}

# a aparência escolhida em Configurações > Notificações: tamanho grande + tema escuro + até eu fechar + no máximo 2
Stop-Dock
@"
language = "pt-BR"
dock_own_notifications = true
dock_own_popups = true
dock_popup_size = 120
dock_popup_theme = 2
dock_popup_secs = 0
dock_popup_max = 2
"@ | Set-Content -Encoding UTF8 "$env:RENANDOCK_CONFIG_DIR\settings.toml"
$d = Dock; Wait-Up $d 12
$base = Windows $d
Toast 'Grande e escuro 1' 'Fica até fechar'
$c = Wait-Card $d $base 10
Toast 'Grande e escuro 2' 'No máximo dois'; Start-Sleep -Milliseconds 700
Toast 'Grande e escuro 3' 'A mais nova'; Start-Sleep -Milliseconds 1500
Shot '09-grande-escuro-max2'
"grande/escuro, janelas: $(Windows $d)"
Start-Sleep 6
Shot '10-ainda-na-tela-depois-de-8s'
# pequeno + claro
Stop-Dock
@"
language = "pt-BR"
dock_own_notifications = true
dock_own_popups = true
dock_popup_size = 85
dock_popup_theme = 1
"@ | Set-Content -Encoding UTF8 "$env:RENANDOCK_CONFIG_DIR\settings.toml"
$d = Dock; Wait-Up $d 12
$base = Windows $d
Toast 'Pequeno e claro' 'Tema claro'
$c = Wait-Card $d $base 10
Start-Sleep -Milliseconds 600
Shot '11-pequeno-claro'

# Configurações > Dock e > Notificações (outro processo, o app principal)
foreach ($pg in 'dock', 'notifications') {
  $s = Start-Process $exe -ArgumentList "--settings=$pg" -NoNewWindow -PassThru -RedirectStandardError "$env:OUT\settings-$pg.log"
  Wait-Up $s 15
  Shot "07-configuracoes-$pg"
  Stop-Process -Id $s.Id -Force -ErrorAction SilentlyContinue
}

Stop-Dock
Snap '3-depois-de-sair'
"banners.json depois de sair: $(Test-Path "$env:RENANDOCK_CONFIG_DIR\banners.json")"

# processo morto com tudo calado: na próxima abertura volta e cala de novo; ao sair, volta ao original (só no completo)
if ($full) {
  $d = Dock; Wait-Up $d 12
  Stop-Process -Id $d.Id -Force; Start-Sleep 2
  Snap '4-processo-morto'
  $d = Dock; Wait-Up $d 12
  Snap '5-reaberto'
  Stop-Dock
  Snap '6-final'
}
Copy-Item "$env:RENANDOCK_CONFIG_DIR\*" $env:OUT -Recurse -Force -ErrorAction SilentlyContinue

foreach ($n in $(if ($full) { '3-depois-de-sair', '6-final' } else { '3-depois-de-sair' })) {
  $same = (Get-Content "$env:OUT\reg-1-antes.txt" -Raw) -eq (Get-Content "$env:OUT\reg-$n.txt" -Raw)
  "registro $n igual ao de antes: $same"
}
