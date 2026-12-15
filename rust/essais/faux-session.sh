#!/bin/sh
# Fausse session ios-scrcpy pour les essais de la ferme (aucun iPhone) : note ses arguments et le code reçu,
# puis se comporte selon le fichier « mode-<port> » : panne (s'arrête tout de suite), panne-une-fois (puis
# muette), muette (ne devient jamais prête) ; sinon prête (crée « pret-<port> », lu par le faux /sante).
# Lancée par le faux scx (moteur rust) : FAUX_MOTEUR=rust, noté dans « moteur-<port> ».
d='@DOSSIER@'
port=""; prev=""
for a in "$@"; do [ "$prev" = "--port" ] && port="$a"; prev="$a"; done
printf '%s\n' "$@" > "$d/args-$port"
printf '%s' "$IPHONE_CODE" > "$d/code-$port"
printf '%s' "$IOS_SCRCPY_WDA_IPA" > "$d/wda-$port"
printf '%s' "${FAUX_MOTEUR:-python}" > "$d/moteur-$port"
mode=$(cat "$d/mode-$port" 2>/dev/null)
if [ "$mode" = "panne-une-fois" ]; then
  if [ -e "$d/deja-$port" ]; then mode=muette; else touch "$d/deja-$port"; mode=panne; fi
fi
if [ "$mode" = "panne" ]; then
  echo "iPhone : vidéo wda"
  echo "Erreur simulée : WDA absent (jeton=secret123)"
  echo "   détail indenté, ignoré"
  exit 3
fi
[ "$mode" = "muette" ] || touch "$d/pret-$port"
exec sleep 60
