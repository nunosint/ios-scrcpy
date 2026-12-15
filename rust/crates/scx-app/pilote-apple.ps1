# Le service USB d'Apple (Apple Mobile Device Support), sans lequel Windows ne laisse parler à aucun iPhone.
# Lancé par l'installateur (windows.nsi), l'app et l'ajout d'un serveur (installer/windows.ps1). Déjà là : rien.
# Depuis les serveurs d'Apple, par winget, sinon directement (fichier signé par Apple, sinon refusé).
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$svc = 'Apple Mobile Device Service'
function Present { [bool](Get-Service $svc -ErrorAction SilentlyContinue) }
try {
  if (-not (Present)) {
    Write-Output "téléchargement depuis Apple"
    if (Get-Command winget -ErrorAction SilentlyContinue) {
      winget install --id Apple.AppleMobileDeviceSupport --exact --source winget --silent --accept-package-agreements --accept-source-agreements --disable-interactivity 2>&1 | Out-Null
    }
  }
  if (-not (Present)) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $d = New-Item -ItemType Directory (Join-Path $env:TEMP ([guid]::NewGuid()))
    $msi = "$d\AppleMobileDeviceSupport64.msi"
    Invoke-WebRequest -UseBasicParsing 'https://swcdn.apple.com/content/downloads/20/49/047-76422/qcw2a7028lr8yp4rdkrfyzkvlhi9q1gg2g/AppleMobileDeviceSupport64.msi' -OutFile $msi
    $s = Get-AuthenticodeSignature $msi
    if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O="?Apple Inc\.') { throw "le fichier téléchargé n'est pas signé par Apple" }
    $p = Start-Process msiexec.exe -ArgumentList '/i', "`"$msi`"", '/qn', '/norestart' -Verb RunAs -PassThru -Wait
    Remove-Item -Recurse -Force $d
    if (-not (Present)) { throw "installation refusée ou ratée (code $($p.ExitCode))" }
  }
  if ((Get-Service $svc).Status -ne 'Running') { Start-Service $svc }
  Write-Output 'service Apple Mobile Device actif'
} catch {
  Write-Output "ERREUR service USB d'Apple : $($_.Exception.Message)"
  exit 1
}
