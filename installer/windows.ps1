# Serveur Windows d'ios-scrcpy : pilote USB d'Apple, programme, ferme lancée au démarrage du PC (sans session ouverte).
# Lancé par l'app en SSH (installation et mise à jour), qui lit les lignes : « == étape », détail, « ERREUR … », « FINI ».
# __VERSION__ et __INSTALLATEUR__ sont remplacés par l'app (installateur déjà déposé sur le PC, ou vide : GitHub).
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$Version = '__VERSION__'; $Installateur = '__INSTALLATEUR__'
$Tache = 'ios-scrcpy ferme'
$Maison = $env:USERPROFILE
$Prog = "$env:LOCALAPPDATA\Programs\ios-scrcpy"
$Ferme = "$Maison\ios-ferme"
function Etape($t) { Write-Output "== $t" }
function Utf8($f, $t) { [IO.File]::WriteAllText($f, $t, [Text.UTF8Encoding]::new($false)) }
try {
  Etape 'Vérification du PC'
  $os = Get-CimInstance Win32_OperatingSystem
  if (-not [Environment]::Is64BitOperatingSystem -or [int]$os.BuildNumber -lt 17763) { throw "il faut Windows 10 (1809) ou plus récent, en 64 bits" }
  $moi = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  if (-not $moi.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw "cet utilisateur n'est pas administrateur du PC" }
  Write-Output $os.Caption

  Etape 'Programme ios-scrcpy'
  if (-not $Installateur) {
    Write-Output "téléchargement de la $Version"
    $Installateur = "$env:TEMP\ios-scrcpy-windows-setup.exe"
    $base = "https://github.com/nunosint/ios-scrcpy/releases/download/v$Version"
    Invoke-WebRequest -UseBasicParsing "$base/ios-scrcpy-windows-setup.exe" -OutFile $Installateur
    $octets = (Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS.txt").Content
    $sommes = if ($octets -is [byte[]]) { [Text.Encoding]::UTF8.GetString($octets) } else { $octets }
    $attendue = ($sommes -split "`n" | Where-Object { $_ -match 'ios-scrcpy-windows-setup\.exe' } | Select-Object -First 1) -split '\s+' | Select-Object -First 1
    if (-not $attendue -or (Get-FileHash $Installateur).Hash -ne $attendue) { Remove-Item $Installateur; throw "le fichier téléchargé ne correspond pas à sa somme SHA-256" }
  }
  $p = Start-Process $Installateur -ArgumentList '/S', '/SERVICE' -PassThru -Wait
  Remove-Item $Installateur -ErrorAction SilentlyContinue
  if ($p.ExitCode -ne 0) { throw "installateur arrêté (code $($p.ExitCode))" }
  $scx = "$Prog\scx.exe"
  Write-Output (& $scx --version)

  Etape "Pilote USB d'Apple"
  $dit = & powershell -NoProfile -ExecutionPolicy Bypass -File "$Prog\Resources\pilote-apple.ps1"
  if ($LASTEXITCODE -ne 0) { throw (($dit | Select-Object -Last 1) -replace '^ERREUR ', '') }
  Set-Service 'Apple Mobile Device Service' -StartupType Automatic
  Write-Output ($dit | Select-Object -Last 1)

  # un iPhone branché dont le partage de connexion est permis donnerait son internet au PC : le pilote réseau d'Apple
  # est désactivé, pour ceux déjà là et les prochains. La ferme n'en a pas besoin (elle passe par le service USB d'Apple).
  # Retour : sc.exe config Netaapl start= demand, puis réactiver les cartes « Apple Mobile Device Ethernet »
  if (Test-Path 'HKLM:\SYSTEM\CurrentControlSet\Services\Netaapl') {
    & sc.exe config Netaapl start= disabled | Out-Null
    $partage = if ($LASTEXITCODE -eq 0) { 'partage de connexion des iPhones coupé' } else { 'partage de connexion des iPhones : pilote non désactivé' }
    Get-PnpDevice -Class Net -PresentOnly -ErrorAction SilentlyContinue |
      Where-Object { $_.InstanceId -match '^USB\\VID_05AC' -and $_.Status -eq 'OK' } |
      Disable-PnpDevice -Confirm:$false -ErrorAction SilentlyContinue
    Write-Output $partage
  }

  # iPhones coupés par le filtre USB d'Apple, ou perdus par son service : relancés tout seuls (filtre-usb.ps1). Le script
  # tourne en SYSTEM : rangé là où seul un administrateur écrit.
  if (Test-Path "$Prog\Resources\filtre-usb.ps1") {
    $usb = "$env:ProgramFiles\ios-scrcpy-usb"
    New-Item -ItemType Directory -Force $usb | Out-Null
    Copy-Item "$Prog\Resources\filtre-usb.ps1" "$usb\filtre.ps1" -Force
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$usb\filtre.ps1`""
    $quand = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(3) -RepetitionInterval (New-TimeSpan -Minutes 2)
    $qui = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
    $reglages = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable -ExecutionTimeLimit (New-TimeSpan -Hours 1) -MultipleInstances IgnoreNew -Hidden
    Register-ScheduledTask -TaskName 'ios-scrcpy filtre USB' -Description 'Relance la prise des iPhones que Windows a perdus' -Action $action -Trigger $quand -Principal $qui -Settings $reglages -Force | Out-Null
    Write-Output 'prises des iPhones surveillées'
  }

  Etape 'Ferme des iPhones'
  New-Item -ItemType Directory -Force $Ferme, "$Maison\.local\share\scx\ddi" | Out-Null
  if (-not (Test-Path "$Ferme\jeton-chef")) {
    $o = New-Object byte[] 12; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($o)
    Utf8 "$Ferme\jeton-chef" (-join ($o | ForEach-Object { $_.ToString('x2') }))
  }
  if (-not (Test-Path "$Ferme\ferme.json")) {
    Utf8 "$Ferme\ferme.json" (@{
      adopter_nouveaux = 'demander'; ecoute = '127.0.0.1'; ignorer = @(); ouvrir_au_demarrage = $true; telephones = @()
      options = @('--bundle', 'com.nunosint.iphonecontrol.wda.xctrunner', '--garder-wda', '--verrouiller-a-la-fin', '--h264')
    } | ConvertTo-Json -Depth 5)
  }
  $ddi = "$Maison\.local\share\scx\ddi"
  foreach ($f in 'Image.dmg', 'Image.trustcache', 'BuildManifest.plist') { if (-not (Test-Path "$ddi\$f")) { Copy-Item "$Prog\Resources\ddi\$f" "$ddi\$f" } }
  # WDA : signé ici dès que cette machine a un profil Apple, et seulement s'il a changé (sinon il serait réinstallé partout)
  $neuf = "$Prog\Resources\wda.ipa"; $ipa = "$Maison\.local\share\scx\wda.ipa"; $marque = "$Maison\.local\share\scx\wda-livre.sha256"
  $somme = (Get-FileHash $neuf).Hash
  if (-not (Test-Path $ipa)) { Copy-Item $neuf $ipa }
  if ((Test-Path "$Maison\.config\scx\signature\wda.mobileprovision") -and $somme -ne (Get-Content $marque -ErrorAction SilentlyContinue)) {
    Write-Output 'signature de WDA'
    & $scx apple signer-wda --ipa $neuf --sortie "$ipa.nouveau" 2>&1 | Out-Null
    if ($LASTEXITCODE -eq 0) { Move-Item -Force "$ipa.nouveau" $ipa; Utf8 $marque $somme } else { Remove-Item "$ipa.nouveau" -ErrorAction SilentlyContinue }
  }
  # ces dossiers portent le jeton, le code des iPhones et les clés : ce compte, les administrateurs et le système seulement
  New-Item -ItemType Directory -Force "$Maison\.config\scx" | Out-Null
  $compte = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
  foreach ($d in $Ferme, "$Maison\.config\scx") { icacls $d /inheritance:r /grant "*${compte}:(OI)(CI)F" '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' /Q | Out-Null }

  # arrêt poli de la ferme d'avant (celle du service, puis celle que l'app du PC aurait lancée)
  if ((Get-ScheduledTask $Tache -ErrorAction SilentlyContinue).State -eq 'Running') {
    Write-Output 'arrêt de la ferme en cours'
    Utf8 "$Ferme\arret-demande" ''
    for ($i = 0; $i -lt 120 -and (Test-Path "$Ferme\arret-demande"); $i++) { Start-Sleep -Milliseconds 500 }
  }
  Utf8 "$Ferme\service" $Tache
  Remove-Item "$Ferme\active" -ErrorAction SilentlyContinue
  Get-CimInstance Win32_Process -Filter "Name='scx.exe'" | Where-Object { $_.CommandLine -match '\sferme(-service)?\s' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  for ($i = 0; $i -lt 60 -and (Get-NetTCPConnection -LocalPort 8700 -State Listen -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 500 }

  # écrans en direct en https sur le tailnet (comme les serveurs Linux) : sans eux, le site du PC n'a que les images
  $ts = "$env:ProgramFiles\Tailscale\tailscale.exe"
  $c = Get-Content "$Ferme\ferme.json" -Raw -Encoding UTF8 | ConvertFrom-Json
  if ((Test-Path $ts) -and $null -eq $c.https) {
    $nom = try { "$((& $ts status --json 2>$null | Out-String | ConvertFrom-Json).Self.DNSName)".TrimEnd('.') } catch { '' }
    if ($nom) {
      Copy-Item "$Ferme\ferme.json" "$Ferme\ferme.json.avant-https"
      $c | Add-Member https $true
      if (-not $c.hote) { $c | Add-Member hote $nom -Force }
      Utf8 "$Ferme\ferme.json" ($c | ConvertTo-Json -Depth 20)
      Write-Output "écrans en direct sur https://$nom"
    }
  }

  # S4U : tourne dès l'allumage, sans session ouverte et sans mot de passe enregistré
  $action = New-ScheduledTaskAction -Execute $scx -Argument "ferme-service `"$Ferme\ferme.json`" --port 8700 --ecoute 127.0.0.1 --ipa-wda `"$ipa`"" -WorkingDirectory $Ferme
  $qui = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType S4U -RunLevel Limited
  $reglages = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 10 -RestartInterval (New-TimeSpan -Minutes 1) -MultipleInstances IgnoreNew
  Register-ScheduledTask -TaskName $Tache -Description 'Ferme ios-scrcpy : les iPhones branchés sur ce PC' -Action $action -Trigger (New-ScheduledTaskTrigger -AtStartup) -Principal $qui -Settings $reglages -Force | Out-Null
  Start-ScheduledTask $Tache
  for ($i = 0; $i -lt 60 -and -not (Get-NetTCPConnection -LocalPort 8700 -State Listen -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 500 }
  if (-not (Get-NetTCPConnection -LocalPort 8700 -State Listen -ErrorAction SilentlyContinue)) { throw "la ferme ne démarre pas : $(Get-Content "$Ferme\ferme.log" -Encoding UTF8 -Tail 1 -ErrorAction SilentlyContinue)" }
  Write-Output 'ferme lancée, et à chaque démarrage du PC'

  # l'app sert le site de toute la flotte (https://<ce-pc>:9790/app/) : rangée près de l'heure, à chaque ouverture de session
  $app = New-ScheduledTaskAction -Execute "$Prog\ios-scrcpy.exe" -Argument '--fond'
  $moi = [Security.Principal.WindowsIdentity]::GetCurrent().Name
  $reglages = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -Priority 5 -MultipleInstances IgnoreNew
  Register-ScheduledTask -TaskName 'ios-scrcpy app' -Description 'App ios-scrcpy et son site' -Action $app -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $moi) -Principal (New-ScheduledTaskPrincipal -UserId $moi -LogonType Interactive -RunLevel Limited) -Settings $reglages -Force | Out-Null
  # relancée à chaque mise à jour : une app restée ouverte servirait l'ancienne page
  Get-Process ios-scrcpy -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Prog\*" } | Stop-Process -Force
  Start-Sleep 2
  Start-ScheduledTask 'ios-scrcpy app'
  Write-Output 'app lancée, et à chaque ouverture de session'

  Etape 'Veille du PC'
  powercfg /change standby-timeout-ac 0
  powercfg /change hibernate-timeout-ac 0
  # un hub suspendu fait perdre les iPhones
  powercfg /setacvalueindex SCHEME_CURRENT 2a737441-1930-4402-8d77-b2bebba308a3 48e6b7a6-50f5-4782-a5d4-53bb8f07e226 0
  powercfg /setactive SCHEME_CURRENT
  Write-Output 'désactivée sur secteur (PC et ports USB)'
  Write-Output 'FINI'
} catch {
  Write-Output "ERREUR $($_.Exception.Message)"
  exit 1
}
