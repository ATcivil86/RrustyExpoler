# CPU do directlook.exe por thread, em 60 s, na máquina de quem roda (PowerShell normal, sem admin).
# Uso: powershell -ExecutionPolicy Bypass -File tools\directlook-cpu.ps1   (com o DirectLook aberto e parado)
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Collections.Generic;
public static class T {
  [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint a, bool i, uint id);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern bool GetThreadTimes(IntPtr h, out long c, out long e, out long k, out long u);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern int GetThreadDescription(IntPtr h, out IntPtr d);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  public static Dictionary<int, Tuple<string, long>> Snap(System.Diagnostics.Process p) {
    var o = new Dictionary<int, Tuple<string, long>>(); p.Refresh();
    foreach (System.Diagnostics.ProcessThread t in p.Threads) {
      IntPtr h = OpenThread(0x0800 | 0x1000, false, (uint)t.Id); if (h == IntPtr.Zero) continue;
      long c, e, k, u; GetThreadTimes(h, out c, out e, out k, out u);
      string name = ""; IntPtr d; if (GetThreadDescription(h, out d) >= 0 && d != IntPtr.Zero) { name = Marshal.PtrToStringUni(d); LocalFree(d); }
      CloseHandle(h); o[t.Id] = Tuple.Create(name, k + u);
    }
    return o;
  }
}
'@
$p = Get-Process directlook -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $p) { 'directlook.exe não está rodando'; exit }
$a = [T]::Snap($p); $c0 = $p.TotalProcessorTime; Start-Sleep 60; $b = [T]::Snap($p); $p.Refresh()
$ms = ($p.TotalProcessorTime - $c0).TotalMilliseconds
"processo: $([math]::Round($ms)) ms de CPU em 60 s ($([math]::Round(100 * $ms / 60000 / [Environment]::ProcessorCount, 2)) % da máquina), memória $([math]::Round($p.WorkingSet64 / 1MB)) MB"
$b.Keys | ForEach-Object { [pscustomobject]@{ nome = $b[$_].Item1; ms = [math]::Round(($b[$_].Item2 - $(if ($a.ContainsKey($_)) { $a[$_].Item2 } else { 0 })) / 10000, 1) } } | Sort-Object ms -Descending | Select-Object -First 8 | Format-Table -AutoSize
