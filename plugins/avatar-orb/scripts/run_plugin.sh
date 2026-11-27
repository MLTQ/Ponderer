#!/usr/bin/env bash
set -euo pipefail
SCRIPT_PATH="$(readlink -f "${BASH_SOURCE[0]}")"
DIR="$(cd "$(dirname "${SCRIPT_PATH}")/.." && pwd)"
PYTHON_BIN="${DIR}/.venv/bin/python"
if [[ ! -x "${PYTHON_BIN}" ]]; then
  PYTHON_BIN="python3"
fi
export PYTHONPATH="${DIR}:${DIR}/../sdk/python${PYTHONPATH:+:${PYTHONPATH}}"
exec "${PYTHON_BIN}" -u -m avatar_orb.plugin
