# ios-scrcpy, lance par la tache « ios-scrcpy filtre USB » (SYSTEM) : a chaque nouvel appareil et toutes les 2 min.
# 1. Retire AppleLowerFilter des iPhones : ce filtre du pilote d'Apple coupe le port USB quand l'iPhone change de
#    configuration preferee. Retour : remettre LowerFilters=AppleLowerFilter.
# 2. Relance la prise d'un iPhone fige : present pour Windows, mais perdu par le service Apple (vu le 24/12/2026).
# Un port a la fois ; un meme iPhone au plus 3 fois par heure. -ASec : dit seulement ce qui serait fait.
param([switch]$ASec)
Add-Type @"
using System; using System.Runtime.InteropServices; using Microsoft.Win32.SafeHandles;
public static class Hub { [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern SafeFileHandle CreateFile(string n,uint a,uint s,IntPtr p,uint d,uint f,IntPtr t);
[DllImport("kernel32.dll",SetLastError=true)] static extern bool DeviceIoControl(SafeFileHandle h,uint c,uint[] i,int il,uint[] o,int ol,out int r,IntPtr v);
public static string Cycle(string hub,uint port){ using(var h=CreateFile(hub,0x40000000,3,IntPtr.Zero,3,0,IntPtr.Zero)){ if(h.IsInvalid) return "ouverture refusee "+Marshal.GetLastWin32Error(); var b=new uint[]{port,0}; int r; return DeviceIoControl(h,0x220444,b,8,b,8,out r,IntPtr.Zero) ? "ok statut "+b[1] : "erreur "+Marshal.GetLastWin32Error(); } } }
"@
$dossier="$env:ProgramFiles\ios-scrcpy-usb"; $lg="$dossier\filtre.log"; $memoire="$dossier\relances.csv"
function Noter($t){ $l="$(Get-Date -f s) $t"; if($ASec){ "A SEC $l" } else { $l | Add-Content $lg -Encoding UTF8 } }
function Iphones { @(Get-PnpDevice -PresentOnly -EA 0 | ? { $_.InstanceId -match '^USB\\VID_05AC&PID_12A[0-9A-F]\\\w{24}$' } | % InstanceId) }
function Relancer($i){
 $h=(Get-PnpDeviceProperty -InstanceId $i -KeyName DEVPKEY_Device_Parent).Data; $l=(Get-PnpDeviceProperty -InstanceId $i -KeyName DEVPKEY_Device_LocationInfo).Data
 if($l -notmatch 'Port_#(\d+)\.'){ return 'port inconnu : actif au prochain branchement' }; $port=[uint32]$Matches[1]
 if($ASec){ "port $port (pas touche)" } else { [Hub]::Cycle('\\?\' + ($h -replace '\\','#') + '#{f18a0e88-c30c-11d0-8815-00a0c906bed8}',$port) } }
# Les iPhones que le service Apple connait (protocole usbmux). $null s'il ne repond pas : alors on ne touche a rien.
function Connus {
 $c=New-Object Net.Sockets.TcpClient
 try { $c.ReceiveTimeout=4000; $c.SendTimeout=4000; $c.Connect('127.0.0.1',27015); $s=$c.GetStream()
  $p=[Text.Encoding]::UTF8.GetBytes('<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>MessageType</key><string>ListDevices</string><key>ProgName</key><string>ios-scrcpy</string><key>ClientVersionString</key><string>1</string></dict></plist>')
  $t=[BitConverter]::GetBytes([uint32](16+$p.Length))+[BitConverter]::GetBytes([uint32]1)+[BitConverter]::GetBytes([uint32]8)+[BitConverter]::GetBytes([uint32]1)
  $s.Write([byte[]]$t,0,16); $s.Write($p,0,$p.Length)
  $lire={ param($n) $b=New-Object byte[] $n; $k=0; while($k -lt $n){ $r=$s.Read($b,$k,$n-$k); if($r -le 0){ throw 'coupe' }; $k+=$r }; ,$b }
  $e=& $lire 16; $n=[BitConverter]::ToUInt32($e,0)-16; if($n -gt 4000000){ throw 'reponse trop longue' }
  $x=[Text.Encoding]::UTF8.GetString((& $lire $n)); if($x -notmatch 'DeviceList'){ throw 'reponse inattendue' }
  ,@([regex]::Matches($x,'<key>SerialNumber</key>\s*<string>([^<]+)</string>') | % { $_.Groups[1].Value -replace '-','' } | select -Unique)
 } catch { $null } finally { $c.Close() } }

if(-not $ASec){ Start-Sleep 8 }
foreach($i in Iphones){
 $k="HKLM:\SYSTEM\CurrentControlSet\Enum\$i"; $av=@((Get-ItemProperty $k -EA 0).LowerFilters)
 if($av -notcontains 'AppleLowerFilter'){ continue }
 $n="...$($i.Substring($i.Length-6))"
 if($ASec){ Noter "$n filtre a retirer : $(Relancer $i)"; continue }
 try {
  $ap=@($av | ? { $_ -and $_ -ne 'AppleLowerFilter' })
  if($ap.Count){ Set-ItemProperty $k LowerFilters ([string[]]$ap) -EA Stop } else { Remove-ItemProperty $k LowerFilters -EA Stop }
  Set-ItemProperty "$k\Device Parameters" OriginalConfigurationValue 2 -Type DWord -EA Stop
  Noter "$n filtre retire, port : $(Relancer $i)"
 } catch { Noter "$n echec : $($_.Exception.Message)" }
 Start-Sleep 20
}

# Fige : absent du service Apple a trois releves de suite, 10 s d'ecart (un branchement met quelques secondes)
$figes=$null
foreach($k in 1..3){
 if($k -gt 1){ Start-Sleep 10 }
 $connus=Connus; if($null -eq $connus){ if($ASec){ 'service Apple muet : rien fait' }; exit }
 $abs=@(Iphones | ? { ($_ -split '\\')[-1] -notin $connus })
 $figes=if($null -eq $figes){ $abs } else { @($figes | ? { $_ -in $abs }) }
 if($ASec){ "releve $k : Windows $(@(Iphones).Count), service Apple $($connus.Count), absents $($abs.Count)" }
 if(-not $figes.Count){ exit }
}
$heure=(Get-Date).AddHours(-1).ToString('s'); $passe=@(if(Test-Path $memoire){ Import-Csv $memoire | ? { $_.quand -gt $heure } })
foreach($i in $figes){
 $s=($i -split '\\')[-1]
 if(@($passe | ? iphone -eq $s).Count -ge 3){ continue }
 Noter "...$($s.Substring(18)) fige (Windows le voit, pas le service Apple), port : $(Relancer $i)"
 $passe+=[pscustomobject]@{iphone=$s;quand=(Get-Date -f s)}
 if(-not $ASec){ $passe | Export-Csv $memoire -NoTypeInformation -Encoding UTF8 }
 Start-Sleep 12
}
