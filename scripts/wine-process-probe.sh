#!/usr/bin/env bash
# Prints exe, comm and argv for every running Wine/Proton process, for the
# Proton and Wine investigation (docs/roadmap.md, gate before M2).
#
# Usage: scripts/wine-process-probe.sh [label]
#   label  short name for the run, such as "steam-ue-running" (default: "probe")
#
# The output goes to the terminal and to probe-output/<label>-<time>.txt.
# In argv, "|" separates the arguments, so argv[0] is the text before the first "|".

set -euo pipefail

label="${1:-probe}"
outdir="$(dirname "$0")/probe-output"
mkdir -p "$outdir"
outfile="$outdir/${label}-$(date +%Y%m%d-%H%M%S).txt"

{
  echo "# $label, $(date -Is)"
  for pid in $(pgrep -f -i '\.exe|wine|proton|umu|lutris|heroic'); do
    [ -r "/proc/$pid/cmdline" ] || continue
    # Skip this script, its subshells and its tee: their command lines can match "wine".
    grep -qaE 'wine-process-probe|probe-output/' "/proc/$pid/cmdline" 2>/dev/null && continue
    # Skip shells and other tools whose command line only mentions Wine or a launcher.
    case "$(cat "/proc/$pid/comm" 2>/dev/null)" in
      bash|zsh|fish|sh|dash|claude|grep|rg|pgrep|ps|tail|less) continue ;;
    esac
    ppid="$(ps -o ppid= -p "$pid" | tr -d ' ')"
    echo "== $pid (parent $ppid: $(cat "/proc/$ppid/comm" 2>/dev/null || echo '?'))"
    echo "exe:  $(readlink "/proc/$pid/exe" 2>/dev/null || echo '(unreadable)')"
    echo "comm: $(cat "/proc/$pid/comm" 2>/dev/null)"
    echo "argv: $(tr '\0' '|' < "/proc/$pid/cmdline" 2>/dev/null)"
  done
} | tee "$outfile"

echo
echo "Saved to $outfile"
