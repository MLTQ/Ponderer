#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PYTHON_BIN="${DIR}/.venv/bin/python"
if [[ ! -x "${PYTHON_BIN}" ]]; then
  PYTHON_BIN="python3"
fi
export PYTHONPATH="${DIR}:${DIR}/../sdk/python${PYTHONPATH:+:${PYTHONPATH}}"
exec "${PYTHON_BIN}" -u -m avatar_orb.plugin
