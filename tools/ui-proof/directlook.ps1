# Prova de UI: DirectLook pelo Files. Espaço com o DirectLook frio (como depois de sair por ócio) e quente; prints do aviso
# "Abrindo a prévia…". Chamado por .github/workflows/ui-proof.yml com $env:OUT e $env:RENANDOCK_CONFIG_DIR. Salvo em UTF-8 com BOM.
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force $env:OUT, $env:RENANDOCK_CONFIG_DIR | Out-Null
$exe = Resolve-Path target\debug\renandock.exe
function Stop-DL { Get-Process directlook -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 2 }
# Espaço no Files com o DirectLook frio (como depois de sair por ócio) mostra "Abrindo a prévia…" até a janela abrir
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$env:OUT\$name.png", [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose(); "shot $name"
}
New-Item -ItemType Directory -Force D:\look | Out-Null
$img = New-Object System.Drawing.Bitmap 4000, 3000
$gi = [System.Drawing.Graphics]::FromImage($img); $gi.Clear([System.Drawing.Color]::SteelBlue); $gi.Dispose()
$img.Save('D:\look\foto.png', [System.Drawing.Imaging.ImageFormat]::Png); $img.Dispose()
@"
language = "pt-BR"
directlook_enabled = true
"@ | Set-Content -Encoding UTF8 "$env:RENANDOCK_CONFIG_DIR\settings.toml"
$r = Start-Process $exe -ArgumentList '/select,D:\look\foto.png' -PassThru -RedirectStandardError "$env:OUT\renandock-look.log"
$t = (Get-Date).AddSeconds(20); while ((Get-Date) -lt $t -and -not (Get-Process directlook -ErrorAction SilentlyContinue)) { Start-Sleep -Milliseconds 250 }; Start-Sleep 3
Stop-DL
Shot '20-files-antes-do-espaco'
$w = New-Object -ComObject WScript.Shell
$w.AppActivate($r.Id) | Out-Null; Start-Sleep -Milliseconds 500
$w.SendKeys(' ')
Start-Sleep -Milliseconds 300; Shot '21-espaco-300ms'
Start-Sleep -Milliseconds 500; Shot '22-espaco-800ms'
Start-Sleep 4; Shot '23-espaco-5s'
"directlook rodando depois do Espaço: $([bool](Get-Process directlook -ErrorAction SilentlyContinue))"
# DirectLook já quente: o aviso não deve aparecer
$w.SendKeys(' '); Start-Sleep 2
$w.AppActivate($r.Id) | Out-Null; Start-Sleep -Milliseconds 300
$w.SendKeys(' '); Start-Sleep -Milliseconds 300; Shot '24-quente-300ms'
Start-Sleep -Milliseconds 700; Shot '25-quente-1s'
# a janela da prévia quente: existe, está visível, onde, e quem está na frente (o log já mostra que ela abre)
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public static class LW {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<string> Of(uint want) {
    var o = new List<string>(); int z = 0;
    EnumWindows((h, l) => { z++; uint p; GetWindowThreadProcessId(h, out p);
      if (p == want) { RECT r; GetWindowRect(h, out r); var t = new StringBuilder(200); GetWindowText(h, t, 200);
        o.Add(string.Format("z={0} hwnd={1} visível={2} minimizada={3} rect={4},{5},{6},{7} título='{8}'", z, h, IsWindowVisible(h), IsIconic(h), r.L, r.T, r.R, r.B, t)); }
      return true; }, IntPtr.Zero);
    return o;
  }
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
}
'@
$dl = Get-Process directlook -ErrorAction SilentlyContinue | Select-Object -First 1
"primeiro plano: pid $([LW]::FgPid()) (renandock $($r.Id), directlook $($dl.Id))" | Tee-Object -Append "$env:OUT\janelas.txt"
if ($dl) { [LW]::Of([uint32]$dl.Id) | Tee-Object -Append "$env:OUT\janelas.txt" }
"renandock (ordem z para comparar):" | Tee-Object -Append "$env:OUT\janelas.txt"
[LW]::Of([uint32]$r.Id) | Select-Object -First 3 | Tee-Object -Append "$env:OUT\janelas.txt"
Stop-Process -Id $r.Id -Force -ErrorAction SilentlyContinue
Stop-DL
